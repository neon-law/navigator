//! `output: form` — the `AcroForm` fill branch of the CLI render path
//! (LAW-306).
//!
//! The validation gate (N109) guarantees a form template declares both
//! `form:` (the registry code) and `origin_url:`; this module turns that
//! declaration into a filled PDF or a loud refusal — it never falls back
//! to a plain page, because a form template that silently renders as a
//! typeset document produces an unfilled government form an author may
//! not notice until filing day.
//!
//! The canonical fill — flattened, filed, persisted into the matter — is
//! owned by the server-side `generate_pdf__*` walk
//! (`workflows::document::dispatch_generate_pdf`). The CLI produces the
//! **attorney-review artifact**: filled, pin-verified, and deliberately
//! unflattened, so a reviewer can open the fields in a PDF reader before
//! the walk's lawyer-review step freezes the approved values.
//!
//! Blank bytes come from pinned sources, verified against the
//! form's sha-256 pin either way (LAW-19 — never a silent fresh download
//! that changes bytes between runs):
//!
//! 1. the checkout's working copy at `templates/notations/<object_path>`,
//!    vendored by `hudson forms sync` — the pin file beside it wins
//!    over the compiled-in pin, the same rule `forms sync` and
//!    `forms re-author` follow so a re-vendor verifies without a rebuild;
//! 2. the local blank cache, keyed on the template's `origin_url` plus
//!    the effective content hash, populated by a pin-verified download
//!    when no working copy exists. If assets are unavailable for a
//!    Washington pattern form, the reviewed layout can reproduce the
//!    canonical blank from its pinned public source.
//!
//! Under `--ci` only cached or vendored bytes are read: a miss refuses
//! rather than reaching the network.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::palette;

/// The render profile that selects this mode: `output: form`, or the
/// `kind: filing` default (`Kind::Filing`'s `default_output`).
pub const FORM_PROFILE: &str = "form";

pub(crate) const PROJECT_FORM_DIRECTORY: &str = "documents/forms";

