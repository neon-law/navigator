//! A PostgreSQL connection that fails one chosen statement, for tests.
//!
//! A real loopback relay stands between SQLx and the fixture server. It
//! replaces the Nth statement of an operation with one the server refuses, or
//! first lets another writer change the database. Every other byte passes
//! through, so transactions, locks, and constraints behave as they do live.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};

use crate::application_store::ApplicationStore;
use crate::postgres::PostgresDb;

/// One run of the operation under test. It answers whether the operation refused.
pub type Attempt<'a> = Pin<Box<dyn Future<Output = bool> + 'a>>;

/// A sweep that passes this many runs is not converging.
const MOST_STATEMENTS: usize = 400;

#[derive(Default)]
struct Strike {
    /// Statements left before one is refused; zero refuses none.
    remaining: usize,
    /// The text of the statement another writer precedes, and that writer's SQL.
    interleaved: Option<(String, String)>,
    /// The pool the chosen statement closes instead of being refused.
    closes: Option<PostgresDb>,
    /// The statement the strike landed on.
    struck: Option<String>,
}

enum Blow {
    Refuse,
    Precede(String),
    Close(PostgresDb),
}

impl Strike {
    /// Decide what happens to one application statement.
    fn on(&mut self, statement: &str) -> Option<Blow> {
        if let Some((_, sql)) = self
            .interleaved
            .take_if(|(before, _)| statement.contains(before.as_str()))
        {
            self.struck = Some(statement.to_owned());
            return Some(Blow::Precede(sql));
        }
        if self.remaining != 1 {
            self.remaining = self.remaining.saturating_sub(1);
            return None;
        }
        self.remaining = 0;
        self.struck = Some(statement.to_owned());
        Some(self.closes.take().map_or(Blow::Refuse, Blow::Close))
    }
}

type Shared = Arc<Mutex<Strike>>;

struct Relay {
    pg: PostgresDb,
    strike: Shared,
    accept: tokio::task::JoinHandle<()>,
}

impl Relay {
    /// Relay to the database `direct` reaches, with `writer` as the other writer.
    async fn beside(direct: &PostgresDb, writer: PostgresDb) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let options = direct.pool().connect_options();
        let upstream = (options.get_host().to_owned(), options.get_port());
        let strike = Shared::default();
        let accept = tokio::spawn(accept(listener, upstream, writer, strike.clone()));
        let options = (*options).clone().host("127.0.0.1").port(port);
        let pg = PostgresDb::connect(options).await.unwrap();
        Self { pg, strike, accept }
    }

    /// Run `attempt` under `strike`. Answers whether the strike landed and
    /// whether the operation refused.
    async fn run(&self, strike: Strike, attempt: Attempt<'_>) -> (Option<String>, bool) {
        let admitted = self.pg.admit_application().await.is_ok();
        *self.strike.lock().unwrap() = strike;
        let scoped = PostgresDb::with_test_db(self.pg.clone(), async {
            if admitted {
                let scoped = PostgresDb::with_application_db(self.pg.clone(), attempt);
                scoped.await.unwrap()
            } else {
                attempt.await
            }
        });
        let refused = scoped.await;
        let landed = std::mem::take(&mut *self.strike.lock().unwrap()).struck;
        (landed, refused)
    }

    /// Close every relayed connection, so the owned fixture can be dropped.
    async fn close(self) {
        self.pg.pool().close().await;
        self.accept.abort();
    }
}

