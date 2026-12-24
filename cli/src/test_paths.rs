//! Scoped filesystem overrides for the test thread and its current-thread Tokio runtime.

use std::cell::RefCell;
use std::marker::PhantomData;
use std::path::PathBuf;
use std::rc::Rc;
use std::thread::LocalKey;

thread_local! {
    pub(crate) static CREDENTIALS: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    pub(crate) static WORKSPACE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    pub(crate) static JJ: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Restores the previous override before the test fixture is removed.
pub(crate) struct Override {
    key: &'static LocalKey<RefCell<Option<PathBuf>>>,
    previous: Option<PathBuf>,
    _thread_bound: PhantomData<Rc<()>>,
}

impl Override {
    pub(crate) fn new(key: &'static LocalKey<RefCell<Option<PathBuf>>>, path: PathBuf) -> Self {
        Self {
            key,
            previous: key.with(|slot| slot.replace(Some(path))),
            _thread_bound: PhantomData,
        }
    }
}

impl Drop for Override {
    fn drop(&mut self) {
        self.key.with(|slot| slot.replace(self.previous.take()));
    }
}

/// Reenter one test in a fresh process before it changes Git's environment.
pub(crate) fn run_in_subprocess(name: &str) -> bool {
    run_with_input(name, std::process::Stdio::null())
}

/// Reenter one test in a fresh process whose standard input is a terminal
/// that already holds `answers`.
pub(crate) fn run_on_terminal(name: &str, answers: &str) -> bool {
    use std::io::Write as _;
    let terminal = nix::pty::openpty(None, None).unwrap();
    let mut lawyer = std::fs::File::from(terminal.master);
    lawyer.write_all(answers.as_bytes()).unwrap();
    run_with_input(name, terminal.slave.into())
}

fn run_with_input(name: &str, input: std::process::Stdio) -> bool {
    const SELECTED: &str = "NAVIGATOR_ISOLATED_TEST";
    let (_, name) = name.split_once("::").expect("crate and test name");
    if std::env::var(SELECTED).as_deref() == Ok(name) {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env(SELECTED, name)
        .stdin(input)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
    true
}

/// Store a current lawyer login for `base` that only this test thread reads.
/// Keep both values alive for as long as the test resolves the session.
pub(crate) fn stored_login(base: &str) -> (Override, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("navigator.json");
    let mut creds = crate::credentials::Credentials::default();
    creds.set(
        base,
        crate::credentials::HostCredential {
            token: "synthetic-token".into(),
            person_email: Some("lawyer@example.com".into()),
            role: Some("lawyer".into()),
            expires_at: 4_000_000_000,
        },
    );
    crate::credentials::save(&path, &creds).unwrap();
    (Override::new(&CREDENTIALS, path), dir)
}

/// A loopback origin that answers one request and hangs up before the body
/// its headers promise is complete.
pub(crate) async fn hangs_up_mid_body() -> String {
    answers_then_hangs_up(vec![
        "HTTP/1.1 200 OK\r\nContent-Length: 16\r\n\r\n%PDF".into()
    ])
    .await
}

/// A loopback origin that gives each connection the next raw answer and
/// closes it. An empty answer drops the request.
pub(crate) async fn answers_then_hangs_up(answers: Vec<String>) -> String {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        for answer in answers {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 4096];
            let asked = socket.read(&mut request).await.unwrap();
            assert!(asked > 0);
            socket.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    base
}
