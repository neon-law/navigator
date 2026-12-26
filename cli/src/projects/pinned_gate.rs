//! Run a Project's gate with the release declared in its manifest.

use std::ffi::OsString;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, Context as _, Result};
use sha2::{Digest as _, Sha256};

const DELEGATED_RELEASE: &str = "NAVIGATOR_PINNED_GATE_DELEGATED";

/// The mutually exclusive gate modes admitted by the command parser.
pub enum GateMode {
    TrackedFiles,
    ChangedPointers(String),
    Content {
        ci: bool,
        check: bool,
        deep: bool,
        offline: bool,
        all: bool,
    },
}

/// `navigator project gate --offline` in the working directory.
#[cfg(test)]
pub(crate) async fn dispatch_offline() -> ExitCode {
    dispatch(GateMode::Content {
        ci: false,
        check: false,
        deep: false,
        offline: true,
        all: false,
    })
    .await
}

/// Select the manifest's release for every gate mode before any content pass.
pub async fn dispatch(mode: GateMode) -> ExitCode {
    let (ci, check, deep, offline, all, tracked_files, since) = match &mode {
        GateMode::TrackedFiles => (false, false, false, false, false, true, None),
        GateMode::ChangedPointers(reference) => {
            (false, true, false, false, false, false, Some(reference))
        }
        GateMode::Content {
            ci,
            check,
            deep,
            offline,
            all,
        } => (*ci, *check, *deep, *offline, *all, false, None),
    };
    let root = match crate::gate_root() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("navigator: {error}");
            return ExitCode::from(2);
        }
    };
    if super::firm_workspace::recognizes(&root) {
        if since.is_some() {
            eprintln!("navigator: --since checks changed pointers in a Project repository");
            return ExitCode::from(2);
        }
        if let Some(refusal) = super::gate::ci_flag_refusal(ci, std::env::var("CI").ok().as_deref())
        {
            eprintln!("{refusal}");
            return ExitCode::from(2);
        }
        return super::firm_workspace::gate(&root);
    }
    let mut arguments: Vec<_> = [
        (ci, "--ci"),
        (check, "--check"),
        (deep, "--deep"),
        (offline, "--offline"),
        (all, "--all"),
        (tracked_files, "--tracked-files"),
    ]
    .into_iter()
    .filter_map(|(enabled, flag)| enabled.then_some(flag))
    .collect();
    if let Some(reference) = since {
        arguments.extend(["--since", reference.as_str()]);
    }
    let delegated = std::env::var_os(DELEGATED_RELEASE).is_some();
    if let Some(line) = version_line(&root, delegated) {
        eprintln!("navigator project gate: {line}");
    }
    match run(&root, crate::published_cli_version(), &arguments).await {
        Ok(Some(outcome)) => outcome,
        Ok(None) if tracked_files => crate::run_tracked_files_gate(),
        Ok(None) => match since {
            Some(reference) => crate::commands::run_changed_pointer_gate(&root, reference).await,
            None => crate::commands::run_gate(&root, ci, check, deep, offline, all).await,
        },
        Err(error) => {
            eprintln!("navigator: pinned Project gate is unavailable: {error:#}");
            ExitCode::from(2)
        }
    }
}

/// What the manifest says about the Project's Navigator version. A missing or
/// unreadable manifest says nothing here; the gate reports it as a finding. A
/// delegated release says nothing either, because the first process has said it.
fn version_line(root: &Path, delegated: bool) -> Option<String> {
    if delegated {
        return None;
    }
    let contents = std::fs::read_to_string(root.join(super::manifest::FILE)).ok()?;
    let version = rules::project_manifest::pinned_version(&contents).ok()?;
    Some(version.map_or_else(
        || "navigator.yaml pins no Navigator version".into(),
        |version| format!("Project uses Navigator {version} (navigator.yaml)"),
    ))
}

