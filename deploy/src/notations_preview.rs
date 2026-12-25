//! `hudson notation preview <FILE>` (LAW-29) — push one template as a
//! **draft** to the Project repository it sits in, and open that Project's
//! real portal at it.
//!
//! The published show page is drawn by the Project's own front end, and a
//! from-scratch local imitation of that page has to be kept in step with it by hand —
//! easy to let drift, and once it drifts the one thing a preview exists to
//! prove (that the questionnaire steps the way an author wrote it) is
//! exactly what it can no longer show. So the default here is not a second
//! renderer: it is the production one. [`run`] reads the Project and the
//! deployment host out of `navigator.yaml`, the way `navigator project
//! gate` does — there is no `--project` flag, because a template is always
//! previewed as the Project whose repository it sits in — pushes the
//! template to that deployment as a **draft**, and opens the browser at it.
//!
//! A pushed draft is backed by a **real notation run** (LAW-203): the push
//! persists and validates the template source, enforces the same
//! engagement-first rule `notation create` enforces, and opens the
//! questionnaire's state machine on the matter — the draft page leads with
//! the hand-off to it. `--offline` is a **lint**, not a preview: it runs
//! the blocking rule set `navigator project gate` runs, prints each
//! violation as `path:line CODE: message`, and exits non-zero on any. Only
//! a clean template goes on to a from-scratch local render of the same
//! [`portal::dioxus_app::notation_preview_router`] the firm's public site
//! mounts, with no store connection, no run, and browser-only
//! persistence; that render is not a substitute for the real run.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use axum::extract::Path as PathParam;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;
use include_dir::{include_dir, Dir};

pub(crate) use cli::host::open_browser;

/// The show page's stylesheets, compiled in so the preview is styled in a
/// Project repository that has no `server/public` of its own.
pub(crate) static PUBLIC_CSS: Dir<'static> =
    include_dir!("$CARGO_MANIFEST_DIR/../server/public/css");

/// The show page's scripts — the paragraph-stepping stage's key handling
/// among them.
static PUBLIC_JS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../server/public/js");

/// The environment variable `dioxus-server` reads to find the built client
/// bundle. Set from [`client_bundle_dir`] before the router is built:
/// `ServeConfig::new` resolves the index template once, at construction.
const PUBLIC_PATH_ENV: &str = "DIOXUS_PUBLIC_PATH";

/// `hudson notation preview <file>` (LAW-29).
///
/// Resolves `file` to a template, then either pushes it as a draft to the
/// Project repository it sits in and opens the real portal at it, or — with
/// `offline` — renders it locally as a lint. `host_override` is honored only
/// in the pushed-draft path, and only as an override of `navigator.yaml`'s
/// own `project.host`, never a replacement for it.
pub async fn run(file: &Path, offline: bool, port: u16, host_override: Option<&str>) -> Result<()> {
    let here = std::env::current_dir().context("reading the current directory")?;
    let found = resolve_template(&here, file)?;
    let slug = slug_for(&found.path);

    if offline {
        return run_offline_lint(&found, &slug, port).await;
    }

    ensure_remote_preview_source(&found)?;
    let (project_code, manifest_host) = read_project_manifest(&here)?;
    let host = host_override.unwrap_or(&manifest_host);

    let doc = portal::notation_preview_doc::from_markdown(
        &slug,
        &found.path.display().to_string(),
        &found.src,
    );

    eprintln!("==> {}", doc.title);
    eprintln!(
        "    pushing a draft to `{project_code}` from {}{}",
        found.path.display(),
        if found.bundled {
            " (bundled in this binary)"
        } else {
            ""
        }
    );

    let (draft_id, run_id, url) = crate::remote::create_notation_draft(
        Some(host),
        &project_code,
        &slug,
        &code_for(&found.path),
        &found.src,
    )
    .await
    .context("pushing the draft")?;

    if let Some(run_id) = run_id {
        eprintln!("    draft {draft_id} — run {run_id} is open on the matter");
        eprintln!("==> {url} (the draft page; the real questionnaire is one click from it)");
    } else {
        // Older deployments store an addressable draft without a run.
        eprintln!("    draft {draft_id} — this deployment stores drafts without a run");
        eprintln!("==> {url}");
    }
    if open_browser(&url) {
        eprintln!("    opened in your browser.");
    } else {
        eprintln!("    open that URL in a browser to see the draft.");
    }
    Ok(())
}

fn ensure_remote_preview_source(found: &Resolved) -> Result<()> {
    if found.bundled {
        return Ok(());
    }
    let path = std::path::absolute(&found.path)?;
    let resolved = path
        .canonicalize()
        .with_context(|| format!("resolving the template at {}", path.display()))?;
    anyhow::ensure!(
        ![path, resolved]
            .iter()
            .flat_map(|path| path.ancestors())
            .any(|ancestor| {
                ancestor
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("draft-only"))
                    && ancestor.parent().is_some_and(|parent| {
                        parent.join(crate::projects::manifest::FILE).is_file()
                    })
            }),
        "A Project's draft-only/ source stays local. Pass --offline to lint it."
    );
    Ok(())
}

