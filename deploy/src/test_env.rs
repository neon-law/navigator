//! The environment variables a test changes, put back when it ends.

use std::ffi::OsString;

/// The values `keys` held at [`of`](Self::of); dropping it restores each one,
/// and removes a variable that was unset.
pub(crate) struct RestoreEnv(Vec<(&'static str, Option<OsString>)>);

impl RestoreEnv {
    pub(crate) fn of(keys: impl IntoIterator<Item = &'static str>) -> Self {
        Self(
            keys.into_iter()
                .map(|key| (key, std::env::var_os(key)))
                .collect(),
        )
    }
}

impl Drop for RestoreEnv {
    fn drop(&mut self) {
        for (key, value) in self.0.drain(..) {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

/// Every event this thread logs while the guard lives.
pub(crate) struct Logs {
    text: tempfile::NamedTempFile,
    _subscriber: tracing::subscriber::DefaultGuard,
}

impl Logs {
    pub(crate) fn capture() -> Self {
        let text = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::sync::Arc::new(text.reopen().unwrap()))
            .finish();
        Self {
            text,
            _subscriber: tracing::subscriber::set_default(subscriber),
        }
    }

    pub(crate) fn text(&self) -> String {
        std::fs::read_to_string(self.text.path()).unwrap()
    }
}

/// Stand-in `gcloud` and `kubectl` that refuse any call whose arguments
/// contain `needle` and accept every other one, until the guard drops.
pub(crate) fn cloud_tools_refusing(needle: &str) -> (tempfile::TempDir, RestoreEnv) {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = tempfile::tempdir().unwrap();
    for tool in ["gcloud", "kubectl"] {
        let path = bin.path().join(tool);
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\n[ \"$1\" != --context ] || cat >/dev/null\n\
                 case \"$*\" in *'{needle}'*) echo PERMISSION_DENIED >&2; exit 1 ;; esac\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let restore = RestoreEnv::of(["PATH"]);
    std::env::set_var("PATH", format!("{}:/bin:/usr/bin", bin.path().display()));
    (bin, restore)
}

/// A deployments tree whose one row, `example-deployment`, names no image registry, so it loads and cannot ship.
pub(crate) fn unshippable_tree() -> tempfile::TempDir {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/deployment-tree/deployments/example-deployment");
    let tree = tempfile::tempdir().unwrap();
    let row = tree.path().join("deployments/example-deployment");
    std::fs::create_dir_all(&row).unwrap();
    std::fs::copy(
        source.join("secrets.enc.yaml"),
        row.join("secrets.enc.yaml"),
    )
    .unwrap();
    let config = std::fs::read_to_string(source.join("config.toml")).unwrap();
    let kept: Vec<&str> = config
        .lines()
        .filter(|line| !line.starts_with("NAVIGATOR_IMAGE_REGISTRY"))
        .collect();
    std::fs::write(row.join("config.toml"), kept.join("\n")).unwrap();
    tree
}

/// A command that cannot start its runtime says so and exits non-zero. The
/// child process runs out of file descriptors before each command starts.
#[test]
fn a_command_that_cannot_start_a_runtime_fails() {
    use std::process::ExitCode;
    const CHILD: &str = "NAVIGATOR_EXAMPLE_DESCRIPTOR_LIMIT";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new("sh")
            .args(["-c", "ulimit -n 128 && exec \"$0\" \"$@\""])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "test_env::a_command_that_cannot_start_a_runtime_fails",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let folder = std::path::Path::new("absent");
    let origin = || Some("http://127.0.0.1:9".to_owned());
    std::env::remove_var("NAVIGATOR_KIND_NATIVE");
    for (name, command, code) in [
        (
            "assets verify",
            &(|| crate::assets::run_verify(folder, origin())) as &dyn Fn() -> ExitCode,
            2,
        ),
        (
            "assets fetch-referenced",
            &|| crate::assets::run_fetch_referenced(folder, folder, origin()),
            2,
        ),
        (
            "forms fields",
            &|| crate::forms_sync::run_fields("example", None, false),
            2,
        ),
        ("clauses list", &crate::clauses::list, 1),
        ("clauses show", &|| crate::clauses::show("example@1"), 1),
        (
            "postgres health",
            &|| crate::postgres_ops::run(crate::postgres_ops::PostgresCmd::Health),
            2,
        ),
        (
            "postgres admission",
            &|| crate::postgres_admission::run(false),
            2,
        ),
    ] {
        let mut held = Vec::new();
        while let Ok(file) = std::fs::File::open("/dev/null") {
            held.push(file);
        }
        let outcome = command();
        drop(held);
        assert_eq!(outcome, ExitCode::from(code), "{name}");
    }
}

#[test]
fn dropping_the_guard_restores_a_set_variable_and_removes_an_unset_one() {
    const SET: &str = "NAVIGATOR_EXAMPLE_RESTORED";
    const UNSET: &str = "NAVIGATOR_EXAMPLE_REMOVED";
    std::env::set_var(SET, "before");
    std::env::remove_var(UNSET);
    let guard = RestoreEnv::of([SET, UNSET]);
    std::env::set_var(SET, "during");
    std::env::set_var(UNSET, "during");
    drop(guard);
    assert_eq!(std::env::var(SET).as_deref(), Ok("before"));
    assert!(std::env::var_os(UNSET).is_none());
    std::env::remove_var(SET);
}