/// Delegate before the installed release reads or fixes Project content. A
/// matching release (or a repository without a pin) keeps the normal gate.
async fn run(root: &Path, running_release: &str, arguments: &[&str]) -> Result<Option<ExitCode>> {
    let base = project_scaffold::RELEASE_DOWNLOAD_BASE;
    run_from(base, root, running_release, arguments).await
}

/// The name a published release archive carries for this machine.
fn release_platform(os: &str, arch: &str) -> Result<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("macos"),
        ("linux", "x86_64") => Ok("linux"),
        _ => Err(anyhow!("no pinned Navigator release for {os}/{arch}")),
    }
}

async fn run_from(
    release_base: &str,
    root: &Path,
    running_release: &str,
    arguments: &[&str],
) -> Result<Option<ExitCode>> {
    let manifest = root.join(super::manifest::FILE);
    let contents = match std::fs::read_to_string(&manifest) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("read navigator.yaml for the gate release"),
    };
    // Read only the version: a newer manifest schema must not reject content
    // before the pinned release has a chance to check its own schema.
    let Some(pin) =
        rules::project_manifest::pinned_version(&contents).map_err(anyhow::Error::msg)?
    else {
        return Ok(None);
    };
    if !crate::release::is_release_version(&pin) {
        return Err(anyhow!(
            "navigator.yaml version `{pin}` must be an exact Navigator release tag"
        ));
    }
    if pin == running_release {
        return Ok(None);
    }
    // A local build names no published release. It runs the gate itself, so
    // the change it carries is what the gate tests.
    if running_release.is_empty() {
        eprintln!(
            "navigator: local build {} runs the gate in place of pinned release {pin}",
            crate::display_version()
        );
        return Ok(None);
    }
    // A version-shaped Cargo fallback is not proof of a published release.
    // Never let an unrecognized cached build delegate to itself indefinitely.
    if let Some(delegated) = std::env::var_os(DELEGATED_RELEASE) {
        return Err(anyhow!(
            "gate already delegated to release {}; this executable cannot confirm pinned release {pin}; \
             refusing to delegate again; remove the cached executable and retry",
            delegated.to_string_lossy()
        ));
    }
    let platform = release_platform(std::env::consts::OS, std::env::consts::ARCH)?;
    let binary = cache_root()?
        .join("navigator/releases")
        .join(&pin)
        .join(platform)
        .join("navigator");
    if !binary.exists() {
        eprintln!("navigator: downloading gate release {pin}");
        download(release_base, &pin, platform, &binary).await?;
    }
    verify_version(&binary, &pin).await?;
    let status = tokio::process::Command::new(&binary)
        .args(["project", "gate"])
        .args(arguments)
        .current_dir(root)
        .env_remove("NAVIGATOR_RELEASE_TAG")
        .env(DELEGATED_RELEASE, &pin)
        .status()
        .await
        .with_context(|| format!("run gate release {pin} at {}", binary.display()))?;
    let code = status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .unwrap_or(1);
    Ok(Some(ExitCode::from(code)))
}

pub(crate) fn cache_root() -> Result<PathBuf> {
    cache_root_from(std::env::var_os("XDG_CACHE_HOME"), std::env::var_os("HOME"))
}

fn cache_root_from(xdg: Option<OsString>, home: Option<OsString>) -> Result<PathBuf> {
    if let Some(path) = xdg.filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    home.filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(path).join(".cache"))
        .ok_or_else(|| anyhow!("set XDG_CACHE_HOME or HOME to cache the pinned gate release"))
}

async fn verify_version(binary: &Path, pin: &str) -> Result<()> {
    let output = tokio::process::Command::new(binary)
        .arg("--version")
        .env_remove("NAVIGATOR_RELEASE_TAG")
        .output()
        .await
        .with_context(|| format!("check gate release at {}", binary.display()))?;
    if !output.status.success()
        || String::from_utf8_lossy(&output.stdout).trim() != format!("navigator {pin}")
    {
        return Err(anyhow!(
            "{} does not report navigator {pin}; remove this cached executable and retry",
            binary.display()
        ));
    }
    Ok(())
}