/// Read the Project and the deployment host out of `navigator.yaml` two
/// directories up, the way `navigator project gate` does. Refuses outside a
/// Project repository rather than falling back to a local render — asking
/// the author to name the Project or the host invites naming the wrong one,
/// when the repository they are standing in already answers both.
fn read_project_manifest(root: &Path) -> Result<(String, String)> {
    let (project, host) = crate::document_sync::read_manifest(root).map_err(|error| {
        anyhow!(
            "`hudson notation preview` pushes a draft to the Project repository it runs \
             in, and this does not look like one: {error:#}. Run it from a Project repository \
             root, or pass `--offline` to lint the template locally instead."
        )
    })?;
    let host = host.ok_or_else(|| {
        anyhow!(
            "{} names a Project but no host to preview against — add `project.host` to \
             navigator.yaml, or pass `--host` to override it",
            crate::projects::manifest::FILE
        )
    })?;
    Ok((project, host))
}

/// The offline lint: run the blocking rule set over `found`, print every
/// violation, and fail on any — then, only for a clean template, render its
/// show page on `port` until the process is interrupted. The render is a
/// local copy of the router the public site mounts, with no store
/// connection and no claim to be the surface a client will see. `port` `0`
/// asks the OS for a free one, so two lints can run at once.
async fn run_offline_lint(found: &Resolved, slug: &str, port: u16) -> Result<()> {
    eprintln!("==> lint (offline): {}", found.path.display());
    let violations = lint(found);
    if !violations.is_empty() {
        // The findings are the command's output, so they go to stdout, where
        // a caller capturing it reads them; the banners stay on stderr.
        for violation in &violations {
            println!("{violation}");
        }
        anyhow::bail!(
            "{} has {} blocking rule violation(s); a draft push refuses it until they are fixed",
            found.path.display(),
            violations.len()
        );
    }
    eprintln!("    no blocking rule violations");

    let doc = local_doc(found, slug);
    let bundle = client_bundle_dir();
    let summary = render_summary(&doc, found, bundle.as_deref());
    if let Some(dir) = &bundle {
        // Safe on this edition, and set before the router is built because
        // `ServeConfig::new` reads it exactly once, at construction.
        std::env::set_var(PUBLIC_PATH_ENV, dir);
    }
    let app = router(doc);

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    let bound = listener.local_addr().context("reading the bound port")?;

    eprintln!("{summary}");
    eprintln!("==> http://{bound}/notations/{slug}");
    eprintln!("    Ctrl-C to stop.");

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .context("serving the lint")?;
    Ok(())
}

/// The template as the local render shows it.
///
/// LAW-466: the preview binds the same Firm legal name the PDF render
/// would print — one Brand resolution through the manifest, else the
/// default Brand, exactly the render's chain. Nothing resolvable leaves
/// the key absent, so the token washes as it does in a PDF.
fn local_doc(found: &Resolved, slug: &str) -> webapp::notation_preview::PreviewDoc {
    let mut doc = portal::notation_preview_doc::from_markdown(
        slug,
        &found.path.display().to_string(),
        &found.src,
    );
    doc.firm_legal_name = cli::projects::matter::find_manifest(&found.path)
        .and_then(|path| {
            let contents = std::fs::read_to_string(&path).ok()?;
            let manifest = cli::projects::manifest::parse(&contents).ok()?;
            cli::rendering_letterhead::for_project(
                manifest.brand.as_deref(),
                manifest.host.as_deref(),
            )
            .ok()
        })
        .or_else(|| cli::rendering_letterhead::for_brand(views::brand::BrandKey::Neon).ok())
        .map(|letterhead| letterhead.entity.trim().to_string())
        .filter(|entity| !entity.is_empty());
    doc
}

/// What the lint tells the author about the render it is about to serve.
fn render_summary(
    doc: &webapp::notation_preview::PreviewDoc,
    found: &Resolved,
    bundle: Option<&Path>,
) -> String {
    use std::fmt::Write as _;
    let mut out = format!(
        "==> local render: {}\n    {} question(s), {} workflow state(s), from {}{}\n",
        doc.title,
        doc.demo_questions.len(),
        doc.demo_workflow.len(),
        found.path.display(),
        if found.bundled {
            " (bundled in this binary)"
        } else {
            ""
        }
    );
    if let Some(error) = &doc.questionnaire_error {
        let _ = writeln!(
            out,
            "    WARNING: {error}\n    the page shows the failure panel in place of the \
             questionnaire — fix the template; do not trust this preview's counts."
        );
    }
    out.push_str("    this is a local render, not the Project's portal — nothing is pushed.\n");
    match bundle {
        Some(dir) => {
            let _ = write!(out, "    client bundle: {}", dir.display());
        }
        None => out.push_str(
            "    client bundle: none — the page renders but the questionnaire will not step. \
             Build one with `hudson dev build-webapp`.",
        ),
    }
    out
}

/// Every blocking violation in `found`, under the rule set `navigator
/// project gate` runs. A checkout file is linted at its own path, so the
/// rules that read the files around it (`M057`'s relative links) resolve
/// as they do in the gate. A bundled file has no checkout around it, so it
/// gets the server's set, which leaves those rules out.
fn lint(found: &Resolved) -> Vec<rules::Violation> {
    let source = rules::SourceFile {
        path: found.path.clone(),
        contents: found.src.clone(),
    };
    if found.bundled {
        rules::blocking_violations_without_checkout(&source)
    } else {
        rules::blocking_violations(&source)
    }
}

