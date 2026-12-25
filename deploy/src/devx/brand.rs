//! `hudson ops rebrand` builds and verifies a mounted brand bundle.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use views::brand_bundle::{validate_manifest, Assets, BrandBundle, BrandManifest, MANIFEST_FILE};

#[derive(Subcommand)]
pub enum BrandCmd {
    /// Build a self-contained, mountable bundle from `navigator.yaml`.
    Build {
        /// Source manifest and source-relative static files.
        #[arg(long, default_value = "navigator.yaml")]
        file: PathBuf,
        /// Empty directory receiving `navigator.yaml` and brand files.
        #[arg(long, default_value = ".devx/brand-bundle")]
        out: PathBuf,
    },
    /// Verify a mountable bundle without changing it.
    Verify {
        /// Bundle directory (containing `navigator.yaml`).
        #[arg(long, default_value = ".devx/brand-bundle")]
        dir: PathBuf,
    },
}

pub fn run(cmd: BrandCmd) -> Result<()> {
    match cmd {
        BrandCmd::Build { file, out } => build(&file, &out),
        BrandCmd::Verify { dir } => verify(&dir),
    }
}

/// [`primary_domain`] over an explicit lookup instead of the process
/// environment — `ops ship` resolves it from the selected deployment's
/// `config.toml` coordinates.
pub(super) fn primary_domain_with(get: &dyn Fn(&str) -> Option<String>) -> Result<String> {
    if let Some(bundle) = BrandBundle::from_env_with(get).map_err(anyhow::Error::new)? {
        return bundle
            .manifest
            .brand
            .primary_domain
            .filter(|domain| !domain.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "brand.primary_domain must be set in the {} brand bundle for deployment commands",
                    views::brand_bundle::CUSTOM_BRANDING_ENV
                )
            });
    }
    Ok(get("NAVIGATOR_PRIMARY_DOMAIN")
        .filter(|domain| !domain.trim().is_empty())
        .unwrap_or_else(|| views::brand::DEFAULT_BRANDING.primary_domain.to_owned()))
}

fn build(file: &Path, out: &Path) -> Result<()> {
    let raw = fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let manifest: BrandManifest =
        serde_yaml::from_str(&raw).with_context(|| format!("parsing {}", file.display()))?;
    let source_root = file.parent().unwrap_or(Path::new("."));
    validate_manifest(&manifest, source_root).map_err(anyhow::Error::new)?;
    if out.exists() {
        bail!(
            "output bundle {} already exists; choose a new empty path",
            out.display()
        );
    }
    fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    copy_assets(&manifest.assets, source_root, out)?;
    let rendered = serde_yaml::to_string(&manifest).context("serializing brand manifest")?;
    let written = out.join(MANIFEST_FILE);
    fs::write(&written, rendered).with_context(|| format!("writing {}", written.display()))?;
    BrandBundle::load(out).map_err(anyhow::Error::new)?;
    println!("built mountable brand bundle → {}", out.display());
    Ok(())
}

fn copy_assets(assets: &Assets, source_root: &Path, out: &Path) -> Result<()> {
    for (field, path) in assets.entries() {
        let source = source_root.join(path);
        let target = out.join(path);
        let parent = target.parent().unwrap_or(out);
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        fs::copy(&source, &target).with_context(|| {
            format!(
                "copying {field}: {} → {}",
                source.display(),
                target.display()
            )
        })?;
    }
    Ok(())
}