async fn download(release_base: &str, pin: &str, platform: &str, destination: &Path) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .user_agent("navigator-cli")
        .build()?;
    download_from(&client, release_base, pin, platform, destination).await
}

async fn download_from(
    client: &reqwest::Client,
    release_base: &str,
    pin: &str,
    platform: &str,
    destination: &Path,
) -> Result<()> {
    let asset = format!("navigator-{pin}-{platform}.tar.gz");
    let base = format!("{release_base}/{pin}/{asset}");
    let checksum = client
        .get(format!("{base}.sha256"))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await
        .context("read the pinned release checksum")?;
    let bytes = client
        .get(&base)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    verify_checksum(&bytes, &checksum, &asset)?;
    let executable = extract_executable(&bytes)?;
    let parent = destination
        .parent()
        .context("pinned release cache has no parent")?;
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&executable)?;
    temporary
        .as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o755))?;
    temporary.as_file().sync_all()?;
    let temporary = temporary.into_temp_path();
    verify_version(&temporary, pin).await?;
    match temporary.persist_noclobber(destination) {
        Ok(()) => Ok(()),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.error).context("publish the pinned gate executable"),
    }
}

fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

fn verify_checksum(bytes: &[u8], checksum: &str, asset: &str) -> Result<()> {
    let fields: Vec<_> = checksum.split_whitespace().collect();
    let actual = sha256(bytes);
    if fields.len() != 2 || fields[0] != actual || fields[1].trim_start_matches('*') != asset {
        return Err(anyhow!(
            "checksum verification failed for pinned gate archive {asset}"
        ));
    }
    Ok(())
}