pub(crate) fn project_form_path(root: &Path, code: &str) -> Option<PathBuf> {
    (!code.is_empty()
        && code
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'))
    .then(|| {
        root.join(PROJECT_FORM_DIRECTORY)
            .join(format!("{code}.pdf"))
    })
}

/// Cache-root override, so CI and test harnesses can pin the cache to a
/// known directory instead of the user's `XDG_CACHE_HOME`.
const CACHE_ROOT_ENV: &str = "NAVIGATOR_FORM_CACHE";

/// Render a form template: resolve the pinned blank from the vendored
/// forms registry, fill its `AcroForm` fields from the answers, and write
/// the unflattened PDF. Every failure is a loud non-zero exit naming the
/// next step — never a plain-page fallback.
#[must_use]
pub fn run(
    file: &Path,
    contents: &str,
    out: &Path,
    answers: &[(String, String)],
    output_extension: &str,
    ci: bool,
) -> ExitCode {
    match render(file, contents, out, answers, output_extension, ci) {
        Ok(filled) => {
            println!(
                "{}",
                palette::dim(format!(
                    "Rendered {} (form, {} field(s) filled, unflattened for review) → {}",
                    file.display(),
                    filled,
                    out.display()
                ))
            );
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("navigator: {message}");
            ExitCode::from(2)
        }
    }
}

/// The body of [`run`]: `Ok` carries the number of fields filled.
fn render(
    file: &Path,
    contents: &str,
    out: &Path,
    answers: &[(String, String)],
    output_extension: &str,
    ci: bool,
) -> Result<usize, String> {
    // An AcroForm fill produces a PDF; there is no Word twin of a form.
    if output_extension != "pdf" {
        return Err(
            "this template's `output: form` fills an AcroForm, which has no Word frame; \
             render it with `notation pdf`"
                .to_string(),
        );
    }

    let frontmatter = rules::frontmatter::extract(contents)
        .ok_or("a form template carries no frontmatter — `output: form` needs a `form:` code")?;
    let code = rules::frontmatter::field(frontmatter, "form")
        .filter(|value| !value.is_empty())
        .ok_or(
            "this template declares `output: form` without a `form:` code naming the \
                blank to fill (N109 requires the pair)",
        )?;
    // N110 requires the same pair; read it here for the cache key. The
    // gate refuses the template before this runs, so a miss is a
    // defensive loud error, not a silent one.
    let origin_url = rules::frontmatter::field(frontmatter, "origin_url")
        .filter(|value| !value.is_empty())
        .ok_or(
            "this template declares `output: form` without an `origin_url:` pointing \
                at the blank's canonical government page (N109 requires the pair)",
        )?;

    let form =
        forms::get(&code).map_err(|e| format!("loading the vendored forms registry: {e}"))?;
    let blank = match form.as_ref() {
        Some(form) => resolve_blank(file, form, &origin_url, ci)?,
        None => project_blank(file, frontmatter, &code, &origin_url)?,
    };

    if form.is_some() {
        if let Some(pin) = rules::frontmatter::field(frontmatter, "form_sha256") {
            forms::verify_sha256(&pin, &blank).map_err(|_| {
                format!("the notation pins a superseded revision of `{code}`; review the current official blank")
            })?;
        }
    }

    // Structural verification: strip a static XFA packet when present
    // (the same preprocessing `forms re-author` applies) and require the
    // result to parse as an AcroForm. Unreadable bytes refuse loudly —
    // the canonical fill lives in the server-side walk, and the CLI
    // never guesses at what a form's fields are.
    let blank =
        pdf::strip_static_xfa(&blank).map_err(|e| format!("verifying the `{code}` blank: {e}"))?;
    let names = pdf::field_names(&blank)
        .map_err(|error| format!("verifying the `{code}` AcroForm: {error}"))?;

    // A form field consumes raw answers, independent of the notation’s
    // Markdown presentation.
    let answers: BTreeMap<String, String> = answers.iter().cloned().collect();
    let fields = if form.is_some() {
        forms::fill_values(&code, &answers).map(Option::unwrap_or_default)
    } else {
        check_project_form_fields(frontmatter, &names)?;
        forms::resolve_reauthored(&names, &answers)
    }
    .map_err(|error| format!("mapping answers onto the `{code}` fields: {error}"))?;
    let filled = fields.len();

    let output = pdf::fill_acroform(&blank, &fields)
        .map_err(|e| format!("filling the `{code}` blank: {e}"))?;
    // Unflattened on purpose: the CLI's product is the attorney-review
    // artifact. Flattening freezes the values, and that freeze belongs
    // to the walk's post-`lawyer_review` step, not to a local render.
    std::fs::write(out, &output).map_err(|e| format!("write {}: {e}", out.display()))?;
    Ok(filled)
}

/// Uncatalogued forms are local to the Project that declares their pin.
pub(crate) fn project_blank(
    file: &Path,
    frontmatter: &str,
    code: &str,
    origin: &str,
) -> Result<Vec<u8>, String> {
    let pin = rules::frontmatter::field(frontmatter, "form_sha256")
        .filter(|pin| {
            pin.len() == 64
                && pin
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
        .ok_or_else(|| format!("uncatalogued form `{code}` needs its lowercase form_sha256 pin"))?;
    let origin = reqwest::Url::parse(origin).map_err(|_| "invalid official form origin")?;
    if origin.scheme() != "https"
        || origin.host_str().is_none()
        || !origin.username().is_empty()
        || origin.password().is_some()
    {
        return Err("an uncatalogued form needs an official HTTPS source".into());
    }
    let manifest = crate::projects::matter::find_manifest(file)
        .ok_or("an uncatalogued form needs its own Project checkout")?;
    let root = manifest
        .parent()
        .ok_or("the Project manifest has no directory")?;
    let path = project_form_path(root, code)
        .ok_or("an uncatalogued form needs a lowercase local form code")?;
    let shelf = root.join(PROJECT_FORM_DIRECTORY);
    let pinned_path = path.canonicalize().map_err(|error| {
        format!("read ignored Project form documents/forms/{code}.pdf: {error}")
    })?;
    if !pinned_path.starts_with(&shelf) {
        return Err(
            "the local blank must reside inside the Project's documents/forms directory".into(),
        );
    }
    let blank = std::fs::read(pinned_path)
        .map_err(|error| format!("read the Project's pinned blank: {error}"))?;
    forms::verify_sha256(&pin, &blank).map_err(|error| error.to_string())?;
    Ok(blank)
}

fn check_project_form_fields(frontmatter: &str, names: &[String]) -> Result<(), String> {
    let template: serde_yaml::Value =
        serde_yaml::from_str(frontmatter).map_err(|_| "read the Project form's questionnaire")?;
    let states = template["questionnaire"]
        .as_mapping()
        .ok_or("declare a questionnaire for the Project form's named fields")?;
    for name in names {
        let state = name.split('.').next().unwrap_or(name);
        if !name.starts_with(forms::UNMAPPED_PREFIX) && !states.contains_key(state) {
            return Err(format!(
                "form field `{name}` does not match a declared questionnaire state"
            ));
        }
    }
    Ok(())
}

/// Resolve the pinned blank bytes: vendored working copy, then local
/// cache, then a pin-verified download — refused outright under `--ci`.
/// Every source verifies against the effective pin before its bytes are
/// used; a mismatch refuses rather than falling through to another
/// source, because bytes that contradict their own pin mean the
/// checkout or cache is inconsistent and must be re-synced, not ignored.
fn resolve_blank(
    file: &Path,
    form: &forms::FormMeta,
    origin_url: &str,
    ci: bool,
) -> Result<Vec<u8>, String> {
    let workspace = workspace_root(file);
    let working_copy = workspace.as_ref().map(|root| {
        root.join("templates")
            .join("notations")
            .join(form.object_path)
    });
    // The pin file beside the working copy wins over the compiled-in
    // pin — the same rule `forms sync` follows — so a re-vendor in this
    // checkout verifies without a rebuild.
    let pin = working_copy
        .as_ref()
        .and_then(|path| std::fs::read_to_string(path.with_extension("sha256")).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| form.pinned_sha256().to_string());

    if let Some(copy) = &working_copy {
        if let Ok(bytes) = std::fs::read(copy) {
            return verify_pin(&pin, &bytes, form).map(|()| bytes);
        }
    }

    if let Some(bytes) = cache_get(origin_url, &pin) {
        return verify_pin(&pin, &bytes, form).map(|()| bytes);
    }

    if ci {
        return Err(format!(
            "--ci refuses to fetch the `{}` blank over the network: render only from \
             pin-verified bytes vendored by `hudson forms sync` or already in the \
             local blank cache",
            form.code
        ));
    }

    let bytes = match fetch_from_assets(form.code) {
        Ok(bytes) => {
            verify_pin(&pin, &bytes, form)?;
            bytes
        }
        Err(error) => {
            let Some((source_pin, layout)) = forms::washington::source_layout(form.code) else {
                return Err(error);
            };
            let official = fetch_official_blank(form.origin_url)
                .map_err(|source_error| format!("assets unavailable ({error}); {source_error}"))?;
            author_pinned_source(form.code, &official, source_pin, layout, &pin)?
        }
    };
    cache_put(origin_url, &pin, &bytes)?;
    Ok(bytes)
}

fn author_pinned_source(
    code: &str,
    official: &[u8],
    source_pin: &str,
    layout: &str,
    canonical_pin: &str,
) -> Result<Vec<u8>, String> {
    forms::verify_sha256(source_pin, official).map_err(|error| {
        format!(
            "the official source changed for `{code}` ({error}); review and re-vendor the blank"
        )
    })?;
    let layout: forms::reauthor::PositionedLayout<pdf::acroform::PositionedField> =
        toml::from_str(layout)
            .map_err(|error| format!("read the reviewed `{code}` layout: {error}"))?;
    if layout.form_code != code {
        return Err(format!("the reviewed layout does not name form `{code}`"));
    }
    let blank = pdf::acroform::with_positioned_fields(official, &layout.field)
        .map_err(|error| format!("author the reviewed `{code}` layout: {error}"))?;
    forms::verify_sha256(canonical_pin, &blank).map_err(|error| {
        format!("the reviewed layout does not reproduce the `{code}` canonical blank ({error})")
    })?;
    Ok(blank)
}

fn fetch_official_blank(url: &str) -> Result<Vec<u8>, String> {
    const MAX_OFFICIAL_BYTES: usize = 32 * 1024 * 1024;
    let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|error| error.to_string())?;
        let mut response = client
            .get(url)
            .send()
            .await
            .map_err(|error| format!("fetch the official blank: {error}"))?;
        if !response.status().is_success() {
            return Err(format!(
                "official blank download returned {}",
                response.status()
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
            if bytes.len() + chunk.len() > MAX_OFFICIAL_BYTES {
                return Err("official blank exceeds the 32 MiB limit".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    })
}

/// Verify `bytes` against the effective pin — the content hash the
/// repository commits, so the same pin always means the same bytes
/// (LAW-19).
fn verify_pin(pin: &str, bytes: &[u8], form: &forms::FormMeta) -> Result<(), String> {
    forms::verify_sha256(pin, bytes).map_err(|e| {
        format!(
            "the `{}` blank does not match its `.sha256` pin ({e}) — re-vendor it with \
             `hudson forms sync`",
            form.code
        )
    })
}

/// First ancestor of the template's directory (or the current
/// directory) carrying the vendored forms shelf — the same workspace
/// signature `forms sync` walks up to.
fn workspace_root(file: &Path) -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok();
    file.parent()
        .into_iter()
        .chain(cwd.as_deref())
        .flat_map(Path::ancestors)
        .find(|p| p.join("templates/notations/forms").is_dir())
        .map(Path::to_path_buf)
}

/// The cache key: the template's `origin_url` plus the effective
/// content hash. A template re-pointed at a different source page, or a
/// re-vendored blank, misses and re-verifies rather than serving stale
/// bytes.
fn cache_path(origin_url: &str, pin: &str) -> Option<PathBuf> {
    let key = forms::sha256_hex(format!("{origin_url}\n{pin}").as_bytes());
    Some(
        crate::rendering_letterhead::cache_dir(CACHE_ROOT_ENV, "forms")?.join(format!("{key}.pdf")),
    )
}

fn cache_get(origin_url: &str, pin: &str) -> Option<Vec<u8>> {
    let path = cache_path(origin_url, pin)?;
    std::fs::read(path).ok()
}

fn cache_put(origin_url: &str, pin: &str, bytes: &[u8]) -> Result<(), String> {
    let path = cache_path(origin_url, pin)
        .ok_or("no cache root — set XDG_CACHE_HOME or HOME to cache the blank")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cache {}: {e}", parent.display()))?;
    }
    std::fs::write(&path, bytes).map_err(|e| format!("cache {}: {e}", path.display()))
}

/// Pull the blank from the assets lane — the same bucket `forms sync`
/// vendors to — and leave verification to the caller.
fn fetch_from_assets(code: &str) -> Result<Vec<u8>, String> {
    let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    let (base, token) = crate::remote::resolve(None).map_err(|error| error.to_string())?;
    runtime
        .block_on(fetch_from_site(code, &base, &token))
        .map_err(|error| error.to_string())
}

pub(crate) async fn fetch_from_site(
    code: &str,
    base: &str,
    token: &str,
) -> anyhow::Result<Vec<u8>> {
    let url = format!("{base}/app/api/forms/{code}/blank");
    let bytes = crate::remote::authenticated_client_builder(base)?
        .build()?
        .get(url)
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    Ok(bytes.to_vec())
}

#[cfg(test)]
mod tests {
    use super::render;

    #[test]
    fn a_public_source_must_match_both_pins_before_becoming_a_review_blank() {
        let source = pdf::blank_acroform(&[]);
        let layout = r#"
form_code = "example__official"

[[field]]
name = "custom_text__name"
page = 1
rect = [40.0, 550.0, 200.0, 560.0]
"#;
        let positioned = [pdf::acroform::PositionedField {
            name: "custom_text__name".into(),
            page: 1,
            rect: [40.0, 550.0, 200.0, 560.0],
            checkbox: false,
        }];
        let expected = pdf::acroform::with_positioned_fields(&source, &positioned).unwrap();
        let source_pin = forms::sha256_hex(&source);
        let canonical_pin = forms::sha256_hex(&expected);
        let result = super::author_pinned_source(
            "example__official",
            &source,
            &source_pin,
            layout,
            &canonical_pin,
        )
        .unwrap();
        assert_eq!(result, expected);
        assert!(super::author_pinned_source(
            "example__official",
            b"changed",
            &source_pin,
            layout,
            &canonical_pin
        )
        .unwrap_err()
        .contains("official source changed"));
        assert!(super::author_pinned_source(
            "example__official",
            &source,
            &source_pin,
            layout,
            &source_pin
        )
        .unwrap_err()
        .contains("canonical blank"));
    }

    #[test]
    fn uncatalogued_forms_require_a_project_pin_and_declared_fields() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        std::fs::write(root.join("navigator.yaml"), "code: example").unwrap();
        let shelf = root.join("documents/forms");
        std::fs::create_dir_all(&shelf).unwrap();
        let blank_path = shelf.join("example__local.pdf");
        let source = root.join("review.md");
        let output = root.join("review.pdf");
        let blank = pdf::blank_acroform(&["entity__issuer.name"]);
        std::fs::write(&blank_path, &blank).unwrap();
        let template = |pin: &str, state: &str| {
            format!(
                "---\nform: example__local\norigin_url: https://example.gov/form.pdf\nform_sha256: {pin}\n\
                questionnaire:\n  {state}: {{}}\n---\n"
            )
        };
        let pin = forms::sha256_hex(&blank);
        let contents = template(&pin, "entity__issuer");
        std::fs::write(&source, &contents).unwrap();
        let answers = [("entity__issuer.name".into(), "Sample Corporation".into())];
        assert_eq!(
            render(&source, &contents, &output, &answers, "pdf", true),
            Ok(1)
        );
        assert_eq!(
            pdf::acroform::read_field_value(
                &std::fs::read(&output).unwrap(),
                "entity__issuer.name"
            )
            .as_deref(),
            Some("Sample Corporation")
        );
        let wrong_state = template(&pin, "entity__recipient");
        assert!(
            render(&source, &wrong_state, &output, &answers, "pdf", true)
                .unwrap_err()
                .contains("declared questionnaire state")
        );
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), &blank).unwrap();
        std::fs::remove_file(&blank_path).unwrap();
        std::os::unix::fs::symlink(outside.path(), &blank_path).unwrap();
        assert!(render(&source, &contents, &output, &answers, "pdf", true)
            .unwrap_err()
            .contains("inside the Project"));
        std::fs::remove_file(&blank_path).unwrap();
        std::fs::write(&blank_path, b"edited").unwrap();
        assert!(render(&source, &contents, &output, &answers, "pdf", true).is_err());
    }
}