/// Fail each statement of an operation in turn until one run reaches no more
/// statements. Answers the statements whose failure the operation did not report.
///
/// `attempt` runs once per statement and once more unharmed, so a refusal that
/// left something behind shows up as a changed later run.
///
/// # Panics
/// Panics when the relay cannot reach the fixture, the unharmed run is refused,
/// or an attempt panics.
pub async fn unreported_failures(
    direct: &PostgresDb,
    attempt: &mut dyn FnMut(ApplicationStore, PostgresDb) -> Attempt<'static>,
) -> Vec<String> {
    use futures::FutureExt as _;
    let relay = Relay::beside(direct, direct.clone()).await;
    let swept = std::panic::AssertUnwindSafe(async {
        let mut unreported = Vec::new();
        for nth in 1.. {
            assert!(nth <= MOST_STATEMENTS, "each run issues more statements");
            let run = attempt(relay.pg.clone().into(), relay.pg.clone());
            let strike = Strike {
                remaining: nth,
                ..Strike::default()
            };
            let (struck, refused) = relay.run(strike, run).await;
            let Some(statement) = struck else {
                assert!(!refused, "the unharmed run must succeed");
                break;
            };
            if !refused {
                unreported.push(statement);
            }
        }
        unreported
    })
    .catch_unwind()
    .await;
    relay.close().await;
    swept.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// Run `attempt` while another writer commits `sql` just before the first
/// statement that contains `before`. Answers whether the operation refused.
///
/// # Panics
/// Panics when the operation never reaches that statement or `sql` fails.
pub async fn refused_after_interleaving(
    direct: &PostgresDb,
    before: &str,
    sql: &str,
    attempt: &mut dyn FnMut(ApplicationStore, PostgresDb) -> Attempt<'static>,
) -> bool {
    refused_after_interleaving_by(direct, direct.clone(), before, sql, attempt).await
}

/// [`refused_after_interleaving`], with the other writer in the database `writer` reaches.
///
/// # Panics
/// As [`refused_after_interleaving`].
pub async fn refused_after_interleaving_by(
    direct: &PostgresDb,
    writer: PostgresDb,
    before: &str,
    sql: &str,
    attempt: &mut dyn FnMut(ApplicationStore, PostgresDb) -> Attempt<'static>,
) -> bool {
    use futures::FutureExt as _;
    let relay = Relay::beside(direct, writer).await;
    let run = attempt(relay.pg.clone().into(), relay.pg.clone());
    let strike = Strike {
        interleaved: Some((before.to_owned(), sql.to_owned())),
        ..Strike::default()
    };
    let ran = std::panic::AssertUnwindSafe(relay.run(strike, run))
        .catch_unwind()
        .await;
    relay.close().await;
    let (struck, refused) = ran.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    assert!(struck.is_some());
    refused
}

/// Make `table` drop every new row without an error, as a rule or trigger can.
///
/// # Panics
/// Panics when the fixture refuses the trigger.
pub async fn discard_inserts(direct: &PostgresDb, table: &str) {
    let trigger = format!(
        "CREATE OR REPLACE FUNCTION discard_row() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RETURN NULL; END $$; \
         CREATE TRIGGER discard_row BEFORE INSERT ON {table} \
         FOR EACH ROW EXECUTE FUNCTION discard_row()"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(trigger))
        .execute(direct.pool())
        .await
        .unwrap();
}

/// Run `attempt` in a process whose own database pool is closed. Handles the
/// operation already holds keep working. Answers whether the operation refused.
///
/// # Panics
/// Panics when `attempt` does.
pub async fn refused_while_unavailable(direct: &PostgresDb, attempt: Attempt<'_>) -> bool {
    let closed = PostgresDb::connect((*direct.pool().connect_options()).clone())
        .await
        .unwrap();
    closed.pool().close().await;
    let attempt = crate::postgres::APPLICATION_POSTGRES.scope(closed, attempt);
    crate::postgres::TEST_POSTGRES.scope(None, attempt).await
}

/// Close the process's pool while each statement of an operation runs in turn,
/// so the next connection it asks for is not there. Gives one answer per
/// statement.
///
/// # Panics
/// Panics when the relay cannot reach the fixture, or an attempt panics.
pub async fn answers_as_the_pool_closes<'a>(
    direct: &PostgresDb,
    attempt: &dyn Fn() -> Attempt<'a>,
) -> Vec<bool> {
    let mut answers = Vec::new();
    for nth in 1.. {
        let relay = Relay::beside(direct, direct.clone()).await;
        let strike = Strike {
            remaining: nth,
            closes: Some(relay.pg.clone()),
            ..Strike::default()
        };
        let (closed, answer) = relay.run(strike, attempt()).await;
        relay.close().await;
        if closed.is_none() {
            break;
        }
        answers.push(answer);
    }
    answers
}

/// Run `attempt` in a process that holds an application pool and whose
/// environment names no database. Answers whether the operation refused.
///
/// # Panics
/// Panics when `attempt` does.
pub async fn refused_while_unconfigured(direct: &PostgresDb, attempt: Attempt<'_>) -> bool {
    let attempt = crate::postgres::TEST_POSTGRES.scope(None, attempt);
    let held = crate::postgres::APPLICATION_POSTGRES.scope(direct.clone(), attempt);
    held.await
}

async fn accept(
    listener: TcpListener,
    upstream: (String, u16),
    direct: PostgresDb,
    strike: Shared,
) {
    loop {
        let (client, _) = listener.accept().await.unwrap();
        let server = TcpStream::connect(&upstream).await.unwrap();
        // Each message is forwarded alone. Without this, Linux holds the second
        // one back until the first is acknowledged, about 40 ms later.
        client.set_nodelay(true).unwrap();
        server.set_nodelay(true).unwrap();
        let (mut from_server, to_server) = server.into_split();
        let (from_client, mut to_client) = client.into_split();
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut from_server, &mut to_client).await;
        });
        tokio::spawn(relay_statements(
            from_client,
            to_server,
            direct.clone(),
            strike.clone(),
        ));
    }
}

/// Carry the client's messages to the server until either side closes.
async fn relay_statements(
    mut client: OwnedReadHalf,
    mut server: OwnedWriteHalf,
    direct: PostgresDb,
    strike: Shared,
) -> std::io::Result<()> {
    let mut prepared = HashMap::new();
    let mut startup = true;
    loop {
        let (kind, body) = read_message(&mut client, startup).await?;
        startup = false;
        let (kind, body) = strike_message(&direct, &strike, &mut prepared, kind, body).await;
        let length = u32::try_from(body.len() + 4).unwrap().to_be_bytes();
        let message = [kind.as_slice(), &length, &body].concat();
        server.write_all(&message).await?;
    }
}