fn extract_executable(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.path()?.as_ref() == Path::new("navigator") && entry.header().entry_type().is_file()
        {
            let mut executable = Vec::new();
            std::io::copy(&mut entry, &mut executable)?;
            return Ok(executable);
        }
    }
    Err(anyhow!(
        "the pinned gate archive contains no navigator executable"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_line_names_the_pin_once() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        assert_eq!(version_line(root, false), None);
        let manifest = |contents: &str| std::fs::write(root.join("navigator.yaml"), contents);
        manifest("version: 26.10.24\n").unwrap();
        assert_eq!(
            version_line(root, false).as_deref(),
            Some("Project uses Navigator 26.10.24 (navigator.yaml)")
        );
        assert_eq!(version_line(root, true), None);
        manifest("project: synthetic\n").unwrap();
        assert_eq!(
            version_line(root, false).as_deref(),
            Some("navigator.yaml pins no Navigator version")
        );
        manifest("version: [").unwrap();
        assert_eq!(version_line(root, false), None);
    }

    #[tokio::test]
    async fn no_manifest_or_matching_pin_keeps_the_installed_gate() {
        let temporary = tempfile::tempdir().unwrap();
        assert!(run(temporary.path(), "26.10.24", &[])
            .await
            .unwrap()
            .is_none());
        std::fs::write(
            temporary.path().join("navigator.yaml"),
            "version: 26.10.24\n",
        )
        .unwrap();
        assert!(run(temporary.path(), "26.10.24", &[])
            .await
            .unwrap()
            .is_none());
        std::fs::write(
            temporary.path().join("navigator.yaml"),
            "project: synthetic\n",
        )
        .unwrap();
        assert!(run(temporary.path(), "26.10.24", &[])
            .await
            .unwrap()
            .is_none());
    }

    #[test]
    fn checksum_must_match_both_bytes_and_exact_archive_name() {
        let bytes = b"synthetic archive";
        let digest = sha256(bytes);
        let checksum = format!("{digest}  navigator-26.10.24-macos.tar.gz\n");
        assert!(verify_checksum(bytes, &checksum, "navigator-26.10.24-macos.tar.gz").is_ok());
        assert!(verify_checksum(b"changed", &checksum, "navigator-26.10.24-macos.tar.gz").is_err());
        assert!(verify_checksum(bytes, &checksum, "another.tar.gz").is_err());
    }

    #[test]
    fn extraction_ignores_other_archive_members() {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut archive = tar::Builder::new(encoder);
        for (name, bytes) in [
            ("LICENSE", b"license".as_slice()),
            ("navigator", b"executable".as_slice()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            archive.append_data(&mut header, name, bytes).unwrap();
        }
        let bytes = archive.into_inner().unwrap().finish().unwrap();
        assert_eq!(extract_executable(&bytes).unwrap(), b"executable");
        assert!(extract_executable(b"invalid archive").is_err());
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let empty = tar::Builder::new(encoder);
        let bytes = empty.into_inner().unwrap().finish().unwrap();
        let error = extract_executable(&bytes).unwrap_err();
        assert!(error.to_string().contains("no navigator executable"));
    }

    #[tokio::test]
    async fn an_unreadable_manifest_or_release_host_stops_the_gate() {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir(project.path().join("navigator.yaml")).unwrap();
        let error = run(project.path(), "26.10.24", &[]).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("read navigator.yaml for the gate release"));
        // A local build names no release, so it runs the gate itself.
        let local = tempfile::tempdir().unwrap();
        std::fs::write(local.path().join("navigator.yaml"), "version: 26.10.23\n").unwrap();
        assert!(run(local.path(), "", &[]).await.unwrap().is_none());

        let destination = project.path().join("navigator");
        let unreachable = download_from(
            &reqwest::Client::new(),
            "http://127.0.0.1:1",
            "26.10.24",
            "macos",
            &destination,
        )
        .await;
        assert!(unreachable.is_err());
        assert!(!destination.exists());
    }

    #[tokio::test]
    async fn a_firm_workspace_refuses_project_modes_and_a_repository_checks_changed_pointers() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_firm_workspace_refuses_project_modes_and_a_repository_checks_changed_pointers"
        )) {
            return;
        }
        let parent = tempfile::tempdir().unwrap();
        let repository = |name: &str| {
            let root = parent.path().join(name);
            std::fs::create_dir_all(root.join(".git")).unwrap();
            std::fs::write(root.join("README.md"), "# Synthetic\n").unwrap();
            std::env::set_current_dir(&root).unwrap();
        };
        std::env::remove_var("CI");
        repository("workspace");
        let since = || GateMode::ChangedPointers("main".into());
        assert_eq!(dispatch(since()).await, ExitCode::from(2));
        let content = |ci: bool| GateMode::Content {
            ci,
            check: false,
            deep: false,
            offline: false,
            all: false,
        };
        assert_eq!(dispatch(content(true)).await, ExitCode::from(2));
        std::fs::write("stray.txt", "not part of a Firm workspace").unwrap();
        assert_ne!(dispatch(content(false)).await, ExitCode::SUCCESS);

        // Without a pin the installed release reads the changed pointers,
        // and an uninitialized repository has no reference to compare.
        repository("matter");
        assert_ne!(dispatch(since()).await, ExitCode::SUCCESS);
        // The tracked-files mode needs a declared Project, and a pin that is
        // not a release tag stops every mode.
        assert_eq!(dispatch(GateMode::TrackedFiles).await, ExitCode::from(2));
        std::fs::write("navigator.yaml", "version: latest\n").unwrap();
        assert_eq!(dispatch(since()).await, ExitCode::from(2));
    }

    #[tokio::test]
    async fn unavailable_release_fails_without_installing_a_fallback() {
        let server = wiremock::MockServer::start().await;
        let temporary = tempfile::tempdir().unwrap();
        let destination = temporary.path().join("navigator");
        let result = download_from(
            &reqwest::Client::new(),
            &server.uri(),
            "26.10.24",
            "macos",
            &destination,
        )
        .await;
        assert!(result.is_err());
        assert!(!destination.exists());
    }

    #[tokio::test]
    async fn corrupted_archive_is_rejected_before_extracting_or_running_it() {
        use wiremock::{matchers::path, Mock, ResponseTemplate};
        let server = wiremock::MockServer::start().await;
        let asset = "navigator-26.10.24-macos.tar.gz";
        Mock::given(path(format!("/26.10.24/{asset}.sha256")))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(format!("{}  {asset}", "0".repeat(64))),
            )
            .mount(&server)
            .await;
        Mock::given(path(format!("/26.10.24/{asset}")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"corrupt archive"))
            .mount(&server)
            .await;
        let temporary = tempfile::tempdir().unwrap();
        let destination = temporary.path().join("navigator");
        let error = download_from(
            &reqwest::Client::new(),
            &server.uri(),
            "26.10.24",
            "macos",
            &destination,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("checksum verification failed"));
        assert!(!destination.exists());
    }

    /// Serve `script` as the published release `version`, with its checksum.
    async fn published(version: &str, platform: &str, script: &[u8]) -> wiremock::MockServer {
        use wiremock::{matchers::path, Mock, ResponseTemplate};
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut archive = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(script.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        archive
            .append_data(&mut header, "navigator", script)
            .unwrap();
        let bytes = archive.into_inner().unwrap().finish().unwrap();
        let server = wiremock::MockServer::start().await;
        let asset = format!("navigator-{version}-{platform}.tar.gz");
        Mock::given(path(format!("/{version}/{asset}.sha256")))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(format!("{}  {asset}", sha256(&bytes))),
            )
            .mount(&server)
            .await;
        Mock::given(path(format!("/{version}/{asset}")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn a_verified_download_is_published_as_an_executable() {
        let script = b"#!/bin/sh\nprintf 'navigator 26.10.24\\n'\n";
        let server = published("26.10.24", "macos", script).await;
        let temporary = tempfile::tempdir().unwrap();
        let destination = temporary.path().join("releases/navigator");
        download_from(
            &reqwest::Client::new(),
            &server.uri(),
            "26.10.24",
            "macos",
            &destination,
        )
        .await
        .unwrap();
        verify_version(&destination, "26.10.24").await.unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), script);
        // Another process that published first keeps its copy.
        std::fs::write(&destination, "published first").unwrap();
        let again = |to: PathBuf| {
            let base = server.uri();
            async move { download(&base, "26.10.24", "macos", &to).await }
        };
        again(destination.clone()).await.unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"published first");
        // A name the cache cannot hold is reported.
        let too_long = temporary.path().join("n".repeat(300));
        let error = again(too_long).await.unwrap_err();
        assert!(error.to_string().contains("publish the pinned gate"));
        assert!(verify_version(&temporary.path().join("absent"), "26.10.24")
            .await
            .is_err());
    }

    fn this_platform() -> &'static str {
        release_platform(std::env::consts::OS, std::env::consts::ARCH).unwrap()
    }

    #[test]
    fn a_release_is_published_for_two_platforms() {
        assert_eq!(release_platform("macos", "aarch64").unwrap(), "macos");
        assert_eq!(release_platform("linux", "x86_64").unwrap(), "linux");
        let error = release_platform("linux", "aarch64").unwrap_err();
        assert!(error.to_string().ends_with("for linux/aarch64"));
    }

    /// The gate a Project runs is its pinned release's, whose exit status is
    /// kept. A repository without a manifest runs this build's own gate.
    #[tokio::test]
    async fn a_project_gate_runs_its_pinned_release_from_the_repository_root() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_project_gate_runs_its_pinned_release_from_the_repository_root"
        )) {
            return;
        }
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        crate::projects::lifecycle::git_text(root, &["init", "--quiet"]).unwrap();
        std::fs::write(root.join("README.md"), "# Sample\n").unwrap();
        std::env::set_current_dir(root).unwrap();
        let cache = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_CACHE_HOME", cache.path());
        std::env::set_var("NAVIGATOR_RELEASE_TAG", "26.10.24");
        std::env::remove_var("CI");
        std::env::remove_var(DELEGATED_RELEASE);
        let gate = || {
            dispatch(GateMode::Content {
                ci: false,
                check: false,
                deep: false,
                offline: true,
                all: false,
            })
        };
        assert_eq!(gate().await, ExitCode::SUCCESS);

        std::fs::write("navigator.yaml", "version: 26.10.23\n").unwrap();
        let release = cache
            .path()
            .join("navigator/releases/26.10.23")
            .join(this_platform());
        std::fs::create_dir_all(&release).unwrap();
        let tool = |script: &str| {
            crate::media_transcribe::tests::fake_tool(&release, "navigator", script);
        };
        tool("[ \"$1\" = --version ] && echo navigator 26.10.23 && exit 0; exit 7");
        assert_eq!(gate().await, ExitCode::from(7));
        // A cached release that vanishes between its two runs is reported.
        tool("rm \"$0\"; echo navigator 26.10.23");
        let error = run(root, "26.10.24", &[]).await.unwrap_err();
        assert!(error.to_string().contains("run gate release 26.10.23"));
    }

    #[tokio::test]
    async fn a_different_pin_runs_the_cached_release_and_returns_its_exit_code() {
        let project = tempfile::tempdir().unwrap();
        let pinned = |version: &str| {
            let manifest = format!("version: {version}\n");
            std::fs::write(project.path().join("navigator.yaml"), manifest).unwrap();
        };
        pinned("latest");
        let error = run(project.path(), "26.10.24", &[]).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("version `latest` must be an exact Navigator release tag"));

        pinned("26.10.23");
        let cache = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_CACHE_HOME", cache.path());
        std::env::remove_var(DELEGATED_RELEASE);
        let platform = this_platform();
        let binary = cache
            .path()
            .join("navigator/releases/26.10.23")
            .join(platform)
            .join("navigator");
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        let install = |script: &str| {
            std::fs::write(&binary, script).unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        install("#!/bin/sh\nprintf 'navigator 26.10.22\\n'\n");
        let error = run(project.path(), "26.10.24", &[]).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("does not report navigator 26.10.23"));

        // The pinned release answers `--version`, then sees the gate flags
        // and the delegation marker.
        install(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'navigator 26.10.23\\n'; exit 0; fi\n\
             [ \"$*\" = 'project gate --ci' ] && [ \"$NAVIGATOR_PINNED_GATE_DELEGATED\" = 26.10.23 ] \
             && exit 7\nexit 1\n",
        );
        let outcome = run(project.path(), "26.10.24", &["--ci"]).await.unwrap();
        assert_eq!(outcome, Some(ExitCode::from(7)));

        // With nothing cached, the pinned release is downloaded and kept.
        std::fs::remove_file(&binary).unwrap();
        let script =
            "#!/bin/sh\n[ \"$1\" = --version ] && echo navigator 26.10.23 && exit 0\nexit 5\n";
        let server = published("26.10.23", platform, script.as_bytes()).await;
        let outcome = run_from(&server.uri(), project.path(), "26.10.24", &[])
            .await
            .unwrap();
        assert_eq!(outcome, Some(ExitCode::from(5)));
        assert!(binary.is_file());

        std::env::set_var(DELEGATED_RELEASE, "26.10.24");
        let error = run(project.path(), "26.10.24", &[]).await.unwrap_err();
        assert!(error.to_string().contains("refusing to delegate again"));
    }

    #[test]
    fn the_release_cache_sits_under_the_xdg_cache_or_the_home_cache() {
        let home = || Some(OsString::from("/home/lawyer"));
        let root = cache_root_from(Some("/var/cache/xdg".into()), home()).unwrap();
        assert_eq!(root, Path::new("/var/cache/xdg"));
        let root = cache_root_from(Some(OsString::new()), home()).unwrap();
        assert_eq!(root, Path::new("/home/lawyer/.cache"));
        let error = cache_root_from(None, Some(OsString::new())).unwrap_err();
        assert!(error.to_string().contains("set XDG_CACHE_HOME or HOME"));
    }
}
