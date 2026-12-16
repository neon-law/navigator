//! Guard static assets and first-party scripts against undeclared CDN loads.
//!
//! Every CSS/JS/font/image the lawyer's or applicant's browser loads must
//! come from our own same-origin `/public` mount (axum `ServeDir`), never an
//! unpinned third party. The runtime backstop is the CSP (`script-src 'self'`
//! in `portal::csp_value`; the Dioxus render route carries its own per-response
//! policy, which nonces the hydration scripts and admits the deployment asset
//! origin for passive images and licensed webfonts). The graph is the only
//! viewer that admits CDN scripts, by exact integrity hash on its routes.
//! A blocked request can still break a page, so we check static assets here.
//!
//! Companion to `vendor_assets.rs`: that one proves the vendored blobs match
//! their pinned hashes, including the graph's same-origin fallbacks. Provenance comments and the
//! `VENDOR.toml` `upstream_url` records (where a blob was *downloaded* from,
//! once, by a human) are not runtime loads and are out of scope.

use std::path::{Path, PathBuf};

fn public_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("public")
}

/// Recursively collect every file under `dir` whose extension is in `exts`.
fn collect(dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect(&path, exts, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| exts.contains(&e))
        {
            out.push(path);
        }
    }
}

/// Tags whose `src`/`href` cause the browser to fetch a subresource. A bare
/// `<a href>` is a hyperlink, not a load, so it is intentionally absent —
/// linking out to (say) the MCP spec is fine; loading a stylesheet from a CDN
/// is not.
const SUBRESOURCE_TAGS: &[&str] = &["script", "link", "img", "source", "iframe", "embed"];

/// Hostnames that mean "this is a CDN load." Used for the first-party JS scan,
/// where a raw `http` substring (e.g. an SVG `xmlns`) would false-positive.
const CDN_HOSTS: &[&str] = &[
    "cdn.jsdelivr.net",
    "unpkg.com",
    "cdnjs.cloudflare.com",
    "fonts.googleapis.com",
    "fonts.gstatic.com",
    "stackpath.bootstrapcdn.com",
    "maxcdn.bootstrapcdn.com",
    "code.jquery.com",
    "ajax.googleapis.com",
];

