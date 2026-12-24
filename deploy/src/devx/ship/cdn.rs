//! Cloud CDN in front of `navigator-web`, on production rows only.
//!
//! The web `BackendConfig` turns Cloud CDN on in `USE_ORIGIN_HEADERS` mode, so
//! the edge stores only what `web` itself marks `public`: the `/assets/*`
//! proxy of the public-assets bucket, `/public/*` files, and the public agent
//! card. Pages, documents, and every signed-in response are `private,
//! no-store`, and `web` never sends a cookie on a `public` response, so the
//! edge never stores either. A staging row renders no CDN.
//!
//! Brands share one backend, so the cache key keeps the host. Stored files
//! keep for up to an hour, so every roll that changes the image clears the
//! cache once the new pods serve ([`invalidate`]).

use std::process::Command;

use anyhow::{ensure, Context, Result};

use super::{exec, kubectl, ShipConfig, Substitution};

/// The whole-line placeholder in `ingress/web-backendconfig.yaml`.
const TOKEN: &str = "  # NAVIGATOR_WEB_CDN\n";

/// The `spec.cdn` block a production row renders in place of [`TOKEN`].
/// Negative caching is off so an asset uploaded after a 404 serves at once.
const PRODUCTION_CDN: &str = "  cdn:\n    enabled: true\n    cacheMode: USE_ORIGIN_HEADERS\n    \
     negativeCaching: false\n    cachePolicy:\n      includeHost: true\n      \
     includeProtocol: true\n      includeQueryString: true\n";

/// The GKE Ingress whose URL map carries the CDN-enabled backend.
const INGRESS: &str = "navigator-web-gke";

/// The `spec.cdn` block for a row: [`PRODUCTION_CDN`] unless the row is
/// staging, which renders none.
pub(super) fn substitution(staging: bool) -> Substitution {
    Substitution {
        token: TOKEN,
        env: store::config::NAVIGATOR_STAGING,
        value: if staging {
            String::new()
        } else {
            PRODUCTION_CDN.to_owned()
        },
    }
}

/// Clear every stored response after a roll, so no visitor gets the previous
/// release's stylesheet beside the new page. The invalidation runs
/// asynchronously at the edge; the release identity needs only
/// `compute.urlMaps.invalidateCache`.
pub(super) fn invalidate(cfg: &ShipConfig, dry_run: bool) -> Result<()> {
    if cfg.staging {
        return Ok(());
    }
    if dry_run {
        eprintln!(
            "DRY-RUN: would clear Cloud CDN for every path on ingress/{INGRESS}'s URL map in {}",
            cfg.project_id
        );
        return Ok(());
    }
    let out = kubectl(cfg)
        .args([
            "get",
            "ingress",
            INGRESS,
            "-o",
            r"jsonpath={.metadata.annotations.ingress\.kubernetes\.io/url-map}",
        ])
        .output()
        .with_context(|| format!("run kubectl get ingress {INGRESS}"))?;
    ensure!(
        out.status.success(),
        "kubectl get ingress {INGRESS} failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let url_map = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    ensure!(
        !url_map.is_empty(),
        "ingress/{INGRESS} names no URL map yet, so the Cloud CDN cache was not cleared; \
         re-run the ship once the load balancer is provisioned"
    );
    eprintln!("==> clearing Cloud CDN on {url_map}");
    exec(false, &mut invalidate_command(&cfg.project_id, &url_map))
}

