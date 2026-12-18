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
