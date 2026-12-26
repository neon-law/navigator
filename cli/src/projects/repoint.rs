//! Repoint a checkout's `project.host` from a Brand host to its canonical host.
//!
//! A Brand's `www` host serves only client pages; its deployment's canonical
//! host serves the workspace, API, and CLI sign-in. [`crate::serving_host`]
//! already sends a Brand-host checkout's calls there. `navigator sync --host
//! <canonical>` also rewrites the manifest so the checkout names the host it
//! works on: `project.host` becomes the canonical host and, when the manifest
//! declares no Brand, the live Firm and Brand pair is recorded so the
//! letterhead and the live gate keep the Project's Brand. Every other line is
//! kept as written. The edit is a working-copy change the checkout's review
//! lane lands, like any other.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;

use super::{manifest, set, surfaces, workspace_skills};
use crate::credentials;

/// One manifest the sync would rewrite.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Repoint {
    pub code: String,
    pub from: String,
    pub to: String,
    /// The live Firm and Brand, recorded when the manifest declares no Brand.
    pub ownership: Option<(uuid::Uuid, String)>,
    #[serde(skip)]
    dir: PathBuf,
}

/// Every host the workspace's checkouts name: each `project.host`, and each
/// declared Brand's production and staging host.
pub(crate) fn checkout_hosts(root: &Path) -> Vec<String> {
    let mut hosts = std::collections::BTreeSet::new();
    for dir in workspace_skills::project_directories(root).unwrap_or_default() {
        let Some(manifest) = manifest::read(&dir) else {
            continue;
        };
        hosts.extend(manifest.host);
        if let Some(brand) = manifest
            .brand
            .as_deref()
            .and_then(views::brand::BrandKey::parse)
        {
            hosts.extend(
                [views::brand::STAGING_HOST, ""]
                    .map(|host| brand.environment_host(host).to_owned()),
            );
        }
    }
    hosts.into_iter().collect()
}

/// The checkouts under `root` whose `project.host` is a Brand host the
/// deployment at `base` serves.
pub(crate) async fn plan(root: &Path, base: &str, token: &str) -> Result<Vec<Repoint>> {
    let mut repoints = Vec::new();
    let mut live = None;
    for dir in workspace_skills::project_directories(root).unwrap_or_default() {
        let Some(manifest) = manifest::read(&dir) else {
            continue;
        };
        let (Some(host), Some(code)) = (manifest.host.as_deref(), manifest.project.clone()) else {
            continue;
        };
        if credentials::origin(host) == base || credentials::base_url(host) != base {
            continue;
        }
        let ownership = if manifest.brand.is_some() {
            None
        } else {
            let listed = match live.take() {
                Some(listed) => listed,
                None => surfaces::list_visible_projects(base, token).await?,
            };
            let row = live
                .insert(listed)
                .iter()
                .find(|row| row.code == code)
                .with_context(|| format!("{code}: no live Project to read its Firm and Brand"))?;
            Some((
                row.firm_id
                    .with_context(|| format!("{code}: live Project has no Firm"))?,
                row.brand
                    .clone()
                    .with_context(|| format!("{code}: live Project has no Brand"))?,
            ))
        };
        repoints.push(Repoint {
            code,
            from: host.to_owned(),
            to: authority(base)?,
            ownership,
            dir,
        });
    }
    Ok(repoints)
}

/// Rewrite one manifest as planned, keeping every other line as written.
pub(crate) fn apply(repoint: &Repoint) -> Result<()> {
    let path = repoint.dir.join(manifest::FILE);
    let before = std::fs::read_to_string(&path).context("read navigator.yaml")?;
    let mut after = set::replace_project_key(&before, "host", &repoint.to)?;
    if let Some((firm, brand)) = &repoint.ownership {
        after = set::replace_project_key(&after, "firm", &firm.to_string())?;
        after = set::replace_project_key(&after, "brand", brand)?;
    }
    let errors = |contents: &str| {
        manifest::lint_contents(&path, contents)
            .into_iter()
            .filter(|finding| !finding.warning)
            .map(|finding| (finding.code, finding.message))
            .collect::<Vec<_>>()
    };
    let existing = errors(&before);
    if let Some((code, message)) = errors(&after)
        .into_iter()
        .find(|(code, _)| !existing.iter().any(|(was, _)| was == code))
    {
        anyhow::bail!("{}: {message} ({code})", repoint.code);
    }
    std::fs::write(&path, after).context("write navigator.yaml")
}