fn invalidate_command(project_id: &str, url_map: &str) -> Command {
    let mut cmd = Command::new("gcloud");
    cmd.args([
        "compute",
        "url-maps",
        "invalidate-cdn-cache",
        url_map,
        "--path=/*",
        "--global",
        "--async",
        "--project",
        project_id,
    ]);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_production_row_renders_the_cdn() {
        let production = substitution(false).value;
        assert!(production.contains("cacheMode: USE_ORIGIN_HEADERS"));
        assert!(production.contains("includeHost: true"));
        assert!(substitution(true).value.is_empty());
    }

    #[test]
    fn the_rendered_backend_config_parses_with_the_cdn() {
        let template =
            include_str!("../../../../examples/deploy/k8s/gke/ingress/web-backendconfig.yaml");
        assert!(template.contains(TOKEN));
        let rendered = template.replace(TOKEN, &substitution(false).value);
        let config: serde_yaml::Value = serde_yaml::from_str(&rendered).unwrap();
        let cdn = &config["spec"]["cdn"];
        assert_eq!(cdn["enabled"], serde_yaml::Value::Bool(true));
        assert_eq!(cdn["cacheMode"].as_str(), Some("USE_ORIGIN_HEADERS"));
        assert_eq!(
            cdn["cachePolicy"]["includeHost"],
            serde_yaml::Value::Bool(true)
        );
        assert!(config["spec"]["customRequestHeaders"].is_mapping());
    }

    fn config(public_host: &str, staging: bool) -> ShipConfig {
        ShipConfig {
            name: "example-prod".into(),
            environment: store::DeploymentEnvironment::Production,
            capabilities: store::deployment::DeploymentCapabilities::default(),
            project_id: "example-project".into(),
            location: "example-region".into(),
            cluster: "navigator".into(),
            registry: "registry.example/navigator".into(),
            namespace: "navigator".into(),
            web_image_name: "neon-server".into(),
            public_host: public_host.into(),
            staging,
            asset_base_url: format!("https://{public_host}/assets"),
            google_service_account_id: "navigator-web".into(),
            primary_domain: "example.test".into(),
            secret_name: "navigator-web-secrets".into(),
            context: "kubectl-context-that-is-never-used".into(),
        }
    }

    #[test]
    fn a_staging_row_or_a_dry_run_clears_nothing_and_a_clear_targets_every_path_of_one_url_map() {
        invalidate(&config("www.neonlaw.com", true), false).unwrap();
        invalidate(&config("www.example.test", false), true).unwrap();
        let command = invalidate_command("example-project", "k8s2-um-web");
        assert_eq!(command.get_program(), "gcloud");
        assert_eq!(
            command
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            [
                "compute",
                "url-maps",
                "invalidate-cdn-cache",
                "k8s2-um-web",
                "--path=/*",
                "--global",
                "--async",
                "--project",
                "example-project",
            ]
        );
    }

    /// `kubectl` answers from a `url-map` file and fails without one;
    /// `gcloud` records its arguments.
    fn fake_cloud_tools(dir: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt as _;
        let d = dir.display();
        for (name, body) in [
            (
                "kubectl",
                format!(
                    "if [ ! -f '{d}/url-map' ]; then echo 'ingress not found' >&2; exit 1; fi\ncat '{d}/url-map'\n"
                ),
            ),
            ("gcloud", format!("echo \"$*\" >> '{d}/gcloud-log'\n")),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn a_production_roll_clears_the_url_map_the_ingress_names_and_stops_without_one() {
        let bin = tempfile::tempdir().unwrap();
        fake_cloud_tools(bin.path());
        let previous = crate::test_env::RestoreEnv::of(["PATH"]);
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", bin.path().display()));
        let cfg = config("www.example.test", false);

        let unreadable = invalidate(&cfg, false).unwrap_err().to_string();
        std::fs::write(bin.path().join("url-map"), "\n").unwrap();
        let unprovisioned = invalidate(&cfg, false).unwrap_err().to_string();
        std::fs::write(bin.path().join("url-map"), "k8s2-um-web\n").unwrap();
        let cleared = invalidate(&cfg, false);
        std::env::set_var("PATH", "/nonexistent");
        let absent = invalidate(&cfg, false).unwrap_err().to_string();
        drop(previous);

        assert_eq!(absent, format!("run kubectl get ingress {INGRESS}"));
        assert_eq!(
            unreadable,
            format!("kubectl get ingress {INGRESS} failed: ingress not found")
        );
        assert!(
            unprovisioned.contains("names no URL map yet"),
            "{unprovisioned}"
        );
        cleared.unwrap();
        assert_eq!(
            std::fs::read_to_string(bin.path().join("gcloud-log")).unwrap(),
            "compute url-maps invalidate-cdn-cache k8s2-um-web --path=/* --global --async --project example-project\n"
        );
    }
}
