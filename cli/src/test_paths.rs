//! Scoped filesystem overrides for the test thread and its current-thread Tokio runtime.

use std::cell::RefCell;
use std::marker::PhantomData;
use std::path::PathBuf;
use std::rc::Rc;
use std::thread::LocalKey;

thread_local! {
    pub(crate) static CREDENTIALS: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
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
    const SELECTED: &str = "NAVIGATOR_ISOLATED_TEST";
    let (_, name) = name.split_once("::").expect("crate and test name");
    if std::env::var(SELECTED).as_deref() == Ok(name) {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env(SELECTED, name)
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