/// Plan, then report each repoint; write them unless `dry_run`.
pub(crate) async fn run(root: &Path, host: &str, dry_run: bool) -> Result<Vec<Repoint>> {
    let (base, token) = crate::remote::resolve(Some(host))?;
    let repoints = plan(root, &base, &token).await?;
    for repoint in &repoints {
        let verb = if dry_run {
            "Would repoint"
        } else {
            "Repointed"
        };
        eprintln!(
            "{verb} {}: project.host {} -> {}{}",
            repoint.code,
            repoint.from,
            repoint.to,
            repoint
                .ownership
                .as_ref()
                .map_or_else(String::new, |(_, brand)| format!(
                    ", brand {brand} recorded"
                )),
        );
        if !dry_run {
            apply(repoint)?;
        }
    }
    if !dry_run && !repoints.is_empty() {
        eprintln!("Land each repointed navigator.yaml through its checkout's review.");
    }
    Ok(repoints)
}

fn authority(base: &str) -> Result<String> {
    let url = url::Url::parse(base).context("parse the canonical host")?;
    let host = url.host_str().context("the canonical host has no name")?;
    Ok(url
        .port()
        .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MANIFEST: &str = "\
version: 26.12.21
project:
  name: sample-matter
  host: www.brand.example.test
  shared_slack_channel: synthetic-channel
";

    fn checkout(root: &Path, contents: &str) -> PathBuf {
        let dir = root.join("sample-matter");
        std::fs::create_dir_all(dir.join(".jj")).unwrap();
        std::fs::write(dir.join(manifest::FILE), contents).unwrap();
        dir
    }

    /// A Brand-host checkout is listed by a dry run, which writes nothing;
    /// the real run changes only `project.host` and records the live Firm and
    /// Brand the manifest lacked. A checkout already on the canonical host,
    /// or on a host another deployment serves, is left alone.
    #[tokio::test]
    async fn a_brand_host_manifest_is_repointed_to_the_canonical_host() {
        use crate::projects::test_login::{answer, site};
        let firm_id = uuid::Uuid::new_v4();
        let (firm, _login) = site(json!([{
            "id": uuid::Uuid::new_v4(), "code": "sample-matter", "status": "open",
            "firm_id": firm_id, "brand": "vesta",
        }, {
            "id": uuid::Uuid::new_v4(), "code": "second-matter", "status": "open",
            "firm_id": firm_id, "brand": "vesta",
        }]))
        .await;
        let canonical = firm.uri().trim_start_matches("http://").to_owned();
        let version = json!({"canonical_host": canonical, "staging": false});
        answer(&firm, "GET", "/version", 200, version.clone()).await;
        let brand = wiremock::MockServer::start().await;
        answer(&brand, "GET", "/version", 200, version).await;
        let brand_host = brand.uri().trim_start_matches("http://").to_owned();
        let manifest = MANIFEST.replace("www.brand.example.test", &brand.uri());

        let root = tempfile::tempdir().unwrap();
        let dir = checkout(root.path(), &manifest);
        crate::serving_host::learn(checkout_hosts(root.path())).await;

        // One live read answers for every checkout that needs it.
        let second = root.path().join("second-matter");
        std::fs::create_dir_all(second.join(".jj")).unwrap();
        let renamed = manifest.replace("sample-matter", "second-matter");
        std::fs::write(second.join(manifest::FILE), renamed).unwrap();
        assert_eq!(run(root.path(), &firm.uri(), true).await.unwrap().len(), 2);
        let requests = firm.received_requests().await.unwrap();
        let reads = |sent: &&wiremock::Request| sent.url.path() == "/app/api/projects";
        assert_eq!(requests.iter().filter(reads).count(), 1);
        std::fs::remove_dir_all(second).unwrap();

        let planned = run(root.path(), &firm.uri(), true).await.unwrap();
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].to, canonical);
        assert_eq!(planned[0].ownership, Some((firm_id, "vesta".to_owned())));
        assert_eq!(
            std::fs::read_to_string(dir.join(manifest::FILE)).unwrap(),
            manifest
        );

        run(root.path(), &firm.uri(), false).await.unwrap();
        let written = std::fs::read_to_string(dir.join(manifest::FILE)).unwrap();
        let parsed = manifest::parse(&written).unwrap();
        assert_eq!(parsed.host.as_deref(), Some(canonical.as_str()));
        assert_eq!(parsed.brand.as_deref(), Some("vesta"));
        assert_eq!(parsed.firm, Some(firm_id.to_string()));
        assert!(written.starts_with("version: 26.12.21\nproject:\n"));
        assert!(written.contains("  name: sample-matter\n"));
        assert!(written.contains("  shared_slack_channel: synthetic-channel\n"));
        assert!(!written.contains(&brand_host));
        assert!(run(root.path(), &firm.uri(), true)
            .await
            .unwrap()
            .is_empty());
    }

    /// A checkout that declares its Brand moves only its host, with no live
    /// Project read; an unreadable manifest and one without a host are left.
    #[tokio::test]
    async fn a_checkout_that_declares_its_brand_keeps_it_without_a_live_read() {
        use crate::projects::test_login::{answer, site};
        let (firm, _login) = site(json!([])).await;
        let canonical = firm.uri().trim_start_matches("http://").to_owned();
        let version = json!({"canonical_host": canonical, "staging": false});
        answer(&firm, "GET", "/version", 200, version.clone()).await;
        let brand = wiremock::MockServer::start().await;
        answer(&brand, "GET", "/version", 200, version).await;
        let declared =
            MANIFEST.replace("www.brand.example.test", &brand.uri()) + "  brand: vesta\n";

        let root = tempfile::tempdir().unwrap();
        let dir = checkout(root.path(), &declared);
        for (name, contents) in [("unreadable", ": ["), ("hostless", "project: hostless\n")] {
            std::fs::create_dir(root.path().join(name)).unwrap();
            std::fs::write(root.path().join(name).join(manifest::FILE), contents).unwrap();
        }
        let hosts = checkout_hosts(root.path());
        let vesta = views::brand::BrandKey::parse("vesta").unwrap();
        for host in [brand.uri().as_str(), vesta.canonical_host()] {
            assert!(hosts.iter().any(|named| named == host), "{hosts:?}");
        }
        crate::serving_host::learn(hosts).await;

        let repointed = run(root.path(), &firm.uri(), false).await.unwrap();
        assert_eq!(repointed.len(), 1);
        assert_eq!(repointed[0].ownership, None);
        let written = std::fs::read_to_string(dir.join(manifest::FILE)).unwrap();
        assert_eq!(
            written.trim_end(),
            declared.replace(&brand.uri(), &canonical).trim_end()
        );
        let listed = firm.received_requests().await.unwrap();
        assert!(listed
            .iter()
            .all(|request| request.url.path() != "/app/api/projects"));
    }

    /// A repoint that would leave the manifest with a new error writes nothing.
    #[test]
    fn a_repoint_that_breaks_the_manifest_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let dir = checkout(root.path(), MANIFEST);
        let repoint = Repoint {
            code: "sample-matter".into(),
            from: "www.brand.example.test".into(),
            to: "not a hostname".into(),
            ownership: None,
            dir: dir.clone(),
        };
        let error = apply(&repoint).unwrap_err().to_string();
        assert!(error.starts_with("sample-matter: "), "{error}");
        assert!(error.contains("is not a hostname"), "{error}");
        assert_eq!(
            std::fs::read_to_string(dir.join(manifest::FILE)).unwrap(),
            MANIFEST
        );
    }

    /// A checkout whose host no deployment maps to this one stays as it is.
    #[tokio::test]
    async fn a_host_served_elsewhere_is_not_repointed() {
        use crate::projects::test_login::site;
        let (firm, _login) = site(json!([])).await;
        let root = tempfile::tempdir().unwrap();
        checkout(root.path(), MANIFEST);
        assert!(run(root.path(), &firm.uri(), true)
            .await
            .unwrap()
            .is_empty());
    }

    /// A manifest without a Brand is not repointed on a guess: the live row must
    /// exist and name both its Firm and its Brand.
    #[tokio::test]
    async fn a_repoint_needs_the_live_projects_firm_and_brand() {
        use crate::projects::test_login::{answer, site};
        let firm = uuid::Uuid::from_u128(1);
        for (row, missing) in [
            (json!({"code": "other-matter"}), "no live Project"),
            (json!({"code": "sample-matter"}), "has no Firm"),
            (
                json!({"code": "sample-matter", "firm_id": firm}),
                "has no Brand",
            ),
        ] {
            let mut row = row;
            row["id"] = json!(uuid::Uuid::from_u128(2));
            row["status"] = json!("open");
            let (server, _login) = site(json!([row])).await;
            let canonical = server.uri().trim_start_matches("http://").to_owned();
            let version = json!({"canonical_host": canonical, "staging": false});
            answer(&server, "GET", "/version", 200, version.clone()).await;
            let brand = wiremock::MockServer::start().await;
            answer(&brand, "GET", "/version", 200, version).await;
            let manifest = MANIFEST.replace("www.brand.example.test", &brand.uri());
            let root = tempfile::tempdir().unwrap();
            let dir = checkout(root.path(), &manifest);
            crate::serving_host::learn(checkout_hosts(root.path())).await;
            let error = run(root.path(), &server.uri(), false).await.unwrap_err();
            assert!(error.to_string().contains(missing));
            let synced =
                crate::projects::watch::run_sync(Some(&server.uri()), root.path(), true, false)
                    .await;
            assert_ne!(synced, std::process::ExitCode::SUCCESS);
            let kept = std::fs::read_to_string(dir.join(manifest::FILE)).unwrap();
            assert_eq!(kept, manifest);
        }
        assert_eq!(authority("https://example.test").unwrap(), "example.test");
    }
}