/// The preview surface: the real show-page router, the client bundle's own
/// assets when there is a bundle, this binary's compiled-in stylesheets and
/// scripts, and a root that lands the reader on the page rather than a 404.
fn router(doc: webapp::notation_preview::PreviewDoc) -> Router {
    let slug = doc.slug.clone();
    let mut app = portal::dioxus_app::notation_preview_router(
        vec![doc],
        webapp::notation_preview::NotationPreviewMode::Local,
        None,
    );
    // Mounts the wasm and the wasm-bindgen glue at the paths the bundle's own
    // `index.html` references. `None` when no bundle is staged, which is the
    // SSR-only case the banner above already reported.
    if let Some(bundle) = portal::dioxus_app::assets_router() {
        app = app.merge(bundle);
    }
    let home = format!("/notations/{slug}");
    app.route(
        "/",
        get(move || {
            let home = home.clone();
            async move { Redirect::temporary(&home) }
        }),
    )
    .route("/public/css/{*path}", get(css_asset))
    .route("/public/js/{*path}", get(js_asset))
}

async fn css_asset(PathParam(path): PathParam<String>) -> Response {
    embedded(&PUBLIC_CSS, &path, "text/css; charset=utf-8")
}

async fn js_asset(PathParam(path): PathParam<String>) -> Response {
    embedded(&PUBLIC_JS, &path, "text/javascript; charset=utf-8")
}

/// Serve one compiled-in asset. A path that escapes the directory resolves
/// to nothing in `include_dir` (it indexes by the exact relative path it
/// compiled), so a traversal attempt is a `404` rather than a read.
fn embedded(dir: &Dir<'static>, path: &str, content_type: &str) -> Response {
    match dir.get_file(path) {
        Some(file) => (
            [(header::CONTENT_TYPE, content_type)],
            file.contents().to_vec(),
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "no such asset").into_response(),
    }
}

/// The built Dioxus client bundle, or `None` when there is none to serve.
///
/// An explicit `DIOXUS_PUBLIC_PATH` wins, so a caller can point at a bundle
/// built anywhere. Otherwise this looks where `hudson dev build-webapp`
/// stages it, which only exists in a Navigator checkout — a Project
/// repository has no bundle and takes the SSR-only path.
fn client_bundle_dir() -> Option<PathBuf> {
    let staged = std::env::var_os(PUBLIC_PATH_ENV)
        .map(PathBuf::from)
        .or_else(|| Some(workspace_public_dir()?.join("dioxus")))?;
    staged.join("index.html").is_file().then_some(staged)
}

/// This binary's own `server/public`, when it is running out of a Navigator
/// checkout. `None` for an installed binary, whose `server/public` does not
/// exist on the reader's disk — which is why the stylesheets above are
/// compiled in rather than read from it.
fn workspace_public_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../server/public"));
    dir.is_dir().then_some(dir)
}

/// A template the preview will serve, and where its bytes came from.
#[derive(Debug)]
struct Resolved {
    /// What the slug and the printed provenance line derive from: a path on
    /// disk, or the repository-relative path of a bundled file.
    path: PathBuf,
    src: String,
    /// True when the bytes came out of this binary rather than a checkout.
    bundled: bool,
}

/// Resolve what the author typed to a template.
///
/// A path is taken as given. A bare name uses the selected Project blueprint
/// directory, Navigator's own nested `templates/notations/**/<code>.md`, or
/// the catalog compiled into this binary. Underscores and hyphens are treated as
/// the same character throughout, because a notation's `code` is written with
/// underscores and its URL slug with hyphens, and an author reaching for
/// either means the same file.
///
/// The bundled tier is last so a checkout always wins: an author editing a
/// template previews the file under their cursor, never the copy frozen into
/// the binary they happen to be running. It exists so the other direction
/// works too — `hudson notation preview onboarding` from any directory at
/// all, which is what makes the binary worth handing to someone.
fn resolve_template(base: &Path, file: &Path) -> Result<Resolved> {
    if file.is_file() {
        let src = std::fs::read_to_string(file)
            .with_context(|| format!("reading the template at {}", file.display()))?;
        return Ok(Resolved {
            path: file.to_path_buf(),
            src,
            bundled: false,
        });
    }
    let wanted = normalized_stem(file);
    if wanted.is_empty() {
        anyhow::bail!("{} names no template", file.display());
    }
    let project_repository = base.join("navigator.yaml").is_file();
    let roots = if project_repository {
        match rules::project_blueprints::select(
            base.join("templates").is_dir(),
            base.join("drafts").is_dir(),
        ) {
            rules::project_blueprints::BlueprintSelection::Selected(directory) => {
                vec![base.join(directory.as_str())]
            }
            rules::project_blueprints::BlueprintSelection::Absent => Vec::new(),
            rules::project_blueprints::BlueprintSelection::Ambiguous => {
                anyhow::bail!("Project repo contains both `templates/` and `drafts/`; choose one blueprint directory")
            }
        }
    } else {
        vec![base.join("templates"), base.join("templates/notations")]
    };
    let mut searched = Vec::new();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        searched.push(root.display().to_string());
        if project_repository {
            let reading = format!("reading Project blueprints in {}", root.display());
            let entries = std::fs::read_dir(&root).context(reading)?;
            let mut count = 0;
            for entry in entries {
                let entry = entry?;
                count += 1;
                let path = entry.path();
                if !path.is_file() {
                    anyhow::bail!(
                        "Project templates must be direct `{}/<code>.md` files; found `{}`",
                        root.file_name().unwrap_or_default().to_string_lossy(),
                        path.display()
                    );
                }
                if path.extension().is_none_or(|extension| extension != "md") {
                    anyhow::bail!("Project blueprint `{}` must be Markdown", path.display());
                }
            }
            if count == 0 {
                anyhow::bail!("Project blueprint directory `{}` is empty", root.display());
            }
        }
        let entries = walkdir::WalkDir::new(&root)
            .into_iter()
            .filter_map(std::result::Result::ok)
            .filter(|entry| {
                entry.file_type().is_file()
                    && (project_repository || entry.path().extension().is_some_and(|e| e == "md"))
            })
            .collect::<Vec<_>>();
        let found = entries
            .iter()
            .find(|entry| normalized_stem(entry.path()) == wanted)
            .or_else(|| {
                entries.iter().find(|entry| {
                    std::fs::read_to_string(entry.path())
                        .is_ok_and(|src| template_kind_matches(entry.path(), &src, &wanted))
                })
            });
        if let Some(entry) = found {
            let path = entry.path().to_path_buf();
            let src = std::fs::read_to_string(&path)
                .with_context(|| format!("reading the template at {}", path.display()))?;
            return Ok(Resolved {
                path,
                src,
                bundled: false,
            });
        }
    }
    if let Some(found) = bundled_template(&wanted) {
        return Ok(found);
    }
    searched.push("the catalog bundled in this binary".to_string());
    anyhow::bail!(
        "no template named `{}` in {} — pass a path instead",
        wanted,
        searched.join(", or ")
    )
}