#[test]
fn served_html_loads_no_subresource_from_an_external_origin() {
    let public = public_dir();
    let mut files = Vec::new();
    collect(&public, &["html"], &mut files);
    assert!(
        !files.is_empty(),
        "expected at least the Swagger UI index.html under {}",
        public.display()
    );

    for path in &files {
        let html = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        // Walk every `<tag …>` opening. For a subresource tag, a `src=` or
        // `href=` whose value starts with `http://` or `https://` is an
        // off-origin load — the exact thing we forbid.
        for chunk in html.split('<').skip(1) {
            let tag = chunk
                .split([' ', '\t', '\n', '>', '/'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !SUBRESOURCE_TAGS.contains(&tag.as_str()) {
                continue;
            }
            let attrs = chunk.split('>').next().unwrap_or("");
            for needle in ["src", "href"] {
                if let Some(val) = attr_value(attrs, needle) {
                    assert!(
                        !(val.starts_with("http://") || val.starts_with("https://")),
                        "{}: <{tag}> loads a subresource from an external origin: {val}\n\
                         Vendor it under web/public/ and serve it from /public instead.",
                        path.display(),
                    );
                }
            }
        }
    }
}

#[test]
fn served_css_imports_nothing_from_an_external_origin() {
    let public = public_dir();
    let mut files = Vec::new();
    collect(&public, &["css"], &mut files);

    for path in &files {
        let css = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        // `url(http…)` (a font/image fetch) and `@import "http…"` are the two
        // ways CSS reaches off origin. Same-origin `url(./fonts/…)` /
        // `url(data:…)` are fine.
        for marker in ["url(http", "url( http", "url(\"http", "url('http"] {
            assert!(
                !css.contains(marker),
                "{}: CSS fetches `{marker}…` from an external origin — \
                 vendor the resource under web/public/ instead.",
                path.display(),
            );
        }
        for import in [
            "@import \"http",
            "@import 'http",
            "@import url(http",
            "@import http",
        ] {
            assert!(
                !css.contains(import),
                "{}: CSS `@import`s `{import}…` from an external origin — \
                 vendor it under web/public/ instead.",
                path.display(),
            );
        }
    }
}

/// Every handwritten script the site still serves, as a path under
/// `server/` (`public/` is the `/public` mount; `sites/` holds the static
/// brand sites). Vendored bundles are pinned by `public/VENDOR.toml` instead
/// and are not listed. Essential journeys work with scripts disabled, so a
/// script here is an enhancement awaiting migration to links, forms, server
/// output, or optional Dioxus WebAssembly. Delete its entry with the file; add
/// none.
const HANDWRITTEN_SCRIPTS: &[&str] = &[
    "public/js/astrocartography-island.js",
    "public/js/avatar-upload.js",
    "public/js/billing-redesign.js",
    "public/js/brand-social-accounts.js",
    "public/js/catalog-display.js",
    "public/js/citation-highlight.js",
    "public/js/clax-feedback.js",
    "public/js/collage-lightbox.js",
    "public/js/color-picker.js",
    "public/js/copy-code.js",
    "public/js/court-date-review.js",
    "public/js/document-review.js",
    "public/js/graph-view.js",
    "public/js/guieb-shook-website.js",
    "public/js/harvard-outline-narrate.js",
    "public/js/keyboard-shortcuts.js",
    "public/js/lead-capture-modal.js",
    "public/js/mermaid-frame.js",
    "public/js/mermaid-viewer.js",
    "public/js/navigator-redesign.js",
    "public/js/notation-anchor.js",
    "public/js/pdf-viewer.js",
    "public/js/plausible.js",
    "public/js/project-calendar.js",
    "public/js/project-code-live-validate.js",
    "public/js/project-tooltips.js",
    "public/js/signup-prompt.js",
    "public/js/timer-widget.js",
    "public/js/upload-progress.js",
    "public/js/workshop-progress.js",
    "public/js/workspace-home.js",
    "public/swagger-ui/init.js",
    "sites/guieb-shook/assets/js/plausible.js",
];

const SCRIPT_EXTENSIONS: &[&str] = &["js", "mjs", "cjs"];

#[derive(serde::Deserialize)]
struct VendorManifest {
    asset: Vec<VendorAsset>,
}

#[derive(serde::Deserialize)]
struct VendorAsset {
    served_path: String,
}

/// Scripts served from `server/public` and `server/sites` that
/// `VENDOR.toml` does not pin, as sorted paths relative to `server/`.
fn served_handwritten_scripts() -> Vec<String> {
    let server = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let manifest = std::fs::read_to_string(public_dir().join("VENDOR.toml")).expect("VENDOR.toml");
    let manifest: VendorManifest = toml::from_str(&manifest).expect("parse VENDOR.toml");
    let vendored: Vec<String> = manifest
        .asset
        .into_iter()
        .map(|asset| format!("public/{}", asset.served_path))
        .collect();
    let mut files = Vec::new();
    collect(&public_dir(), SCRIPT_EXTENSIONS, &mut files);
    collect(&server.join("sites"), SCRIPT_EXTENSIONS, &mut files);
    let mut scripts: Vec<String> = files
        .iter()
        .map(|path| {
            path.strip_prefix(&server)
                .expect("under server/")
                .to_string_lossy()
                .replace('\\', "/")
        })
        .filter(|path| !vendored.contains(path))
        .collect();
    scripts.sort();
    scripts
}

#[test]
fn no_handwritten_script_is_served_outside_the_migration_inventory() {
    let served = served_handwritten_scripts();
    let unlisted: Vec<&String> = served
        .iter()
        .filter(|path| !HANDWRITTEN_SCRIPTS.contains(&path.as_str()))
        .collect();
    assert!(
        unlisted.is_empty(),
        "new handwritten site scripts {unlisted:?}: build the behavior with links, \
         forms, or server output, and use optional Dioxus WebAssembly for any \
         enhancement, or pin a third-party bundle in public/VENDOR.toml",
    );
    let retired: Vec<&&str> = HANDWRITTEN_SCRIPTS
        .iter()
        .filter(|path| !served.iter().any(|served| served == *path))
        .collect();
    assert!(
        retired.is_empty(),
        "inventory entries {retired:?} name scripts that are gone; delete the entries",
    );
}

#[test]
fn handwritten_scripts_name_no_cdn_host() {
    let server = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for rel in HANDWRITTEN_SCRIPTS {
        let path = server.join(rel);
        let js = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        for host in CDN_HOSTS {
            assert!(
                !js.contains(host),
                "{rel}: handwritten script references CDN host `{host}` — \
                 load the asset from the same-origin /public mount instead.",
            );
        }
    }
}

/// Pull the value of `name="…"` (single or double quoted) out of a tag's
/// attribute span. Minimal — enough for the well-formed HTML we author.
fn attr_value<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = attrs;
    loop {
        let idx = rest.find(name)?;
        let after = &rest[idx + name.len()..];
        let trimmed = after.trim_start();
        // Guard against matching `href` inside another attribute name: the
        // char before `name` must be a boundary, and the char after must be
        // `=` (optionally spaced).
        let boundary = idx == 0
            || rest[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c == ' ' || c == '\t' || c == '\n');
        if boundary {
            if let Some(eq) = trimmed.strip_prefix('=') {
                let v = eq.trim_start();
                let quote = v.chars().next()?;
                if quote == '"' || quote == '\'' {
                    return v[1..].split(quote).next();
                }
            }
        }
        rest = after;
    }
}