fn verify(dir: &Path) -> Result<()> {
    BrandBundle::load(dir).map_err(anyhow::Error::new)?;
    println!("✓ {} is a valid mounted brand bundle", dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn build_writes_a_valid_self_contained_bundle() {
        let source = tempdir().unwrap();
        fs::write(source.path().join("firm.svg"), "svg").unwrap();
        fs::create_dir(source.path().join("theme")).unwrap();
        fs::write(
            source.path().join("theme/accent.css"),
            "body { color: teal; }",
        )
        .unwrap();
        fs::write(
            source.path().join("navigator.yaml"),
            "version: 1\nassets:\n  firm_logo: firm.svg\n  static_files:\n    accent.css: theme/accent.css\n",
        )
        .unwrap();
        let output = tempdir().unwrap().path().join("bundle");
        run(BrandCmd::Build {
            file: source.path().join("navigator.yaml"),
            out: output.clone(),
        })
        .unwrap();
        assert!(output.join("firm.svg").is_file());
        assert_eq!(
            fs::read_to_string(output.join("theme/accent.css")).unwrap(),
            "body { color: teal; }"
        );
        run(BrandCmd::Verify {
            dir: output.clone(),
        })
        .unwrap();

        let err = build(&source.path().join("navigator.yaml"), &output).unwrap_err();
        assert!(err.to_string().contains("already exists"));
    }

    #[test]
    fn primary_domain_defaults_to_neon_law() {
        // No custom branding, no override → the built-in Neon Law identity.
        assert_eq!(
            primary_domain_with(&|_| None).unwrap(),
            views::brand::DEFAULT_BRANDING.primary_domain
        );
        assert_eq!(primary_domain_with(&|_| None).unwrap(), "neonlaw.com");
    }

    #[test]
    fn primary_domain_override_applies_in_default_identity() {
        // NAVIGATOR_PRIMARY_DOMAIN overrides just the domain string without a
        // custom bundle; blank is ignored (falls back to the default).
        let resolved = primary_domain_with(&|key| {
            (key == "NAVIGATOR_PRIMARY_DOMAIN").then(|| "staging.example".to_string())
        })
        .unwrap();
        assert_eq!(resolved, "staging.example");
        let blank = primary_domain_with(&|key| {
            (key == "NAVIGATOR_PRIMARY_DOMAIN").then(|| "  ".to_string())
        })
        .unwrap();
        assert_eq!(blank, "neonlaw.com");
    }

    #[test]
    fn custom_branding_bundle_domain_wins() {
        let bundle = tempdir().unwrap();
        fs::write(
            bundle.path().join(MANIFEST_FILE),
            "version: 1\nbrand:\n  primary_domain: acme.example\n",
        )
        .unwrap();
        let path = bundle.path().to_string_lossy().into_owned();
        let resolved = primary_domain_with(&|key| {
            (key == views::brand_bundle::CUSTOM_BRANDING_ENV).then(|| path.clone())
        })
        .unwrap();
        assert_eq!(resolved, "acme.example");
    }

    #[test]
    fn custom_branding_without_a_domain_is_an_error() {
        let bundle = tempdir().unwrap();
        fs::write(bundle.path().join(MANIFEST_FILE), "version: 1\n").unwrap();
        let path = bundle.path().to_string_lossy().into_owned();
        let err = primary_domain_with(&|key| {
            (key == views::brand_bundle::CUSTOM_BRANDING_ENV).then(|| path.clone())
        })
        .unwrap_err();
        assert!(err.to_string().contains("brand.primary_domain"));
    }

    /// A manifest that cannot be read or parsed, or a destination that cannot be made, leaves no bundle behind.
    #[test]
    fn a_bundle_is_not_built_from_an_unreadable_manifest_or_into_a_blocked_path() {
        let source = tempdir().unwrap();
        let file = source.path().join("navigator.yaml");
        let out = source.path().join("bundle");
        let build = |out: &Path| {
            run(BrandCmd::Build {
                file: file.clone(),
                out: out.to_path_buf(),
            })
            .unwrap_err()
            .to_string()
        };
        assert!(build(&out).starts_with("reading "));
        fs::write(&file, "version: [").unwrap();
        assert!(build(&out).starts_with("parsing "));
        fs::write(source.path().join("firm.svg"), "svg").unwrap();
        fs::write(&file, "version: 1\nassets:\n  firm_logo: firm.svg\n").unwrap();
        assert!(build(&file.join("bundle")).starts_with("creating "));
        assert!(!out.exists());

        // An asset kept under the manifest's own name takes the path it is written to.
        let nested = format!("{MANIFEST_FILE}/firm.svg");
        fs::create_dir_all(source.path().join("assets").join(MANIFEST_FILE)).unwrap();
        fs::write(source.path().join("assets").join(&nested), "svg").unwrap();
        let file = source.path().join("assets/brand.yaml");
        fs::write(
            &file,
            format!("version: 1\nassets:\n  firm_logo: {nested}\n"),
        )
        .unwrap();
        let error = run(BrandCmd::Build { file, out }).unwrap_err();
        assert!(error.to_string().starts_with("writing "), "{error}");
    }

    #[test]
    fn the_primary_domain_is_the_deployments_own_or_the_default() {
        let named = primary_domain_with(&|key| {
            (key == "NAVIGATOR_PRIMARY_DOMAIN").then(|| "example.test".to_string())
        });
        assert_eq!(named.unwrap(), "example.test");
        let default = views::brand::DEFAULT_BRANDING.primary_domain;
        for unset in [None, Some("  ".to_string())] {
            let domain = primary_domain_with(&|key| {
                unset.clone().filter(|_| key == "NAVIGATOR_PRIMARY_DOMAIN")
            });
            assert_eq!(domain.unwrap(), default);
        }
    }

    /// The domain a deployment ships is the one it configures; a blank one falls
    /// back to the site this binary carries.
    #[test]
    fn the_primary_domain_is_configured_or_the_built_in_one() {
        let built_in = views::brand::DEFAULT_BRANDING.primary_domain;
        for (configured, expected) in [
            (Some("example.test"), "example.test"),
            (Some("  "), built_in),
            (None, built_in),
        ] {
            let get = |key: &str| {
                (key == "NAVIGATOR_PRIMARY_DOMAIN").then(|| configured.map(str::to_owned))?
            };
            assert_eq!(primary_domain_with(&get).unwrap(), expected);
        }
    }

    /// An asset that cannot be copied fails the build and names its field.
    #[test]
    fn an_asset_that_cannot_be_copied_names_its_field() {
        let source = tempdir().unwrap();
        let manifest: BrandManifest =
            serde_yaml::from_str("version: 1\nassets:\n  firm_logo: art/firm.svg\n").unwrap();
        let out = tempdir().unwrap();
        let absent = copy_assets(&manifest.assets, source.path(), out.path()).unwrap_err();
        assert!(absent.to_string().starts_with("copying "));
        assert!(absent.to_string().contains("firm_logo"));
        let blocked = out.path().join("file");
        fs::write(&blocked, "").unwrap();
        let blocked = copy_assets(&manifest.assets, source.path(), &blocked).unwrap_err();
        assert!(blocked.to_string().starts_with("creating "));
    }
}