/// The bundled template whose stem matches `wanted`, read out of the
/// catalog [`portal::template_api::bundled_files`] compiled into this binary.
///
/// Only Markdown is a candidate: a form's `.fields` manifest travels with the
/// catalog for `export`, but it is not a template anyone previews.
fn bundled_template(wanted: &str) -> Option<Resolved> {
    let templates = portal::template_api::bundled_files()
        .into_iter()
        .filter(|(path, _)| {
            Path::new(path)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        })
        .collect::<Vec<_>>();
    let found = templates
        .iter()
        .find(|(path, _)| normalized_stem(Path::new(path)) == wanted)
        .or_else(|| {
            templates.iter().find(|(path, bytes)| {
                std::str::from_utf8(bytes)
                    .is_ok_and(|src| template_kind_matches(Path::new(path), src, wanted))
            })
        });
    found.and_then(|(path, bytes)| {
        Some(Resolved {
            path: PathBuf::from(path),
            src: String::from_utf8(bytes.to_vec()).ok()?,
            bundled: true,
        })
    })
}

fn template_kind_matches(path: &Path, src: &str, wanted: &str) -> bool {
    // Firm templates require a code or path because they carry specific engagement terms.
    if rules::template_catalog::is_firm_template_path(path) {
        return false;
    }
    rules::frontmatter::extract(src)
        .and_then(|fm| rules::frontmatter::field(fm, "kind"))
        .is_some_and(|kind| normalized_stem(Path::new(&kind)) == wanted)
}

/// A file stem reduced to its lookup key: every separator becomes a hyphen
/// and a run of them collapses to one.
///
/// A notation's `code` doubles its separator between the shelf and the
/// document (`us__form_990`, `sample__letter`) and its URL slug keeps both
/// (`us--form-990`), but an author naming a template at a prompt writes one
/// (`us-form-990`). Collapsing here is what lets any of those three spellings
/// name the same file; it never touches the slug the page is served at, which
/// stays the canonical [`views::slug::to_url`] form.
fn normalized_stem(path: &Path) -> String {
    let flattened = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
        .replace('_', "-");
    let mut key = String::with_capacity(flattened.len());
    for part in flattened.split('-').filter(|part| !part.is_empty()) {
        if !key.is_empty() {
            key.push('-');
        }
        key.push_str(part);
    }
    key
}

