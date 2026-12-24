//! Fresh native test resources use the same creation capability and migrator.
use super::{
    create_database_on, database_name, identity, marker, stamp_creation, CreatedDatabase,
    NativeDatabase, OriginError, TierBinding,
};
use crate::postgres::PostgresDb;
use sqlx::postgres::PgConnectOptions;
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// Create and initialize only this operation's exclusively new fixture.
/// Production creation retains failed resources; this test-only owner cleans
/// up only after CREATE was positively acknowledged by the shared implementation.
pub(crate) async fn create(
    admin: &PostgresDb,
    admin_options: PgConnectOptions,
    fixture_options: PgConnectOptions,
    operation: Uuid,
    tier: TierBinding,
) -> anyhow::Result<NativeDatabase> {
    tier.validate()?;
    let name = database_name(operation)?;
    // Keep the session borrowed across the administrative steps, including cleanup.
    let mut connection = admin.pool().acquire().await?;
    let mut acknowledged = false;
    let mut data_pool = None;
    let prepared = async {
        create_database_on(&mut connection, &name, || acknowledged = true).await?;
        let oid: i64 =
            sqlx::query_scalar("SELECT oid::bigint FROM pg_catalog.pg_database WHERE datname = $1")
                .bind(&name)
                .fetch_one(&mut *connection)
                .await?;
        stamp_creation(&mut *connection, &name, operation).await?;
        let pg = PostgresDb::connect(fixture_options.database(&name)).await?;
        data_pool = Some(pg.clone());
        // Validate the separate transport before letting it modify the schema.
        if identity(&pg).await? != (name.clone(), oid, Some(marker(operation))) {
            return Err(anyhow::Error::from(OriginError::Identity));
        }
        let native = CreatedDatabase {
            postgres: pg,
            operation,
            tier,
            admin_options,
        }
        .initialize()
        .await?;
        if !super::admits(native.postgres()).await? {
            return Err(anyhow::Error::from(OriginError::Identity));
        }
        Ok(native)
    }
    .await;
    if prepared.is_err() {
        if let Some(pg) = data_pool {
            pg.pool().close().await;
        }
    }
    match prepared {
        Ok(native) => Ok(native),
        Err(error) if acknowledged => {
            let cleanup = sqlx::query(AssertSqlSafe(format!("DROP DATABASE \"{name}\"")))
                .execute(&mut *connection)
                .await;
            match cleanup {
                Ok(_) => Err(error),
                Err(cleanup) => {
                    Err(error.context(format!("owned fixture cleanup also failed: {cleanup}")))
                }
            }
        }
        // An error before acknowledgement is not proof of ownership: a
        // pre-existing database or ambiguous CREATE response is never dropped.
        Err(error) => {
            Err(error.context("fixture creation was not acknowledged; no database adopted"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{identity, OriginError, TierBinding};
    use crate::postgres::PostgresDb;

    #[tokio::test]
    async fn a_single_admin_session_can_create_and_clean_up_through_separate_routes() {
        use crate::test_support::PostgresFixture;
        use tokio::net::{TcpListener, TcpStream};

        crate::test_support::with_postgres(async {
            let direct = PostgresDb::application().await.unwrap();
            let options = direct.pool().connect_options().as_ref().clone();
            let upstream = (options.get_host().to_owned(), options.get_port());
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let forward = tokio::spawn(async move {
                let (mut inbound, _) = listener.accept().await.unwrap();
                // A second administrative session cannot use this transport.
                drop(listener);
                let mut database = TcpStream::connect(upstream).await.unwrap();
                tokio::io::copy_bidirectional(&mut inbound, &mut database)
                    .await
                    .unwrap();
            });

            let fixture = PostgresFixture::create_with_connections(
                options.clone().host("127.0.0.1").port(port),
                options,
            )
            .await
            .unwrap();
            assert_eq!(
                identity(fixture.postgres()).await.unwrap().0,
                fixture.database()
            );
            fixture
                .postgres()
                .require_application_history()
                .await
                .unwrap();
            let database = fixture.database().to_owned();
            fixture.close().await.unwrap();
            forward.await.unwrap();
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_database WHERE datname = $1)",
            )
            .bind(database)
            .fetch_one(direct.pool())
            .await
            .unwrap();
            assert!(!exists);
        })
        .await;
    }

    /// A new fixture another session has restamped or emptied is refused. It is dropped, or named when it cannot be.
    #[tokio::test]
    async fn a_fixture_changed_while_it_is_prepared_is_refused_and_dropped_or_named() {
        use std::sync::{Arc, Mutex};
        use tokio::net::{TcpListener, TcpStream};
        crate::test_support::with_postgres(async {
            let direct = PostgresDb::application().await.unwrap();
            let options = direct.pool().connect_options().as_ref().clone();
            let tier = || TierBinding {
                tier_id: uuid::Uuid::new_v4(),
                namespace_uid: uuid::Uuid::new_v4(),
                cluster_name: "synthetic-native-fixture".into(),
            };

            let restamped = uuid::Uuid::now_v7();
            let name = super::database_name(restamped).unwrap();
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let route = options
                .clone()
                .host("127.0.0.1")
                .port(listener.local_addr().unwrap().port());
            let writer = direct.clone();
            let upstream = (options.get_host().to_owned(), options.get_port());
            let restamp = format!("COMMENT ON DATABASE \"{name}\" IS 'synthetic restamp'");
            let relay = tokio::spawn(async move {
                let (mut inbound, _) = listener.accept().await.unwrap();
                sqlx::query(sqlx::AssertSqlSafe(restamp))
                    .execute(writer.pool())
                    .await
                    .unwrap();
                let mut database = TcpStream::connect(upstream).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut inbound, &mut database).await;
            });
            let refused = super::create(&direct, options.clone(), route, restamped, tier());
            let error = refused.await.map(drop).unwrap_err();
            relay.await.unwrap();
            assert!(matches!(
                error.downcast_ref::<OriginError>(),
                Some(OriginError::Identity)
            ));
            let exists = "SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname=$1)";
            let kept: bool = sqlx::query_scalar(exists)
                .bind(&name)
                .fetch_one(direct.pool())
                .await
                .unwrap();
            assert!(!kept);

            let emptied = uuid::Uuid::now_v7();
            let name = super::database_name(emptied).unwrap();
            let writer = PostgresDb::from_pool(
                sqlx::postgres::PgPoolOptions::new()
                    .max_connections(1)
                    .connect_lazy_with(options.clone().database(&name)),
            );
            let reported = Arc::new(Mutex::new(String::new()));
            let refused = crate::faulty_postgres::refused_after_interleaving_by(
                &direct,
                writer.clone(),
                "to_regclass('public.database_recovery')",
                "SET session_replication_role=replica; DELETE FROM database_origin",
                &mut |_, relayed| {
                    let (admin, options, tier) = (direct.clone(), options.clone(), tier());
                    let reported = reported.clone();
                    Box::pin(async move {
                        let route = relayed.pool().connect_options().as_ref().clone();
                        let made = super::create(&admin, options, route, emptied, tier).await;
                        *reported.lock().unwrap() = format!("{:#}", made.map(drop).unwrap_err());
                        true
                    })
                },
            )
            .await;
            assert!(refused);
            assert!(reported
                .lock()
                .unwrap()
                .contains("owned fixture cleanup also failed"));
            writer.pool().close().await;
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE \"{name}\"")))
                .execute(direct.pool())
                .await
                .unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn duplicate_existing_native_fixture_never_adopts_or_drops_the_database() {
        crate::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let options = pg.pool().connect_options().as_ref().clone();
            let before = identity(&pg).await.unwrap();
            let (operation, tier_id, namespace_uid, cluster_name):
                (uuid::Uuid, uuid::Uuid, uuid::Uuid, String) = sqlx::query_as(
                    "SELECT creation_operation,tier_id,namespace_uid,cluster_name FROM database_origin WHERE singleton",
                ).fetch_one(pg.pool()).await.unwrap();
            let origin: serde_json::Value = sqlx::query_scalar(
                "SELECT to_jsonb(database_origin) FROM database_origin WHERE singleton",
            ).fetch_one(pg.pool()).await.unwrap();
            let (sentinel_id, sentinel): (uuid::Uuid, serde_json::Value) = sqlx::query_as(
                "INSERT INTO person(id,name,email,role) VALUES($1,'Synthetic fixture sentinel','fixture-collision@example.test','client') RETURNING id,to_jsonb(person)",
            ).bind(uuid::Uuid::now_v7()).fetch_one(pg.pool()).await.unwrap();

            let error = super::create(
                &pg, options.clone(), options, operation,
                TierBinding { tier_id, namespace_uid, cluster_name },
            ).await.map(drop).expect_err("duplicate creation must never adopt the existing native fixture");
            assert!(matches!(error.downcast_ref::<OriginError>(), Some(OriginError::Creation)));
            assert_eq!(identity(&pg).await.unwrap(), before, "the actual database OID and creation marker stay unchanged");
            let retained: serde_json::Value = sqlx::query_scalar(
                "SELECT to_jsonb(database_origin) FROM database_origin WHERE singleton",
            ).fetch_one(pg.pool()).await.unwrap();
            assert_eq!(retained, origin, "duplicate creation must not rewrite admission evidence");
            let retained_person: serde_json::Value = sqlx::query_scalar(
                "SELECT to_jsonb(person) FROM person WHERE id=$1",
            ).bind(sentinel_id).fetch_one(pg.pool()).await.unwrap();
            assert_eq!(retained_person, sentinel, "duplicate creation preserves the exact owned sentinel row");
            assert!(!pg.pool().is_closed(), "the caller's working pool must remain open");
            pg.ping().await.unwrap();
            PostgresDb::application().await.expect("the existing native origin remains admitted");
        }).await;
    }
}