/// The startup message has no type byte; every later one does.
async fn read_message(
    client: &mut OwnedReadHalf,
    startup: bool,
) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let mut kind = vec![0; usize::from(!startup)];
    client.read_exact(&mut kind).await?;
    let mut body = vec![0; client.read_u32().await? as usize - 4];
    client.read_exact(&mut body).await?;
    Ok((kind, body))
}

/// Count application statements, and replace or precede the chosen one.
async fn strike_message(
    direct: &PostgresDb,
    strike: &Shared,
    prepared: &mut HashMap<Vec<u8>, String>,
    kind: Vec<u8>,
    body: Vec<u8>,
) -> (Vec<u8>, Vec<u8>) {
    let mut fields = body.split(|byte| *byte == 0);
    let statement = match kind.as_slice() {
        b"P" => {
            let name = fields.next().unwrap_or_default().to_vec();
            let sql = String::from_utf8_lossy(fields.next().unwrap_or_default());
            prepared.insert(name, sql.into_owned());
            None
        }
        b"B" => prepared.get(fields.nth(1).unwrap_or_default()).cloned(),
        b"Q" => Some(String::from_utf8_lossy(&body).into_owned()),
        _ => None,
    };
    // SQLx resolves column types through the catalog on first use, and a
    // rollback is the operation's own recovery.
    let statement =
        statement.filter(|sql| !sql.contains("pg_catalog.") && !sql.starts_with("ROLLBACK"));
    let blow = statement.and_then(|sql| strike.lock().unwrap().on(&sql));
    match blow {
        None => return (kind, body),
        Some(Blow::Precede(sql)) => {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(direct.pool())
                .await
                .unwrap();
            return (kind, body);
        }
        Some(Blow::Close(pg)) => {
            tokio::spawn(async move { pg.pool().close().await });
            tokio::task::yield_now().await;
            return (kind, body);
        }
        Some(Blow::Refuse) => {}
    }
    if kind == b"Q" {
        return (kind, b"synthetic refusal\0".to_vec());
    }
    // Two parameter formats for no parameters. An unknown statement name would
    // not do: SQLx prepares it again and retries.
    let mut named = body.splitn(3, |byte| *byte == 0);
    let mut malformed = named.next().unwrap_or_default().to_vec();
    malformed.push(0);
    malformed.extend_from_slice(named.next().unwrap_or_default());
    malformed.extend_from_slice(&[0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0]);
    (kind, malformed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::with_postgres;

    async fn rename_twice(pg: PostgresDb) -> Result<(), sqlx::Error> {
        let mut tx = pg.pool().begin().await?;
        for name in ["first", "second"] {
            sqlx::query("UPDATE sample SET name=$1")
                .bind(name)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await
    }

    async fn name(pg: &PostgresDb) -> Option<String> {
        sqlx::query_scalar("SELECT name FROM sample")
            .fetch_optional(pg.pool())
            .await
            .unwrap()
    }

    /// BEGIN, two updates, and COMMIT each fail once; only the last, unharmed
    /// run changes the row.
    #[tokio::test]
    async fn each_statement_fails_once_and_only_the_unharmed_run_commits() {
        with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            sqlx::raw_sql("CREATE TABLE sample(name TEXT); INSERT INTO sample VALUES ('original')")
                .execute(pg.pool())
                .await
                .unwrap();
            let mut runs = 0;
            let direct = pg.clone();
            let unreported = unreported_failures(&pg, &mut |_, pg| {
                runs += 1;
                let direct = direct.clone();
                Box::pin(async move {
                    assert_eq!(name(&direct).await.as_deref(), Some("original"));
                    rename_twice(pg).await.is_err()
                })
            })
            .await;
            assert_eq!((unreported, runs), (Vec::new(), 5));
            assert_eq!(name(&pg).await.as_deref(), Some("second"));

            let refused =
                refused_after_interleaving(&pg, "BEGIN", "DROP TABLE sample", &mut |_, pg| {
                    Box::pin(async move { rename_twice(pg).await.is_err() })
                })
                .await;
            assert!(refused);
        })
        .await;
    }

    /// An attempt that panics fails its own test with its own message.
    #[tokio::test]
    async fn a_panicking_attempt_is_not_mistaken_for_a_refusal() {
        use futures::FutureExt as _;
        fn attempt(_: ApplicationStore, _: PostgresDb) -> Attempt<'static> {
            Box::pin(async { panic!("synthetic panic") })
        }
        with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let mut attempt = attempt;
            let swept = std::panic::AssertUnwindSafe(unreported_failures(&pg, &mut attempt))
                .catch_unwind()
                .await
                .unwrap_err();
            assert_eq!(swept.downcast_ref(), Some(&"synthetic panic"));
            let raced = refused_after_interleaving(&pg, "BEGIN", "SELECT 1", &mut attempt);
            let raced = std::panic::AssertUnwindSafe(raced).catch_unwind().await;
            assert_eq!(raced.unwrap_err().downcast_ref(), Some(&"synthetic panic"));
        })
        .await;
    }
}