/// The template `code` a draft push names: the file stem exactly as the
/// checkout spells it, which is the name `navigator project gate` lints it
/// under. The server stores it under this code rather than reversing the
/// slug, which cannot recover which hyphens were underscores.
fn code_for(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// The `{slug}` this template is served at — its filename in the kebab-case
/// every file-derived URL segment uses ([`views::slug::to_url`]), so the
/// local URL is the shape the published one would be.
fn slug_for(path: &Path) -> String {
    views::slug::to_url(
        &path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase(),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        client_bundle_dir, code_for, embedded, lint, local_doc, normalized_stem, open_browser,
        read_project_manifest, render_summary, resolve_template, router, run, run_offline_lint,
        slug_for, template_kind_matches, PUBLIC_CSS, PUBLIC_JS, PUBLIC_PATH_ENV,
    };
    use axum::http::StatusCode;
    use std::path::Path;

    const TEMPLATE: &str = "---\nkind: onboarding\ntitle: Sample Letter\nquestionnaire:\n  \
                            BEGIN:\n    _: custom_text__client_name\n  \
                            custom_text__client_name:\n    _: END\n  END: \
                            {}\nprompts:\n  client_name: What \
                            is your name?\nworkflow:\n  BEGIN:\n    intake_submitted: \
                            lawyer_review\n  lawyer_review:\n    approved: END\n  END: \
                            {}\n---\n\n# Sample Letter\n\nBody prose.\n";

    /// The underscore `code` an author writes in frontmatter becomes the
    /// kebab-case `{slug}` the page is served at, so the local URL has the
    /// shape the published one would.
    #[test]
    fn slug_is_the_kebab_form_of_the_filename() {
        // Each separator maps across one-for-one, which is what makes the
        // local URL the same shape the published page would carry.
        assert_eq!(
            slug_for(Path::new("templates/us__form_990.md")),
            "us--form-990"
        );
        assert_eq!(
            slug_for(Path::new("/x/Onboarding_Letter.md")),
            "onboarding-letter"
        );
    }

    /// A name written either way names the same file, because a notation's
    /// `code` uses underscores and its slug uses hyphens.
    #[test]
    fn a_name_matches_whichever_separator_the_author_reached_for() {
        // A `code` doubles its separator and a typed name does not, so the
        // lookup key collapses the run: all three spellings name one file.
        assert_eq!(
            normalized_stem(Path::new("a/us__form_990.md")),
            "us-form-990"
        );
        assert_eq!(
            normalized_stem(Path::new("a/us--form-990.md")),
            normalized_stem(Path::new("b/us__form_990.md"))
        );
        assert_eq!(
            normalized_stem(Path::new("c/us-form-990.md")),
            normalized_stem(Path::new("b/us__form_990.md"))
        );
    }

    /// An existing path is taken as given, and a name that matches nothing
    /// fails with what was looked for rather than serving an empty page.
    #[test]
    fn resolves_a_path_and_refuses_an_unknown_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("sample__letter.md");
        std::fs::write(&file, TEMPLATE).expect("write");

        assert_eq!(
            resolve_template(dir.path(), &file)
                .expect("the path resolves")
                .path,
            file
        );

        let err = resolve_template(dir.path(), Path::new("no-such-notation"))
            .expect_err("an unknown name is refused");
        assert!(
            err.to_string().contains("no-such-notation"),
            "the error names what was looked for: {err}"
        );
    }

    /// A name that names nothing on disk falls through to the catalog in
    /// the binary, so the preview works outside a checkout — the whole point
    /// of shipping the templates inside `navigator`.
    #[test]
    fn a_name_falls_back_to_the_catalog_bundled_in_the_binary() {
        let empty = tempfile::tempdir().expect("tempdir");

        let found = resolve_template(empty.path(), Path::new("onboarding"))
            .expect("the bundled onboarding letter resolves with no templates/ in sight");

        assert!(found.bundled);
        assert_eq!(
            found.path,
            Path::new("notations/neon_law/onboarding__letter.md")
        );
        assert!(!found.src.contains("code:"));

        let carrier = resolve_template(empty.path(), Path::new("onboarding__legalease"))
            .expect("the carrier template resolves by its code");
        assert_eq!(
            carrier.path,
            Path::new("notations/neon_law/firm/onboarding__legalease.md")
        );
    }

    /// The checkout wins. An author editing a template previews the file
    /// under their cursor, never the copy frozen into the binary.
    #[test]
    fn a_checkout_outranks_the_bundled_copy_of_the_same_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("templates/notations")).expect("mkdir");
        let file = dir.path().join("templates/notations/onboarding__letter.md");
        std::fs::write(&file, TEMPLATE).expect("write");

        let found = resolve_template(dir.path(), Path::new("onboarding")).expect("resolves");

        assert!(!found.bundled);
        assert_eq!(found.path, file);
        assert!(!found.src.contains("code:"));
    }

    /// The failure still names what was looked for, and now says the bundled
    /// catalog was consulted too, so the reader knows the search was total.
    #[test]
    fn an_unknown_name_reports_every_tier_it_searched() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("templates")).expect("mkdir");

        let err = resolve_template(dir.path(), Path::new("no-such-notation"))
            .expect_err("an unknown name is refused");

        let message = err.to_string();
        assert!(message.contains("no-such-notation"), "{message}");
        assert!(message.contains("bundled in this binary"), "{message}");
    }

    /// The preview mounts the show page at the template's own slug and lands
    /// the root there, so the printed URL and a bare `localhost:<port>` reach
    /// the same page.
    #[tokio::test]
    async fn root_redirects_to_the_template_page() {
        use tower::ServiceExt;

        let doc = portal::notation_preview_doc::from_markdown(
            "sample-letter",
            "/tmp/sample__letter.md",
            TEMPLATE,
        );
        let app = router(doc);

        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(
            response.status(),
            axum::http::StatusCode::TEMPORARY_REDIRECT
        );
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/notations/sample-letter")
        );
    }

    /// The local authoring server renders the notation alone while retaining
    /// the actual document, questionnaire, and workflow surfaces.
    #[tokio::test]
    async fn local_preview_omits_global_chrome_and_keeps_notation_surfaces() {
        use axum::body::to_bytes;
        use tower::ServiceExt;

        let doc = portal::notation_preview_doc::from_markdown(
            "sample-letter",
            "/tmp/sample__letter.md",
            TEMPLATE,
        );
        let response = router(doc)
            .oneshot(
                axum::http::Request::builder()
                    .uri("/notations/sample-letter")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let html = String::from_utf8(
            to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body")
                .to_vec(),
        )
        .expect("UTF-8 HTML");
        assert!(!html.contains("site-header"), "header chrome: {html}");
        assert!(
            !html.contains("site-footer__legal"),
            "footer chrome: {html}"
        );
        assert!(html.contains("Sample Letter"), "document: {html}");
        assert!(html.contains("Try answering this"), "questionnaire: {html}");
        assert!(html.contains("notation-workflow"), "workflow: {html}");
    }

    /// The stylesheets the page hoists are served out of this binary, so a
    /// preview run inside a Project repository — which has no
    /// `server/public` — is styled rather than bare markup.
    #[tokio::test]
    async fn stylesheets_are_served_from_the_compiled_in_copy() {
        use tower::ServiceExt;

        let doc = portal::notation_preview_doc::from_markdown("s", "/tmp/s.md", TEMPLATE);
        let app = router(doc);

        let response = app
            .oneshot(
                axum::http::Request::builder()
                    // The page requests it cache-busted; the query is not part
                    // of the match.
                    .uri("/public/css/theme.css?v=26.9.13-7")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/css; charset=utf-8")
        );
    }

    /// A template the author names rather than paths to is found under a
    /// Project repository's flat `templates/`.
    #[test]
    fn finds_a_named_template_under_a_project_repositorys_flat_templates() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("templates")).expect("mkdir");
        let file = dir.path().join("templates/sample__letter.md");
        std::fs::write(&file, TEMPLATE).expect("write");

        // The author types the single-separator name; the file on disk carries
        // the `code`'s doubled one.
        let found = resolve_template(dir.path(), Path::new("sample-letter"));

        let found = found.expect("the name resolves");
        assert_eq!(found.path, dir.path().join("templates/sample__letter.md"));
        assert!(!found.bundled, "a checkout outranks the bundled catalog");
    }

    #[test]
    fn finds_a_named_template_under_a_project_repositorys_flat_drafts() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  name: sample\n",
        )
        .expect("manifest");
        std::fs::create_dir(dir.path().join("drafts")).expect("mkdir");
        let file = dir.path().join("drafts/sample__letter.md");
        std::fs::write(&file, TEMPLATE).expect("write");

        let found = resolve_template(dir.path(), Path::new("sample-letter")).unwrap();
        assert_eq!(found.path, file);
        assert!(!found.bundled);
    }

    #[test]
    fn named_lookup_refuses_both_project_blueprint_roots() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  name: sample\n",
        )
        .expect("manifest");
        std::fs::create_dir(dir.path().join("templates")).expect("templates");
        std::fs::create_dir(dir.path().join("drafts")).expect("drafts");
        std::fs::write(dir.path().join("drafts/sample__letter.md"), TEMPLATE).expect("write");

        let err = resolve_template(dir.path(), Path::new("sample-letter")).unwrap_err();
        assert!(err.to_string().contains("both `templates/` and `drafts/`"));
    }

    #[test]
    fn named_lookup_refuses_an_empty_project_drafts_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("navigator.yaml"), "project: sample\n").expect("manifest");
        std::fs::create_dir(dir.path().join("drafts")).expect("drafts");

        let error = resolve_template(dir.path(), Path::new("onboarding")).unwrap_err();
        assert!(error.to_string().contains("is empty"));
    }

    #[test]
    fn named_lookup_refuses_a_nested_project_draft() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  name: sample\n",
        )
        .expect("manifest");
        std::fs::create_dir_all(dir.path().join("drafts/nested")).expect("mkdir");
        std::fs::write(dir.path().join("drafts/nested/sample__letter.md"), TEMPLATE)
            .expect("write");

        let err = resolve_template(dir.path(), Path::new("sample-letter")).unwrap_err();
        assert!(err.to_string().contains("direct `drafts/<code>.md`"));
    }

    /// LAW-29's gate: outside a Project repository there is nothing to push
    /// a draft to, and the command refuses rather than falling back to a
    /// local render.
    #[test]
    fn a_push_refuses_a_template_that_is_no_longer_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let gone = super::Resolved {
            path: dir.path().join("gone.md"),
            src: String::new(),
            bundled: false,
        };
        let refused = super::ensure_remote_preview_source(&gone).unwrap_err();
        assert!(refused.to_string().contains("resolving the template at"));
    }

    #[test]
    fn preview_refuses_outside_a_project_repository() {
        let dir = tempfile::tempdir().expect("tempdir");

        let error = read_project_manifest(dir.path())
            .expect_err("a directory with no navigator.yaml is not a Project repository");
        let message = error.to_string();
        assert!(message.contains("navigator.yaml"), "{message}");
        assert!(message.contains("--offline"), "{message}");
    }

    /// A `navigator.yaml` that names a Project but no host is refused too —
    /// there is nowhere to push the draft.
    #[test]
    fn preview_refuses_a_manifest_with_no_host() {
        // The nested `project: {host, name}` shape requires `host` at parse
        // time, so a manifest missing it entirely has to use the deprecated
        // flat shape to reach `read_project_manifest`'s own host check
        // rather than `manifest::parse`'s.
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "version: 26.9.17\nproject: acme\n",
        )
        .expect("write manifest");

        let error = read_project_manifest(dir.path())
            .expect_err("a manifest naming no host cannot resolve a deployment");
        assert!(error.to_string().contains("host"), "{error}");
        assert!(error.to_string().contains("navigator.yaml"), "{error}");
    }

    /// The success path: a real manifest resolves to the Project code and
    /// host it names, read the same way `navigator project gate` reads them.
    #[test]
    fn preview_reads_the_project_and_host_navigator_yaml_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "version: 26.9.17\nproject:\n  host: www.neonlaw.com\n  name: acme\n",
        )
        .expect("write manifest");

        let (project, host) = read_project_manifest(dir.path()).expect("manifest resolves");
        assert_eq!(project, "acme");
        assert_eq!(host, "www.neonlaw.com");
    }

    #[test]
    fn embedded_assets_are_served_and_path_traversal_is_a_404() {
        let served = embedded(&PUBLIC_CSS, "catalog.css", "text/css; charset=utf-8");
        assert_eq!(served.status(), StatusCode::OK);

        let traversal = embedded(&PUBLIC_CSS, "../brand-firm.css", "text/css; charset=utf-8");
        assert_eq!(traversal.status(), StatusCode::NOT_FOUND);

        let missing = embedded(
            &PUBLIC_JS,
            "no-such-script.js",
            "text/javascript; charset=utf-8",
        );
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn opening_a_browser_is_best_effort_and_never_panics() {
        // Headless CI has no browser to open; the printed URL is the real
        // interface, so either outcome here is correct.
        let _ = open_browser("http://127.0.0.1:9/never-opened");
    }

    /// LAW-274: `--offline` lints before it renders. A template with a
    /// blocking violation fails at once — it never binds a port and waits
    /// for Ctrl-C — and the failure counts what the printed lines name.
    #[tokio::test]
    async fn offline_lint_fails_on_a_violation_before_serving_anything() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("Sample-Letter.md");
        std::fs::write(&file, TEMPLATE).expect("write");
        let found = resolve_template(dir.path(), &file).expect("resolves");

        let violations = lint(&found);
        assert!(
            violations.iter().any(|v| v.code == "N103"),
            "the gate's filename rule fires: {violations:?}"
        );

        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            run_offline_lint(&found, "sample-letter", 0),
        )
        .await
        .expect("the lint returns instead of serving");
        let err = outcome.expect_err("a violation fails the lint");
        assert!(
            err.to_string()
                .contains(&format!("{} blocking rule violation(s)", violations.len())),
            "{err}"
        );
    }

    #[test]
    fn the_render_summary_counts_the_template_and_names_its_source_and_bundle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("sample_letter.md");
        std::fs::write(&file, TEMPLATE).expect("write");
        let found = resolve_template(dir.path(), &file).expect("resolves");
        let mut doc = super::local_doc(&found, "sample-letter");
        assert_eq!(
            (doc.slug.as_str(), doc.title.as_str()),
            ("sample-letter", "Sample Letter")
        );

        let served = super::render_summary(&doc, &found, Some(Path::new("/bundle/dioxus")));
        assert_eq!(
            served,
            format!(
                "==> local render: Sample Letter\n    {} question(s), {} workflow state(s), from {}\n    \
                 this is a local render, not the Project's portal — nothing is pushed.\n    \
                 client bundle: /bundle/dioxus",
                doc.demo_questions.len(),
                doc.demo_workflow.len(),
                file.display()
            )
        );

        doc.questionnaire_error = Some("the questionnaire has no END".to_owned());
        let degraded = super::render_summary(&doc, &found, None);
        assert!(degraded.contains("\n    WARNING: the questionnaire has no END\n"));
        assert!(degraded.contains("do not trust this preview's counts.\n"));
        assert!(degraded.ends_with("Build one with `hudson dev build-webapp`."));
    }

    /// The draft push names the template by its file stem, spelled as the
    /// checkout spells it — never the hyphenated slug.
    #[test]
    fn a_push_names_the_template_by_its_file_stem() {
        assert_eq!(
            code_for(Path::new("templates/acme_co__engagement_letter.md")),
            "acme_co__engagement_letter"
        );
        assert_eq!(code_for(Path::new("/")), "");
        assert_eq!(slug_for(Path::new("/")), views::slug::to_url(""));
        assert_eq!(normalized_stem(Path::new("/")), "");
    }

    #[test]
    fn a_blank_name_a_non_markdown_blueprint_and_a_kind_lookup_are_refused_or_resolved() {
        let dir = tempfile::tempdir().expect("tempdir");
        let blank = resolve_template(dir.path(), Path::new("")).unwrap_err();
        assert!(blank.to_string().contains("names no template"), "{blank}");

        assert!(!template_kind_matches(
            Path::new("notations/neon_law/firm/onboarding__legalease.md"),
            "---\nkind: onboarding\n---\n",
            "onboarding",
        ));
        assert!(template_kind_matches(
            Path::new("notations/neon_law/basic_will.md"),
            "---\nkind: will\n---\n",
            "will",
        ));
        assert!(!template_kind_matches(
            Path::new("notations/neon_law/basic_will.md"),
            "no frontmatter",
            "will",
        ));

        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  name: sample\n",
        )
        .expect("manifest");
        std::fs::create_dir(dir.path().join("templates")).expect("templates");
        std::fs::write(dir.path().join("templates/notes.txt"), "hello").expect("notes");
        let markdown = resolve_template(dir.path(), Path::new("notes")).unwrap_err();
        assert!(
            markdown.to_string().contains("must be Markdown"),
            "{markdown}"
        );

        std::fs::remove_file(dir.path().join("templates/notes.txt")).expect("remove notes");
        let by_kind = dir.path().join("templates/other.md");
        std::fs::write(&by_kind, "---\nkind: sample-letter\n---\n\nBody.\n").expect("kind");
        let found = resolve_template(dir.path(), Path::new("sample-letter")).expect("kind match");
        assert_eq!(found.path, by_kind);
        assert!(!found.bundled);
    }

    #[test]
    fn a_firm_template_is_not_selected_by_kind_and_the_bundled_copy_is() {
        let dir = tempfile::tempdir().expect("tempdir");
        let firm = dir.path().join("templates/notations/neon_law/firm");
        std::fs::create_dir_all(&firm).expect("firm dir");
        std::fs::write(
            firm.join("only_firm.md"),
            "---\nkind: memo\n---\n\nFirm only.\n",
        )
        .expect("firm template");
        let found = resolve_template(dir.path(), Path::new("memo")).expect("bundled memo");
        assert!(found.bundled);
        assert!(!found.path.ends_with("only_firm.md"));
        assert_eq!(lint(&found).len(), 0);
        let summary = render_summary(&local_doc(&found, "memo"), &found, None);
        assert!(summary.contains("(bundled in this binary)"), "{summary}");
    }

    #[test]
    fn the_local_document_uses_the_project_manifest_beside_the_template() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "version: 26.9.17\nproject:\n  host: www.neonlaw.com\n  name: acme\n",
        )
        .expect("manifest");
        let file = dir.path().join("sample_letter.md");
        std::fs::write(&file, TEMPLATE).expect("template");
        let found = resolve_template(dir.path(), &file).expect("path");
        let doc = local_doc(&found, "sample-letter");
        assert!(doc
            .firm_legal_name
            .as_deref()
            .is_some_and(|name| !name.is_empty()));
    }

    #[tokio::test]
    async fn scripts_are_served_from_the_compiled_in_copy() {
        use tower::ServiceExt;

        let doc = portal::notation_preview_doc::from_markdown("s", "/tmp/s.md", TEMPLATE);
        let response = router(doc)
            .oneshot(
                axum::http::Request::builder()
                    .uri("/public/js/keyboard-shortcuts.js")
                    .body(axum::body::Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("text/javascript; charset=utf-8")
        );
    }

    #[test]
    fn the_client_bundle_directory_follows_the_explicit_path_then_the_checkout() {
        let previous = crate::test_env::RestoreEnv::of([PUBLIC_PATH_ENV]);
        let dir = tempfile::tempdir().expect("bundle dir");
        std::env::set_var(PUBLIC_PATH_ENV, dir.path());
        assert!(client_bundle_dir().is_none());
        std::fs::write(dir.path().join("index.html"), b"<html></html>").expect("index");
        assert_eq!(client_bundle_dir().as_deref(), Some(dir.path()));
        drop(previous);

        let staged =
            std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../server/public"))
                .join("dioxus");
        assert_eq!(
            client_bundle_dir().is_some(),
            staged.join("index.html").is_file()
        );
    }

    #[tokio::test]
    async fn run_lints_offline_and_refuses_a_push_outside_a_project_repository() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("Sample-Letter.md");
        std::fs::write(&file, TEMPLATE).expect("write");
        let offline = run(&file, true, 0, None).await.unwrap_err();
        assert!(
            offline.to_string().contains("blocking rule violation"),
            "{offline}"
        );
        let pushed = run(&file, false, 0, Some("preview.example.test"))
            .await
            .unwrap_err();
        assert!(pushed.to_string().contains("--offline"), "{pushed}");
    }

    /// A Project that has written no blueprints falls back to the bundled catalog.
    #[test]
    fn a_project_without_blueprints_still_resolves_a_bundled_template() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("navigator.yaml"), "project:\n").unwrap();
        let found = resolve_template(dir.path(), Path::new("onboarding")).unwrap();
        assert!(found.bundled);
    }

    #[test]
    fn a_template_that_is_not_text_is_named_not_linted() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("letter.md");
        std::fs::write(&file, [0xff, 0xfe]).unwrap();
        let by_path = resolve_template(dir.path(), &file).err().unwrap();
        assert!(by_path.to_string().starts_with("reading the template at"));
        std::fs::create_dir(dir.path().join("templates")).unwrap();
        std::fs::rename(&file, dir.path().join("templates/letter.md")).unwrap();
        let by_name = resolve_template(dir.path(), Path::new("letter"))
            .err()
            .unwrap();
        assert!(by_name.to_string().starts_with("reading the template at"));
    }

    /// A port already in use is named instead of leaving the author waiting,
    /// after the staged client bundle is mounted beside the page.
    #[tokio::test]
    async fn offline_lint_names_a_port_already_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let _restore = crate::test_env::RestoreEnv::of([PUBLIC_PATH_ENV]);
        let bundle = tempfile::tempdir().unwrap();
        std::fs::create_dir(bundle.path().join("wasm")).unwrap();
        std::fs::create_dir(bundle.path().join("assets")).unwrap();
        std::fs::write(
            bundle.path().join("index.html"),
            "<html><head></head><body><div id=\"main\"></div></body></html>",
        )
        .unwrap();
        std::env::set_var(PUBLIC_PATH_ENV, bundle.path());
        let file = dir.path().join("letter.md");
        std::fs::write(&file, "# Sample letter\n").unwrap();
        let found = resolve_template(dir.path(), &file).unwrap();
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let refused = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            run_offline_lint(&found, "letter", port),
        )
        .await
        .expect("the command returns instead of serving")
        .unwrap_err();
        assert!(refused.to_string().starts_with("binding 127.0.0.1:"));
    }
}
