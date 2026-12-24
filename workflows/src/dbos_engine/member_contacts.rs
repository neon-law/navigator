//! Reconcile member books from current Navigator records on a durable UTC cadence.
use std::sync::Arc;
use std::time::Duration;

use cloud::contacts::ContactBooks;
use dbos::DBOS;
use serde::{Deserialize, Serialize};
use store::contact_sync::{self, ContactSyncReport};
use store::postgres::PostgresDb;

const WORKFLOW: &str = "MemberContacts";
const PERIOD_SECONDS: i64 = 6 * 60 * 60;

pub struct Context {
    pub pg: PostgresDb,
    pub books: Arc<dyn ContactBooks>,
}

#[derive(Debug, Deserialize, Serialize, thiserror::Error)]
#[error("Member Contacts reconciliation failed")]
struct SyncFailed;

pub(super) fn register(dbos: &DBOS, context: Context) -> dbos::Result<super::ScheduleStarter> {
    let context = Arc::new(context);
    let workflow = dbos.register_workflow(WORKFLOW, move |(): ()| {
        let context = Arc::clone(&context);
        async move {
            dbos::step_with(
                "reconcile-member-books",
                dbos::StepOptions {
                    max_attempts: 3,
                    ..Default::default()
                },
                move || {
                    let context = Arc::clone(&context);
                    async move { reconcile(&context).await.map_err(dbos::Error::Application) }
                },
            )
            .await
        }
    })?;
    Ok(Box::new(move |stop| {
        tokio::spawn(async move {
            loop {
                let now = chrono::Utc::now().timestamp();
                let slot = now.div_euclid(PERIOD_SECONDS);
                let id = format!("{WORKFLOW}:{slot}");
                let submission = tokio::select! {
                    () = stop.cancelled() => break,
                    result = workflow.start_with((), dbos::StartOptions {
                        workflow_id: Some(&id),
                        ..Default::default()
                    }) => result,
                };
                let until_next = (PERIOD_SECONDS - now.rem_euclid(PERIOD_SECONDS)).unsigned_abs();
                let delay = if let Err(error) = submission {
                    tracing::warn!(workflow_id = id, %error, "Member Contacts submission failed");
                    until_next.min(60)
                } else {
                    until_next
                };
                tokio::select! {
                    () = stop.cancelled() => break,
                    () = tokio::time::sleep(Duration::from_secs(delay)) => {}
                }
            }
        })
    }))
}

