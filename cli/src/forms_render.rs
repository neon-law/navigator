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

    if let Some(command) = forms::project_review_command(&code) {
        return Err(format!("use `{command}`"));
    }
    let form = forms::get(&code)
        .expect("invariant: the compiled-in forms registry pins every vendored blank");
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
    let (blank, names) = pdf::strip_static_xfa(&blank)
        .and_then(|blank| {
            let names = pdf::field_names(&blank)?;
            Ok((blank, names))
        })
        .map_err(|error| format!("verifying the `{code}` blank: {error}"))?;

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
    resolve_from(
        (&fetch_from_assets, &fetch_official_blank),
        file,
        form,
        origin_url,
        ci,
    )
}

/// One download lane: a form code or an official URL, answered with bytes.
type Lane<'a> = &'a dyn Fn(&str) -> Result<Vec<u8>, String>;

fn resolve_from(
    (assets, official): (Lane<'_>, Lane<'_>),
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

    let vendored = working_copy.and_then(|copy| std::fs::read(copy).ok());
    if let Some(bytes) = vendored.or_else(|| cache_get(origin_url, &pin)) {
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

    let bytes = match assets(form.code) {
        Ok(bytes) => {
            verify_pin(&pin, &bytes, form)?;
            bytes
        }
        Err(error) => {
            let Some((source_pin, layout)) = forms::washington::source_layout(form.code) else {
                return Err(error);
            };
            let official = official(form.origin_url)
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
    let runtime = tokio::runtime::Runtime::new().map_err(text)?;
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(text)?;
        read_official_blank(&client, url, MAX_OFFICIAL_BYTES).await
    })
}

async fn read_official_blank(
    client: &reqwest::Client,
    url: &str,
    limit: usize,
) -> Result<Vec<u8>, String> {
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
    while let Some(chunk) = response.chunk().await.map_err(text)? {
        if bytes.len() + chunk.len() > limit {
            return Err("official blank exceeds the 32 MiB limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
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
    crate::files::create_parent(&path)
        .and_then(|()| crate::files::write(&path, bytes))
        .map_err(|error| format!("cache the blank: {error:#}"))
}

/// Pull the blank from the assets lane — the same bucket `forms sync`
/// vendors to — and leave verification to the caller.
fn fetch_from_assets(code: &str) -> Result<Vec<u8>, String> {
    let runtime = tokio::runtime::Runtime::new().map_err(text)?;
    let (base, token) = crate::remote::resolve(None).map_err(text)?;
    runtime
        .block_on(fetch_from_site(code, &base, &token))
        .map_err(text)
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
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
    use super::{fetch_official_blank, render};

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
        assert!(super::author_pinned_source(
            "example__other",
            &source,
            &source_pin,
            layout,
            &canonical_pin
        )
        .unwrap_err()
        .contains("does not name form"));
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

    #[test]
    fn washoe_d4_requires_project_review_before_resolving_the_blank() {
        let template = include_str!(
            "../../templates/notations/forms/united_states/nevada/second_judicial_district_court/nv__washoe_d4_joint_petition.md"
        );
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("review.pdf");
        let error = render(
            &temp.path().join("petition.md"),
            template,
            &output,
            &[],
            "pdf",
            true,
        )
        .unwrap_err();
        assert_eq!(
            error,
            format!(
                "use `{}`",
                forms::project_review_command(forms::WASHOE_D4).unwrap()
            )
        );
        assert!(!output.exists());
    }

    fn workspace_with_working_copy(bytes: &[u8], pin: Option<&str>) -> tempfile::TempDir {
        let workspace = tempfile::tempdir().unwrap();
        let form = forms::get("us__form_w9").unwrap().unwrap();
        let copy = workspace
            .path()
            .join("templates/notations")
            .join(form.object_path);
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::write(&copy, bytes).unwrap();
        if let Some(pin) = pin {
            std::fs::write(copy.with_extension("sha256"), format!("{pin}\n")).unwrap();
        }
        workspace
    }

    const W9: &str =
        "---\nform: us__form_w9\norigin_url: https://www.irs.gov/pub/irs-pdf/fw9.pdf\n---\n";

    #[test]
    fn a_form_render_refuses_word_output_and_incomplete_declarations() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("form.md");
        let out = dir.path().join("form.pdf");
        let refuse = |contents: &str, extension: &str| {
            render(&source, contents, &out, &[], extension, true).unwrap_err()
        };
        assert!(refuse(W9, "docx").contains("no Word frame"));
        assert!(refuse("no frontmatter here", "pdf").contains("carries no frontmatter"));
        assert!(refuse("---\ntitle: x\n---\n", "pdf").contains("without a `form:` code"));
        assert!(refuse("---\nform: us__form_w9\n---\n", "pdf").contains("`origin_url:`"));
        assert_eq!(
            super::run(&source, W9, &out, &[], "docx", true),
            std::process::ExitCode::from(2)
        );
        assert!(!out.exists());
    }

    #[test]
    fn a_working_copy_that_contradicts_its_pin_refuses_to_render() {
        let workspace = workspace_with_working_copy(b"%PDF-1.5 tampered", None);
        let source = workspace.path().join("form.md");
        let out = workspace.path().join("form.pdf");
        let error = render(&source, W9, &out, &[], "pdf", true).unwrap_err();
        assert!(
            error.contains("does not match its `.sha256` pin"),
            "{error}"
        );
        assert!(error.contains("us__form_w9"));
    }

    #[test]
    fn a_sidecar_pin_admits_a_re_vendored_working_copy_until_the_notation_pins_another() {
        let blank = pdf::blank_acroform(&[]);
        let pin = forms::sha256_hex(&blank);
        let workspace = workspace_with_working_copy(&blank, Some(&pin));
        let source = workspace.path().join("form.md");
        let out = workspace.path().join("form.pdf");
        let superseded = format!(
            "{}form_sha256: {}\n---\n",
            W9.trim_end_matches("---\n"),
            "0".repeat(64)
        );
        let error = render(&source, &superseded, &out, &[], "pdf", true).unwrap_err();
        assert!(error.contains("superseded revision"), "{error}");
        let pinned = format!("{}form_sha256: {pin}\n---\n", W9.trim_end_matches("---\n"));
        assert_eq!(render(&source, &pinned, &out, &[], "pdf", true), Ok(0));
        assert!(pdf::field_names(&std::fs::read(&out).unwrap()).is_ok());
    }

    #[test]
    fn ci_refuses_the_network_when_neither_working_copy_nor_cache_holds_the_blank() {
        let cache = tempfile::tempdir().unwrap();
        std::env::set_var(super::CACHE_ROOT_ENV, cache.path());
        let workspace = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(workspace.path().join("templates/notations/forms")).unwrap();
        let source = workspace.path().join("form.md");
        let out = workspace.path().join("form.pdf");
        let error = render(&source, W9, &out, &[], "pdf", true).unwrap_err();
        assert!(error.contains("--ci refuses to fetch"), "{error}");

        // A cached blank under the wrong pin is refused, not served.
        let form = forms::get("us__form_w9").unwrap().unwrap();
        super::cache_put(form.origin_url, form.pinned_sha256(), b"stale bytes").unwrap();
        assert_eq!(
            super::cache_get(form.origin_url, form.pinned_sha256()).as_deref(),
            Some(&b"stale bytes"[..])
        );
        let error = render(&source, W9, &out, &[], "pdf", true).unwrap_err();
        assert!(error.contains("re-vendor it"), "{error}");
        std::env::remove_var(super::CACHE_ROOT_ENV);
    }

    #[test]
    fn without_ci_an_unreachable_assets_lane_is_named_for_a_catalogued_form() {
        let _login = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(crate::projects::test_login::signed_in("http://127.0.0.1:1"));
        let cache = tempfile::tempdir().unwrap();
        std::env::set_var(super::CACHE_ROOT_ENV, cache.path());
        let workspace = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(workspace.path().join("templates/notations/forms")).unwrap();
        let source = workspace.path().join("form.md");
        let out = workspace.path().join("form.pdf");
        assert!(render(&source, W9, &out, &[], "pdf", false).is_err());
        assert!(!out.exists());
        std::env::remove_var(super::CACHE_ROOT_ENV);
    }

    #[test]
    fn a_filled_project_form_reports_success() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        std::fs::write(root.join("navigator.yaml"), "code: example").unwrap();
        std::fs::create_dir_all(root.join("documents/forms")).unwrap();
        let blank = pdf::blank_acroform(&["entity__issuer.name"]);
        std::fs::write(root.join("documents/forms/example__local.pdf"), &blank).unwrap();
        let contents = format!(
            "---\nform: example__local\norigin_url: https://example.gov/form.pdf\nform_sha256: {}\n\
             questionnaire:\n  entity__issuer: {{}}\n---\n",
            forms::sha256_hex(&blank)
        );
        let source = root.join("review.md");
        std::fs::write(&source, &contents).unwrap();
        let out = root.join("review.pdf");
        assert_eq!(
            super::run(&source, &contents, &out, &[], "pdf", true),
            std::process::ExitCode::SUCCESS
        );
        assert!(out.exists());
    }

    #[test]
    fn project_forms_need_a_lowercase_code_a_pin_and_an_https_origin() {
        let root = std::path::Path::new("/project");
        assert_eq!(
            super::project_form_path(root, "ca__local_1"),
            Some(root.join("documents/forms/ca__local_1.pdf"))
        );
        assert_eq!(super::project_form_path(root, ""), None);
        assert_eq!(super::project_form_path(root, "../Escape"), None);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("form.md");
        let pin = "a".repeat(64);
        let blank = |frontmatter: &str, origin: &str| {
            super::project_blank(&file, frontmatter, "example__local", origin).unwrap_err()
        };
        assert!(blank("form: x", "https://example.gov/f.pdf").contains("form_sha256 pin"));
        assert!(blank(
            &format!("form_sha256: {}", "A".repeat(64)),
            "https://example.gov/f.pdf"
        )
        .contains("form_sha256 pin"));
        let pinned = format!("form_sha256: {pin}");
        assert!(blank(&pinned, "not a url").contains("invalid official form origin"));
        assert!(blank(&pinned, "http://example.gov/f.pdf").contains("official HTTPS source"));
        assert!(blank(&pinned, "https://clerk@example.com/f.pdf").contains("official HTTPS source"));
        assert!(blank(&pinned, "https://example.gov/f.pdf").contains("own Project checkout"));

        std::fs::write(dir.path().join("navigator.yaml"), "code: example").unwrap();
        std::fs::write(&file, W9).unwrap();
        assert!(
            super::project_blank(&file, &pinned, "Bad-Code", "https://example.gov/f.pdf")
                .unwrap_err()
                .contains("lowercase local form code")
        );
        assert!(blank(&pinned, "https://example.gov/f.pdf")
            .contains("documents/forms/example__local.pdf"));
    }

    #[test]
    fn project_form_fields_must_map_to_a_declared_questionnaire() {
        let names = vec!["entity__issuer.name".to_string()];
        assert!(super::check_project_form_fields(": : :", &names)
            .unwrap_err()
            .contains("questionnaire"));
        assert!(super::check_project_form_fields("title: x", &names)
            .unwrap_err()
            .contains("declare a questionnaire"));
        let unmapped = vec![format!("{}stray", forms::UNMAPPED_PREFIX)];
        assert_eq!(
            super::check_project_form_fields("questionnaire:\n  other: {}", &unmapped),
            Ok(())
        );
    }

    #[tokio::test]
    async fn the_site_blank_is_fetched_with_the_bearer_token_and_status_checked() {
        use wiremock::matchers::{header, method, path};
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(method("GET"))
            .and(path("/app/api/forms/us__form_w9/blank"))
            .and(header("authorization", "Bearer example-token"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_bytes(b"%PDF-blank".to_vec()),
            )
            .mount(&server)
            .await;
        let bytes = super::fetch_from_site("us__form_w9", &server.uri(), "example-token")
            .await
            .unwrap();
        assert_eq!(bytes, b"%PDF-blank");
        assert!(
            super::fetch_from_site("missing", &server.uri(), "example-token")
                .await
                .is_err()
        );
    }

    #[test]
    fn the_official_blank_is_fetched_only_over_https() {
        let error = fetch_official_blank("http://forms.invalid/blank.pdf").unwrap_err();
        assert!(error.starts_with("fetch the official blank"), "{error}");
    }

    #[test]
    fn a_reviewed_layout_must_parse_and_fit_the_official_page() {
        let source = pdf::blank_acroform(&[]);
        let pin = forms::sha256_hex(&source);
        let author = |layout: &str| {
            super::author_pinned_source("example__official", &source, &pin, layout, &pin)
        };
        assert!(author("not toml")
            .unwrap_err()
            .starts_with("read the reviewed"));
        let off_page =
            "form_code = \"example__official\"\n[[field]]\nname = \"custom_text__name\"\n\
                        page = 9\nrect = [40.0, 550.0, 200.0, 560.0]\n";
        let error = author(off_page).unwrap_err();
        assert!(error.starts_with("author the reviewed"), "{error}");
        assert!(error.contains("missing page 9"), "{error}");
    }

    #[test]
    fn a_blank_that_is_no_form_or_cannot_be_written_is_refused_by_name() {
        let stray = b"%PDF-1.5 synthetic";
        let workspace = workspace_with_working_copy(stray, Some(&forms::sha256_hex(stray)));
        let source = workspace.path().join("form.md");
        let refuse =
            |out: &std::path::Path| render(&source, W9, out, &[], "pdf", true).unwrap_err();
        let error = refuse(&workspace.path().join("form.pdf"));
        assert!(error.starts_with("verifying the `us__form_w9`"), "{error}");

        let blank = pdf::blank_acroform(&[]);
        let workspace = workspace_with_working_copy(&blank, Some(&forms::sha256_hex(&blank)));
        let source = workspace.path().join("form.md");
        let occupied = workspace.path().join("occupied.pdf");
        std::fs::create_dir(&occupied).unwrap();
        let answered = |question: &str, answer: &str| {
            let answers = [(question.to_owned(), answer.to_owned())];
            render(&source, W9, &occupied, &answers, "pdf", true).unwrap_err()
        };
        let error = answered("custom_single_choice__llc_classification", "Q");
        assert!(error.starts_with("mapping answers onto"), "{error}");
        let error = answered("custom_single_choice__llc_classification", "C");
        assert!(error.starts_with("filling the `us__form_w9`"), "{error}");
        let error = render(&source, W9, &occupied, &[], "pdf", true).unwrap_err();
        assert!(
            error.starts_with("write ") && error.contains("occupied.pdf"),
            "{error}"
        );
    }

    #[test]
    fn a_pinned_blank_that_is_a_folder_cannot_be_read() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        std::fs::write(root.join("navigator.yaml"), "code: example").unwrap();
        let file = root.join("form.md");
        std::fs::write(&file, W9).unwrap();
        std::fs::create_dir_all(root.join("documents/forms/example__local.pdf")).unwrap();
        let pinned = format!("form_sha256: {}", "a".repeat(64));
        let origin = "https://example.gov/form.pdf";
        let error = super::project_blank(&file, &pinned, "example__local", origin).unwrap_err();
        assert!(
            error.starts_with("read the Project's pinned blank"),
            "{error}"
        );
    }

    #[test]
    fn a_cache_that_cannot_hold_the_blank_names_the_path() {
        let cache = tempfile::tempdir().unwrap();
        std::env::set_var(super::CACHE_ROOT_ENV, cache.path());
        let origin = "https://example.gov/form.pdf";
        let path = super::cache_path(origin, "pin").unwrap();
        std::fs::create_dir_all(&path).unwrap();
        let blocked = super::cache_put(origin, "pin", b"blank").unwrap_err();
        let file = cache.path().join("file");
        std::fs::write(&file, b"plain").unwrap();
        std::env::set_var(super::CACHE_ROOT_ENV, &file);
        let below = super::cache_put(origin, "pin", b"blank").unwrap_err();
        std::env::remove_var(super::CACHE_ROOT_ENV);
        assert!(blocked.contains(&path.display().to_string()), "{blocked}");
        assert!(below.contains(&file.display().to_string()), "{below}");
    }

    #[tokio::test]
    async fn an_official_blank_is_read_whole_within_the_limit_or_refused() {
        use wiremock::matchers::path;
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(path("/blank.pdf"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(b"%PDF-official"))
            .mount(&server)
            .await;
        let client = reqwest::Client::new();
        let blank = format!("{}/blank.pdf", server.uri());
        let read = |limit| super::read_official_blank(&client, &blank, limit);
        assert_eq!(read(13).await.unwrap(), b"%PDF-official");
        assert!(read(12).await.unwrap_err().contains("exceeds the 32 MiB"));
        let absent = format!("{}/absent.pdf", server.uri());
        let error = super::read_official_blank(&client, &absent, 13).await;
        assert!(error.unwrap_err().contains("returned 404"));
        let cut = crate::test_paths::hangs_up_mid_body().await;
        let error = super::read_official_blank(&client, &cut, 13).await;
        assert!(error.is_err(), "a partial blank is not returned");
    }

    /// Without a working copy the blank comes from the assets lane, then from
    /// the reviewed layout's official source, and only pinned bytes are cached.
    #[test]
    fn a_downloaded_blank_is_cached_only_after_it_matches_its_pin() {
        let cache = tempfile::tempdir().unwrap();
        std::env::set_var(super::CACHE_ROOT_ENV, cache.path());
        let blank = pdf::blank_acroform(&[]);
        let workspace = workspace_with_working_copy(&blank, Some(&forms::sha256_hex(&blank)));
        let form = forms::get("us__form_w9").unwrap().unwrap();
        let shelf = workspace.path().join("templates/notations");
        std::fs::remove_file(shelf.join(form.object_path)).unwrap();
        let file = workspace.path().join("form.md");
        let refused = |_: &str| -> Result<Vec<u8>, String> { Err("lane closed".into()) };
        let resolve = |assets: super::Lane<'_>, official: super::Lane<'_>| {
            super::resolve_from((assets, official), &file, &form, form.origin_url, false)
        };
        let changed = |_: &str| Ok(b"%PDF-changed".to_vec());
        assert!(resolve(&changed, &refused)
            .unwrap_err()
            .contains("re-vendor it"));
        // The W-9 has no reviewed layout, so the assets refusal stands.
        assert_eq!(resolve(&refused, &changed).unwrap_err(), "lane closed");
        assert_eq!(resolve(&|_| Ok(blank.clone()), &refused).unwrap(), blank);
        assert_eq!(resolve(&refused, &refused).unwrap(), blank);

        let pattern = forms::get("wa__fl_all_family_185").unwrap().unwrap();
        let resolve = |official: super::Lane<'_>| {
            super::resolve_from(
                (&refused, official),
                &file,
                &pattern,
                pattern.origin_url,
                false,
            )
        };
        let error = resolve(&|_| Err("source closed".into())).unwrap_err();
        assert_eq!(error, "assets unavailable (lane closed); source closed");
        assert!(resolve(&changed)
            .unwrap_err()
            .contains("official source changed"));
        std::env::remove_var(super::CACHE_ROOT_ENV);
    }
}
