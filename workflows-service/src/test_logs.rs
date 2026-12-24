//! Reads back what the code under test logs on the current thread.

pub(crate) struct Logs {
    file: tempfile::NamedTempFile,
    _guard: tracing::subscriber::DefaultGuard,
}

/// Collect every `INFO` and louder line this thread logs until the value drops.
/// A test's tasks share its thread under the default `tokio::test` runtime.
pub(crate) fn capture() -> Logs {
    let file = tempfile::NamedTempFile::new().unwrap();
    let guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file.reopen().unwrap()))
            .finish(),
    );
    Logs {
        file,
        _guard: guard,
    }
}

impl Logs {
    pub(crate) fn text(&self) -> String {
        std::fs::read_to_string(self.file.path()).unwrap()
    }
}