async fn reconcile(context: &Context) -> Result<ContactSyncReport, SyncFailed> {
    let candidates = contact_sync::member_candidates(&context.pg, None)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "Member Contacts candidates unavailable");
            SyncFailed
        })?;
    let mut report = ContactSyncReport::default();
    let mut failed = 0;
    for member_id in candidates {
        match contact_sync::sync_member_by_id(&context.pg, member_id, context.books.as_ref()).await
        {
            Ok(counts) => report += counts,
            Err(error) => {
                tracing::warn!(%member_id, %error, "Member Contacts book failed");
                failed += 1;
            }
        }
    }
    tracing::info!(?report, failed, "Member Contacts reconciliation finished");
    if failed > 0 {
        return Err(SyncFailed);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::{reconcile, register, Context, PERIOD_SECONDS, WORKFLOW};
    use cloud::contacts::FakeContactBooks;
    use sqlx::ConnectOptions;
    use std::sync::Arc;
    use store::contact_sync::ContactSyncReport;
    use store::postgres::PostgresDb;

    #[tokio::test]
    async fn the_schedule_reconciles_the_current_slot_and_fails_when_candidates_are_unreadable() {
        store::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let runtime = dbos::DBOS::new(super::super::config(url.as_str(), "member-contacts"));
            let books = Arc::new(FakeContactBooks::default());
            let starter = register(
                &runtime,
                Context {
                    pg: pg.clone(),
                    books: books.clone(),
                },
            )
            .unwrap();
            runtime.launch().await.unwrap();
            let slot = chrono::Utc::now().timestamp().div_euclid(PERIOD_SECONDS);
            let id = format!("{WORKFLOW}:{slot}");
            let stop = dbos::CancellationToken::new();
            let schedule = starter(stop.clone());
            crate::dbos_engine::schedule_loop_tests::started(&runtime, &id).await;
            let handle = runtime
                .retrieve_workflow::<ContactSyncReport, super::SyncFailed>(&id)
                .unwrap();
            assert!(handle.result().await.is_ok());
            stop.cancel();
            schedule.await.unwrap();
            runtime.shutdown().await;

            sqlx::query("ALTER TABLE person_project_role RENAME TO unavailable_role")
                .execute(pg.pool())
                .await
                .unwrap();
            let context = Context { pg, books };
            assert!(reconcile(&context).await.is_err());
        })
        .await;
    }

    /// Contact books in which one member's book refuses to open.
    struct OneClosedBook(FakeContactBooks);

    #[async_trait::async_trait]
    impl cloud::contacts::ContactBooks for OneClosedBook {
        async fn book(
            &self,
            member_email: &str,
        ) -> Result<Arc<dyn cloud::contacts::ContactBook>, cloud::contacts::ContactsError> {
            if member_email.starts_with("closed") {
                return Err(cloud::contacts::ContactsError::Authentication);
            }
            self.0.book(member_email).await
        }
    }

    /// One member's failure fails the run for a retry, after every other
    /// member's book is already current.
    #[tokio::test]
    async fn one_closed_book_fails_the_run_without_stopping_the_other_members() {
        store::test_support::with_postgres(async {
            use store::persons::{self, NewPerson, Role};
            use store::projects::{designate_dri, DriSide};
            let pg = PostgresDb::application().await.unwrap();
            let db = store::application_store::ApplicationStore::uninitialized();
            let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, "contacts").await;
            let project = store::test_support::seed_project_on_firm(&db, Some(firm), "Contacts")
                .await
                .id;
            for (email, role, side) in [
                ("closed@example.test", Role::Lawyer, DriSide::Lawyer),
                ("open@example.test", Role::Lawyer, DriSide::Lawyer),
                ("client@example.test", Role::Client, DriSide::Client),
            ] {
                let person = persons::create(&db, &NewPerson::with_role("Sample", email, role))
                    .await
                    .unwrap();
                designate_dri(&db, project, person.id, side).await.unwrap();
            }
            let books = FakeContactBooks::default();
            let closed = Context {
                pg: pg.clone(),
                books: Arc::new(OneClosedBook(books.clone())),
            };
            assert!(reconcile(&closed).await.is_err());
            let current = books.contacts("open@example.test").len();
            assert!(current > 0);

            let working = Context {
                pg,
                books: Arc::new(books.clone()),
            };
            let report = reconcile(&working).await.unwrap();
            assert_eq!(report.members, 2);
            assert_eq!(report.created, current);
            assert_eq!(books.contacts("closed@example.test").len(), current);
        })
        .await;
    }

    /// An executor that refuses the start is asked again within the minute.
    #[tokio::test]
    async fn a_refused_submission_keeps_the_schedule_waiting() {
        store::test_support::with_postgres(async {
            let runtime = dbos::DBOS::new(super::super::config(
                "postgres://example.invalid/navigator",
                "member-contacts-refused",
            ));
            let starter = register(
                &runtime,
                Context {
                    pg: PostgresDb::application().await.unwrap(),
                    books: Arc::new(FakeContactBooks::default()),
                },
            )
            .unwrap();
            let logs = crate::test_logs::capture();
            let stop = dbos::CancellationToken::new();
            let schedule = starter(stop.clone());
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                while !logs.text().contains("Member Contacts submission failed") {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            assert!(!schedule.is_finished());
            stop.cancel();
            schedule.await.unwrap();
        })
        .await;
    }
}
