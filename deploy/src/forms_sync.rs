//! `hudson forms sync` / `hudson forms fields` — vendor, pin,
//! and inspect the blank government forms in the public assets bucket.
//!
//! The bucket is the only home of the blank bytes; the repo keeps the
//! diffable text, including a `.sha256` pin per form. `sync` closes the
//! loop in both directions:
//!
//! - a **local working copy** at `templates/notations/<object_path>` (untracked —
//!   the human downloads or re-authors it there) is uploaded and its
//!   repo pin rewritten to match;
//! - **without** a working copy, the bucket object is pulled and
//!   verified against the pin — a missing object or a mismatch is a
//!   loud non-zero exit, because the fill path would refuse the same
//!   bytes.
//!
//! `fields` prints a blank's `AcroForm` `/T` names (pulled + pin-verified
//! first), the ground truth for authoring its `.fields.toml` or
//! re-authoring the field layer.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use std::sync::Arc;

use anyhow::Context;
use cloud::StorageService;

/// Long-lived cache: a pinned form object is immutable in practice (a
/// re-vendor rewrites the pin in the same PR), so downstream caches may
/// hold it.
const FORM_CACHE_CONTROL: &str = "public, max-age=604800";

/// One registry form resolved onto the local checkout: where its
/// working copy would live and where its pin file lives.
struct SyncItem {
    code: String,
    object_path: String,
    /// `templates/notations/<object_path>` — the untracked working copy.
    local_blank: PathBuf,
    /// The tracked sibling `.sha256` pin.
    pin_file: PathBuf,
    /// The pin as compiled into the registry — the fallback when the
    /// pin file cannot be read; the file wins so a pin rewritten by a
    /// previous `sync` in this checkout verifies without a rebuild.
    pinned: String,
}

/// What `sync` did for one form.
#[derive(Debug, PartialEq, Eq)]
enum SyncOutcome {
    /// Local working copy uploaded where needed; pin file (re)written
    /// when it didn't match the working copy.
    Vendored { pin_rewritten: bool },
    /// No working copy; the bucket object matches the pin.
    Verified,
}

fn items_from_registry(workspace_root: &Path) -> anyhow::Result<Vec<SyncItem>> {
    Ok(forms::registry()?
        .into_iter()
        .map(|form| {
            let local_blank = workspace_root
                .join("templates")
                .join("notations")
                .join(form.object_path);
            let pin_file = local_blank.with_extension("sha256");
            SyncItem {
                code: form.code.to_string(),
                object_path: form.object_path.to_string(),
                local_blank,
                pin_file,
                pinned: form.pinned_sha256().to_string(),
            }
        })
        .collect())
}

/// The workspace root: `sync` runs from the checkout (it rewrites pin
/// files), so walk up from the current directory to the first ancestor
/// carrying `templates/notations/forms`.
fn workspace_root() -> anyhow::Result<PathBuf> {
    let cwd = std::env::current_dir()?;
    cwd.ancestors()
        .find(|p| p.join("templates/notations/forms").is_dir())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no `templates/notations/forms` directory above {} — run from the workspace \
                 checkout",
                cwd.display()
            )
        })
}

/// Entry point for `hudson forms sync`. `bucket` defaults to the
/// `NAVIGATOR_ASSETS_BUCKET` env var — the public `<project>-assets`
/// bucket, deliberately distinct from the documents bucket so blanks
/// never land in the confidential lane (and vice versa).
pub fn run_sync(bucket: Option<&str>, selected: &[String], sources: Option<&Path>) -> ExitCode {
    with_assets_storage("forms sync", bucket, |storage| async move {
        sync_all(storage.as_ref(), &workspace_root()?, selected, sources).await
    })
}

/// Sync the selected registry forms, or the whole registry when none are named.
async fn sync_all(
    storage: &dyn StorageService,
    root: &Path,
    selected: &[String],
    sources: Option<&Path>,
) -> anyhow::Result<()> {
    let mut items = items_from_registry(root)?;
    for code in selected {
        anyhow::ensure!(
            items.iter().any(|item| &item.code == code),
            "unknown form code `{code}`"
        );
    }
    items.retain(|item| selected.is_empty() || selected.contains(&item.code));
    if let Some(sources) = sources {
        for item in &items {
            let source = sources.join(format!("{}-official.pdf", item.code));
            original_bytes(&item.local_blank, &source).map_err(|error| {
                anyhow::anyhow!(
                    "official revision for `{}` failed its source pin: {error}",
                    item.code
                )
            })?;
        }
        for item in &items {
            let source = sources.join(format!("{}-official.pdf", item.code));
            let downloaded_at: chrono::DateTime<chrono::Utc> =
                std::fs::metadata(&source)?.modified()?.into();
            stamp_last_downloaded(&item.local_blank.with_extension("md"), downloaded_at)?;
        }
    }
    let mut vendored = 0usize;
    let mut verified = 0usize;
    for item in &items {
        match sync_one(storage, item).await? {
            SyncOutcome::Vendored { pin_rewritten } => {
                vendored += 1;
                if pin_rewritten {
                    println!(
                        "  {}: uploaded working copy, pin rewritten at {} \
                         (rebuild to bake the new pin into the binaries)",
                        item.code,
                        item.pin_file.display()
                    );
                } else {
                    println!("  {}: working copy in sync, pin unchanged", item.code);
                }
            }
            SyncOutcome::Verified => {
                verified += 1;
                println!("  {}: bucket object matches its pin", item.code);
            }
        }
    }
    println!("navigator: forms sync: {vendored} vendored, {verified} verified");
    Ok(())
}

/// Record in a form notation's frontmatter when its official blank was
/// downloaded from `origin_url`: replace `last_downloaded_at:` or add it
/// after `origin_url:`. A form with no notation card is left alone.
fn stamp_last_downloaded(notation: &Path, at: chrono::DateTime<chrono::Utc>) -> anyhow::Result<()> {
    let Ok(text) = std::fs::read_to_string(notation) else {
        return Ok(());
    };
    let stamp = format!(
        "last_downloaded_at: {}",
        at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    );
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let end = lines
        .iter()
        .skip(1)
        .position(|line| line == "---")
        .map_or(0, |i| i + 1);
    let frontmatter = 1..end;
    if let Some(i) = frontmatter
        .clone()
        .find(|&i| lines[i].starts_with("last_downloaded_at:"))
    {
        lines[i] = stamp;
    } else if let Some(i) = frontmatter
        .clone()
        .find(|&i| lines[i].starts_with("origin_url:"))
    {
        lines.insert(i + 1, stamp);
    } else {
        anyhow::bail!("{} declares no `origin_url:`", notation.display());
    }
    std::fs::write(notation, lines.join("\n") + "\n")?;
    Ok(())
}

/// Entry point for `cli forms fields <code>`: pull the blank, verify
/// its pin, and print its `AcroForm` `/T` names one per line.
pub fn run_fields(code: &str, bucket: Option<&str>, positions: bool) -> ExitCode {
    let code = code.to_string();
    with_assets_storage("forms fields", bucket, |storage| async move {
        print_fields(storage.as_ref(), &code, positions).await
    })
}

/// The body of `hudson forms fields`: pull, pin-verify, and print.
async fn print_fields(
    storage: &dyn StorageService,
    code: &str,
    positions: bool,
) -> anyhow::Result<()> {
    let form = forms::get(code)?
        .ok_or_else(|| anyhow::anyhow!("`{code}` is not in the vendored forms registry"))?;
    print_form_fields(storage, &form, positions).await
}

async fn print_form_fields(
    storage: &dyn StorageService,
    form: &forms::FormMeta,
    positions: bool,
) -> anyhow::Result<()> {
    let blank = storage.get(form.object_path).await.map_err(|e| {
        anyhow::anyhow!(
            "pull `{}`: {e} — vendor the blank with `hudson forms sync`",
            form.object_path
        )
    })?;
    form.verify(&blank.bytes)?;
    print!("{}", field_listing(&blank.bytes, positions)?);
    Ok(())
}

/// The blank's field names one per line, or their positions as a table.
fn field_listing(blank: &[u8], positions: bool) -> anyhow::Result<String> {
    if positions {
        return positions_table(blank);
    }
    Ok(pdf::field_names(blank)?
        .into_iter()
        .map(|name| name + "\n")
        .collect())
}

/// The Markdown table a form notation's body carries: where each answer
/// lands on the blank, by page and the lower-left corner of its box in
/// PDF points. `unmapped__` fields take no answer and are left out.
fn positions_table(blank: &[u8]) -> anyhow::Result<String> {
    use std::fmt::Write as _;
    let mut table = String::from("| Answer | Page | x | y |\n| --- | --- | --- | --- |\n");
    for position in pdf::field_positions(blank)? {
        if position.name.starts_with(forms::UNMAPPED_PREFIX) {
            continue;
        }
        let _ = writeln!(
            table,
            "| `{}` | {} | {:.0} | {:.0} |",
            position.name, position.page, position.x, position.y
        );
    }
    Ok(table)
}

/// Entry point for `cli forms re-author <code>` (#256 item 1): pull the
/// blank, verify its pin, and transform its field layer so the `AcroForm`
/// `/T` names *are* questionnaire state paths — the recorded judgment in
/// the form's `.fields.toml` drives every rename, radio merge, and
/// pre-printed literal, and every unmapped field lands in the
/// `unmapped__` namespace. Writes the re-authored working copy to
/// `templates/notations/<object_path>` plus its diffable `.fields` manifest, then
/// prints the human steps that remain: visual QA of the filled blank,
/// `hudson forms sync` to vendor + re-pin, and deleting the
/// `.fields.toml` the transform just consumed.
pub fn run_reauthor(code: &str, bucket: Option<&str>, source: Option<&Path>) -> ExitCode {
    if let Some(source) = source {
        return match workspace_root().and_then(|root| reauthor_source(&root, code, source)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("navigator: forms re-author: {error:#}");
                ExitCode::from(2)
            }
        };
    }
    let code = code.to_string();
    with_assets_storage("forms re-author", bucket, |storage| async move {
        reauthor(storage.as_ref(), &workspace_root()?, &code).await
    })
}

/// The body of `hudson forms re-author`, against the checkout at `root`.
async fn reauthor(storage: &dyn StorageService, root: &Path, code: &str) -> anyhow::Result<()> {
    let form = forms::get(code)?
        .ok_or_else(|| anyhow::anyhow!("`{code}` is not in the vendored forms registry"))?;
    let map = load_reauthor_map(root, form.object_path)?;

    let blank = storage.get(form.object_path).await.map_err(|e| {
        anyhow::anyhow!(
            "pull `{}`: {e} — vendor the blank with `hudson forms sync`",
            form.object_path
        )
    })?;
    // The pin file wins over the compiled-in pin, exactly like
    // `sync`, so a re-vendor earlier in this checkout verifies
    // without a rebuild.
    let local_blank = root
        .join("templates")
        .join("notations")
        .join(form.object_path);
    let pin_file = local_blank.with_extension("sha256");
    let pinned = std::fs::read_to_string(&pin_file).map_or_else(
        |_| form.pinned_sha256().to_string(),
        |s| s.trim().to_string(),
    );
    forms::verify_sha256(&pinned, &blank.bytes)?;

    let states = questionnaire_states(root, form.object_path)?;
    let reauthored = reauthor_bytes(&map, &blank.bytes, &states)?;

    write_reauthored(code, &local_blank, &reauthored)
}

fn reauthor_source(root: &Path, code: &str, source: &Path) -> anyhow::Result<()> {
    let form = forms::get(code)?
        .ok_or_else(|| anyhow::anyhow!("`{code}` is not in the vendored forms registry"))?;
    let local_blank = root
        .join("templates")
        .join("notations")
        .join(form.object_path);
    let blank = original_bytes(&local_blank, source)?;
    let states = questionnaire_states(root, form.object_path)?;
    let layout_path = local_blank.with_extension("layout.toml");
    let reauthored = if layout_path.is_file() {
        let layout: forms::reauthor::PositionedLayout<pdf::acroform::PositionedField> =
            toml::from_str(&std::fs::read_to_string(layout_path)?)?;
        anyhow::ensure!(
            layout.form_code == code,
            "the layout declares a different form code"
        );
        for field in &layout.field {
            let state = field.name.split('.').next().unwrap_or(&field.name);
            anyhow::ensure!(
                states.iter().any(|declared| declared == state),
                "form field `{}` needs a declared questionnaire state",
                field.name
            );
        }
        pdf::acroform::with_positioned_fields(&blank, &layout.field)?
    } else {
        let map = load_reauthor_map(root, form.object_path)?;
        reauthor_bytes(&map, &blank, &states)?
    };
    write_reauthored(code, &local_blank, &reauthored)
}

fn original_bytes(local_blank: &Path, source: &Path) -> anyhow::Result<Vec<u8>> {
    let source_pin = std::fs::read_to_string(local_blank.with_extension("source.sha256"))?;
    let blank = std::fs::read(source)?;
    forms::verify_sha256(source_pin.trim(), &blank)?;
    Ok(blank)
}

fn write_reauthored(code: &str, local_blank: &Path, reauthored: &[u8]) -> anyhow::Result<()> {
    std::fs::create_dir_all(local_blank.parent().unwrap_or(local_blank))?;
    std::fs::write(local_blank, reauthored)?;
    let mut manifest = pdf::field_names(reauthored)?;
    manifest.sort();
    let manifest_path = local_blank.with_extension("fields");
    std::fs::write(&manifest_path, manifest.join("\n") + "\n")?;
    println!(
        "navigator: forms re-author: `{code}` re-authored ({} fields)",
        manifest.len()
    );
    println!("  working copy: {}", local_blank.display());
    println!("  manifest:     {}", manifest_path.display());
    println!("  SHA-256:      {}", forms::sha256_hex(reauthored));
    Ok(())
}

/// Entry point for `hudson forms verify-source` (ENG-1513): for every
/// form with a `.source.sha256` pin, fetch the official blank from its
/// recorded `origin_url`, verify the pin, and assert every `.fields.toml`
/// rule name is a real `/T` field on those bytes. Forms without a pin
/// are reported `no source pin` — never guessed. Offline mode: pass
/// `source_dir` of `<code>.official.pdf` files to verify against local
/// bytes instead of the network (also the unit-test path).
pub fn run_verify_source(source_dir: Option<&Path>) -> ExitCode {
    let root = match workspace_root() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("navigator: forms verify-source: {error:#}");
            return ExitCode::from(2);
        }
    };
    let outcome = tokio::runtime::Runtime::new()
        .context("tokio runtime")
        .and_then(|runtime| runtime.block_on(verify_source_all(&root, source_dir)));
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator: forms verify-source: {error:#}");
            ExitCode::from(1)
        }
    }
}

/// How a form's official bytes were obtained for verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyMode {
    /// Fetched live from the recorded official URL.
    Live,
    /// Verified against a local `<code>.official.pdf` in the sources
    /// directory — the archive-pin path for courts whose live host
    /// serves a bot challenge.
    Archive,
}

/// Verify every pinned form under `root`. Fails on the first pin
/// mismatch (the official revision changed) or the first mapped name
/// missing from the official blank; unpinned forms are reported and
/// skipped, so one honest gap never masks the rest.
pub async fn verify_source_all(root: &Path, source_dir: Option<&Path>) -> anyhow::Result<()> {
    verify_sources(root, source_dir, forms::registry()?).await
}

async fn verify_sources(
    root: &Path,
    source_dir: Option<&Path>,
    registry: Vec<forms::FormMeta>,
) -> anyhow::Result<()> {
    let mut pinned = 0usize;
    let mut unpinned = Vec::new();
    for form in registry {
        let blank_path = root
            .join("templates")
            .join("notations")
            .join(form.object_path);
        // `with_extension` would replace only `.pdf`; the re-author input
        // is `<code>.fields.toml` beside the blank.
        let map_path = blank_path.with_file_name(format!(
            "{}.fields.toml",
            std::path::Path::new(form.object_path)
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".pdf"))
                .unwrap_or(form.code)
        ));
        // Only forms that still carry a map need source verification:
        // a re-authored form's map was consumed and deleted.
        let Ok(raw) = std::fs::read_to_string(&map_path) else {
            continue;
        };
        let map = forms::parse_field_map(&raw)?;
        let pin_path = blank_path.with_file_name(format!(
            "{}.source.sha256",
            std::path::Path::new(form.object_path)
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".pdf"))
                .unwrap_or(form.code)
        ));
        if !pin_path.exists() {
            unpinned.push(form.code.to_string());
            println!("{}: no source pin — skipped", form.code);
            continue;
        }
        let pin = std::fs::read_to_string(&pin_path)?.trim().to_string();
        let (bytes, mode) = match source_dir {
            Some(dir) => {
                let local = dir.join(format!("{}.official.pdf", form.code));
                (
                    std::fs::read(&local).map_err(|error| {
                        anyhow::anyhow!("{}: read {}: {error}", form.code, local.display())
                    })?,
                    VerifyMode::Archive,
                )
            }
            None => (fetch_official_blank(&form).await?, VerifyMode::Live),
        };
        if let Err(error) = forms::verify_sha256(&pin, &bytes) {
            anyhow::bail!(
                "{code}: official revision changed; review before re-vendoring ({error})",
                code = form.code
            );
        }
        let names: std::collections::BTreeSet<String> =
            pdf::field_names(&bytes)?.into_iter().collect();
        for rule in &map.field {
            anyhow::ensure!(
                names.contains(&rule.name),
                "{code}: {name}: not present on the official blank",
                code = form.code,
                name = rule.name
            );
        }
        println!(
            "{}: verified ({}, {} mapped fields)",
            form.code,
            match mode {
                VerifyMode::Live => "live fetch",
                VerifyMode::Archive => "local source copy",
            },
            map.field.len()
        );
        pinned += 1;
    }
    println!(
        "navigator: forms verify-source: {pinned} pinned forms verified, {} without a pin",
        unpinned.len()
    );
    Ok(())
}

/// Fetch the official blank bytes from the form's recorded `origin_url`.
/// The URL is registry data, never command input, so failures carry the
/// response status rather than echoing parsed CLI values.
async fn fetch_official_blank(form: &forms::FormMeta) -> anyhow::Result<Vec<u8>> {
    let response = reqwest::get(form.origin_url).await.map_err(|error| {
        anyhow::anyhow!(
            "`{}`: fetch {}: {error} — verify against a local copy with \
             `--sources <dir>` or record its archive pin",
            form.code,
            form.origin_url
        )
    })?;
    let status = response.status();
    anyhow::ensure!(
        status.is_success(),
        "`{}`: fetch {} returned {status}",
        form.code,
        form.origin_url
    );
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = response.bytes().await?.to_vec();
    anyhow::ensure!(
        content_type.contains("pdf") || bytes.starts_with(b"%PDF"),
        "`{}`: fetch {} returned non-PDF content",
        form.code,
        form.origin_url
    );
    Ok(bytes)
}

/// Load the `<code>.fields.toml` map beside a form's blank — the
/// transient re-author input, read from the working tree (not compiled
/// in: no form fills through a map, so the map lives only until the
/// blank is re-authored). A missing file means the form is already
/// re-authored, or was never mapped.
fn load_reauthor_map(root: &Path, object_path: &str) -> anyhow::Result<forms::FieldMap> {
    let map_path = root
        .join("templates")
        .join("notations")
        .join(object_path)
        .with_extension("fields.toml");
    let raw = std::fs::read_to_string(&map_path).map_err(|_| {
        anyhow::anyhow!(
            "no `.fields.toml` at {} — its judgment layer is the transform's input, so a \
             form without one is already re-authored (or never mapped)",
            map_path.display()
        )
    })?;
    Ok(forms::parse_field_map(&raw)?)
}

/// The pure transform core of `run_reauthor`: strip a static XFA packet
/// when present, plan from the blank's own `/T` names and questionnaire
/// states, then apply the pdf-side field-layer transformation.
/// Byte-deterministic — same inputs, same bytes — so the `.sha256` pin
/// is reproducible from the original blank
/// (`reauthoring_the_same_input_twice_is_byte_identical` pins this).
fn reauthor_bytes(
    map: &forms::FieldMap,
    blank: &[u8],
    states: &[String],
) -> anyhow::Result<Vec<u8>> {
    let blank = pdf::strip_static_xfa(blank)?;
    let names = pdf::field_names(&blank)?;
    let plan = forms::reauthor::plan(map, &names, states)?;
    let spec = pdf::ReauthorSpec {
        renames: plan.renames,
        radios: plan
            .radios
            .into_iter()
            .map(|(name, members)| pdf::RadioMergeSpec {
                name,
                members: members
                    .into_iter()
                    .map(|member| pdf::RadioMergeMember {
                        field: member.field,
                        source_export: member.source_export,
                        final_export: member.final_export,
                    })
                    .collect(),
            })
            .collect(),
        literals: plan.literals,
    };
    let lines = forms::reauthor::first_page_signing_lines(&map.form_code);
    let signed = pdf::acroform::with_signing_lines(pdf::reauthor(&blank, &spec)?, lines)?;
    Ok(signed)
}

/// The sibling notation's declared questionnaire states — the resolution
/// target for every `.fields.toml` question reference (the same read the
/// `question_code_contract` guard performs).
fn questionnaire_states(root: &Path, object_path: &str) -> anyhow::Result<Vec<String>> {
    #[derive(serde::Deserialize)]
    struct Notation {
        questionnaire: std::collections::BTreeMap<String, serde_yaml::Value>,
    }
    let md = root
        .join("templates")
        .join("notations")
        .join(object_path.replace(".pdf", ".md"));
    let contents = std::fs::read_to_string(&md)
        .map_err(|e| anyhow::anyhow!("read notation {}: {e}", md.display()))?;
    let fm = contents
        .strip_prefix("---\n")
        .and_then(|rest| rest.find("\n---").map(|end| &rest[..end]))
        .ok_or_else(|| anyhow::anyhow!("{}: no `---` frontmatter block", md.display()))?;
    let notation: Notation = serde_yaml::from_str(fm)
        .map_err(|e| anyhow::anyhow!("{}: parse frontmatter: {e}", md.display()))?;
    Ok(notation
        .questionnaire
        .into_keys()
        .filter(|s| s != "BEGIN" && s != "END")
        .collect())
}

/// The assets-lane env lookup for the `forms` subcommands: a `--bucket`
/// flag overrides `NAVIGATOR_ASSETS_BUCKET`; every other key defers to
/// `get` (the process environment in production, an injected map in
/// tests). Feeds [`cloud::assets_from_lookup`], which requires the
/// backend (`NAVIGATOR_STORAGE_BACKEND`) and resolves the lane's own
/// bucket fallback exactly as `web` does.
fn assets_lookup(
    bucket: Option<&str>,
    get: &dyn Fn(&str) -> Option<String>,
    key: &str,
) -> Option<String> {
    if key == "NAVIGATOR_ASSETS_BUCKET" {
        if let Some(b) = bucket.map(str::trim).filter(|b| !b.is_empty()) {
            return Some(b.to_string());
        }
    }
    get(key)
}

/// Whether a `--bucket` override was supplied against a backend that has
/// no notion of named buckets. `--bucket` names an object-store bucket,
/// but the `fs` backend writes to a local root, so the pairing is a
/// contradiction the `forms` commands refuse rather than silently write to
/// `./var/storage`. `backend` is the raw `NAVIGATOR_STORAGE_BACKEND` value;
/// an unset one is not this function's business — `cloud`'s selector fails
/// closed on it and names the variable itself.
fn bucket_without_object_store(bucket: Option<&str>, backend: Option<String>) -> bool {
    bucket.is_some() && backend.is_some_and(|b| b == "fs")
}

/// Shared storage + runtime scaffolding for the `forms` subcommands. The
/// handle is backend-agnostic — GCS in prod, S3/`SeaweedFS` in the local KIND
/// deps, `fs` in tests — so `forms sync` vendors to whatever object store
/// the deps actually run, not GCS alone.
fn with_assets_storage<F, Fut>(what: &str, bucket: Option<&str>, run: F) -> ExitCode
where
    F: FnOnce(Arc<dyn StorageService>) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<()>>,
{
    with_assets_storage_from(what, bucket, crate::process_env, run)
}

/// [`with_assets_storage`] over an injected env lookup — the process
/// environment in production, a fixed map in tests.
fn with_assets_storage_from<E, F, Fut>(what: &str, bucket: Option<&str>, env: E, run: F) -> ExitCode
where
    E: Fn(&str) -> Option<String>,
    F: FnOnce(Arc<dyn StorageService>) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<()>>,
{
    let started = tokio::runtime::Runtime::new().context("tokio runtime");
    let outcome = started.and_then(|runtime| {
        runtime.block_on(async {
            let storage = open_assets(bucket, &env).await?;
            run(storage).await
        })
    });
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("navigator: {what}: {e:#}");
            ExitCode::from(2)
        }
    }
}

async fn open_assets(
    bucket: Option<&str>,
    env: &dyn Fn(&str) -> Option<String>,
) -> anyhow::Result<Arc<dyn StorageService>> {
    // A `--bucket` names an object-store bucket, but the `fs` backend
    // writes to a local root and ignores bucket names — so honoring the
    // flag against `fs` would silently write to `./var/storage` and
    // report success while the intended remote bucket stays untouched.
    // Refuse that contradiction loudly. An unset backend needs no guard
    // here: `assets_from_lookup` below rejects it by name.
    anyhow::ensure!(
        !bucket_without_object_store(bucket, env("NAVIGATOR_STORAGE_BACKEND")),
        "--bucket names an object store, but NAVIGATOR_STORAGE_BACKEND is `fs` (which writes to \
         a local root, not a named bucket) — set it to `gcs` or `s3`"
    );
    cloud::assets_from_lookup(|key| assets_lookup(bucket, env, key))
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "open assets storage: {e} — pass --bucket or set NAVIGATOR_ASSETS_BUCKET \
                 (or NAVIGATOR_STORAGE_BUCKET)"
            )
        })
}

/// The tracked `.fields` manifest for a re-authored form: the sibling
/// file beside the working-copy path when readable (it wins for the
/// same reason the pin file does), else the manifest compiled into
/// `forms`. `None` for a form that still fills through a
/// `.fields.toml`.
fn tracked_manifest(item: &SyncItem) -> Option<Vec<String>> {
    match std::fs::read_to_string(item.local_blank.with_extension("fields")) {
        Ok(raw) => Some(
            raw.lines()
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect(),
        ),
        Err(_) => {
            forms::manifest(&item.code).map(|names| names.into_iter().map(str::to_string).collect())
        }
    }
}

/// For a re-authored form, the blank's own `/T` names must equal the
/// tracked `.fields` manifest — the fill path resolves fields from the
/// manifest, so a divergence (bytes regressed to a pre-re-author blank,
/// a coordinated re-vendor that forgot the manifest, a hand-corrupted
/// manifest line) means names that silently never fill. The pin alone
/// cannot catch the cases where it was rewritten alongside the bytes.
/// Both sides compare sorted: the manifest is a name set, so line order
/// carries no meaning.
fn verify_manifest(item: &SyncItem, bytes: &[u8]) -> anyhow::Result<()> {
    let Some(mut tracked) = tracked_manifest(item) else {
        return Ok(());
    };
    tracked.sort();
    let mut derived = pdf::field_names(bytes)?;
    derived.sort();
    if derived != tracked {
        let missing: Vec<&String> = tracked.iter().filter(|n| !derived.contains(n)).collect();
        let unexpected: Vec<&String> = derived.iter().filter(|n| !tracked.contains(n)).collect();
        anyhow::bail!(
            "{}: the blank's own `/T` names diverge from the tracked `.fields` manifest \
             ({} in the bytes vs {} tracked; first missing from the bytes: {:?}; first \
             absent from the manifest: {:?}) — re-run `hudson forms re-author {}` so \
             the manifest mirrors the exact bytes",
            item.code,
            derived.len(),
            tracked.len(),
            missing.iter().take(5).collect::<Vec<_>>(),
            unexpected.iter().take(5).collect::<Vec<_>>(),
            item.code,
        );
    }
    Ok(())
}

/// Sync one form. With a local working copy: upload when the bucket
/// bytes differ (or are absent) and rewrite the pin file when it does
/// not match the working copy. Without one: pull + verify against the
/// pin, erroring loudly on a missing object or a mismatch. In both
/// directions a re-authored form's bytes must also match its tracked
/// `.fields` manifest ([`verify_manifest`]).
async fn sync_one(storage: &dyn StorageService, item: &SyncItem) -> anyhow::Result<SyncOutcome> {
    if item.local_blank.is_file() {
        let bytes = std::fs::read(&item.local_blank)?;
        verify_manifest(item, &bytes)?;
        let digest = forms::sha256_hex(&bytes);
        let bucket_matches = match storage.get(&item.object_path).await {
            Ok(existing) => forms::sha256_hex(&existing.bytes) == digest,
            Err(cloud::StorageError::NotFound(_)) => false,
            Err(e) => return Err(e.into()),
        };
        if !bucket_matches {
            storage
                .put_cached(
                    &item.object_path,
                    &bytes,
                    "application/pdf",
                    FORM_CACHE_CONTROL,
                )
                .await?;
        }
        let pin_on_disk = std::fs::read_to_string(&item.pin_file)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let pin_rewritten = pin_on_disk != digest;
        if pin_rewritten {
            std::fs::write(&item.pin_file, format!("{digest}\n"))?;
        }
        return Ok(SyncOutcome::Vendored { pin_rewritten });
    }

    // No working copy: verify the bucket against the pin.
    let pinned = std::fs::read_to_string(&item.pin_file)
        .map_or_else(|_| item.pinned.clone(), |s| s.trim().to_string());
    let blank = storage.get(&item.object_path).await.map_err(|e| {
        anyhow::anyhow!(
            "{}: no working copy at {} and the bucket pull failed: {e} — \
             download the blank from the form's origin_url and re-run",
            item.code,
            item.local_blank.display()
        )
    })?;
    forms::verify_sha256(&pinned, &blank.bytes).map_err(|e| {
        anyhow::anyhow!(
            "{}: bucket object `{}` fails its pin: {e} — the blank was \
             re-vendored without updating {}; the fill path will refuse it",
            item.code,
            item.object_path,
            item.pin_file.display()
        )
    })?;
    verify_manifest(item, &blank.bytes)?;
    Ok(SyncOutcome::Verified)
}

#[cfg(test)]
mod tests {
    use super::{
        assets_lookup, bucket_without_object_store, fetch_official_blank, field_listing,
        items_from_registry, load_reauthor_map, print_fields, questionnaire_states, reauthor,
        reauthor_bytes, reauthor_source, run_fields, run_reauthor, run_sync, run_verify_source,
        stamp_last_downloaded, sync_all, sync_one, tracked_manifest, verify_source_all,
        with_assets_storage_from, workspace_root, SyncItem, SyncOutcome,
    };
    use cloud::StorageService;
    use std::cell::Cell;
    use std::process::ExitCode;
    use std::sync::Arc;

    fn with_static_xfa(blank: &[u8]) -> Vec<u8> {
        let mut doc = lopdf::Document::load_mem(blank).expect("fixture parses");
        let root = doc
            .trailer
            .get(b"Root")
            .expect("root")
            .as_reference()
            .expect("root reference");
        let acroform_id = doc
            .get_object(root)
            .expect("catalog")
            .as_dict()
            .expect("catalog dict")
            .get(b"AcroForm")
            .expect("acroform")
            .as_reference()
            .expect("acroform reference");
        if let Some(lopdf::Object::Dictionary(acroform)) = doc.objects.get_mut(&acroform_id) {
            acroform.set("XFA", lopdf::Object::Array(vec![]));
        }
        let mut out = Vec::new();
        doc.save_to(&mut out).expect("save static XFA fixture");
        out
    }

    #[test]
    fn reauthoring_the_same_input_twice_is_byte_identical() {
        // The `.sha256` pin is whatever bytes a re-author run produced,
        // so the transform must be reproducible from the original blank
        // — proven live on 2026-07-03 (two independent runs regenerated
        // the committed LLC pin exactly); this pins it in CI across
        // every primitive the transform composes: rename, multi-widget
        // merge, radio merge, pre-printed literal, unmapped namespace.
        let blank = with_static_xfa(&pdf::blank_acroform_with(&[
            pdf::FieldSpec::Text {
                name: "1 Name of Entity".into(),
            },
            pdf::FieldSpec::Text {
                name: "Name3".into(),
            },
            pdf::FieldSpec::Text {
                name: "organizer name".into(),
            },
            pdf::FieldSpec::Checkbox {
                name: "managers_a".into(),
                on_state: "managers".into(),
            },
            pdf::FieldSpec::Checkbox {
                name: "managers_b".into(),
                on_state: "members".into(),
            },
            pdf::FieldSpec::Text {
                name: "formation_1".into(),
            },
            pdf::FieldSpec::Text {
                name: "City".into(),
            },
        ]));
        let map: forms::FieldMap = toml::from_str(
            r#"
            form_code = "nv__test"
            [[field]]
            name = "formation_1"
            literal = "NRS 86"
            [[field]]
            name = "1 Name of Entity"
            question = "entity__company.name"
            [[field]]
            name = "managers_a"
            question = "management_structure"
            checked_when = "managers"
            on_state = "managers"
            [[field]]
            name = "managers_b"
            question = "management_structure"
            checked_when = "members"
            on_state = "members"
            [[field]]
            name = "Name3"
            question = "managing_members"
            row = 0
            part = "name"
            [[field]]
            name = "organizer name"
            question = "managing_members"
            row = 0
            part = "name"
            "#,
        )
        .expect("fixture map parses");
        let states: Vec<String> = [
            "entity__company",
            "custom_single_choice__management_structure",
            "people__managing_members",
        ]
        .iter()
        .map(ToString::to_string)
        .collect();

        let first = reauthor_bytes(&map, &blank, &states).expect("first run");
        let second = reauthor_bytes(&map, &blank, &states).expect("second run");
        assert_eq!(
            forms::sha256_hex(&first),
            forms::sha256_hex(&second),
            "the transform must be byte-deterministic: the committed pin is reproducible"
        );
        // The derived manifest — what `run_reauthor` writes as the
        // tracked `.fields` — is identical too.
        let mut manifest = pdf::field_names(&first).expect("first manifest");
        manifest.sort();
        let mut again = pdf::field_names(&second).expect("second manifest");
        again.sort();
        assert_eq!(manifest, again);
        assert!(
            manifest.contains(&"unmapped__City".to_string()),
            "{manifest:?}"
        );
    }

    #[test]
    fn assets_lookup_prefers_flag_then_defers_to_env() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                vars.iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| (*v).to_string())
            }
        };
        // --bucket wins over the env value for the bucket key.
        let get = env(&[("NAVIGATOR_ASSETS_BUCKET", "assets-bucket")]);
        assert_eq!(
            assets_lookup(Some("flag-bucket"), &get, "NAVIGATOR_ASSETS_BUCKET"),
            Some("flag-bucket".to_string())
        );
        // A blank flag is not a bucket — fall through to the env value so
        // `cloud::assets_from_lookup` can still find (or miss) it.
        assert_eq!(
            assets_lookup(Some("  "), &get, "NAVIGATOR_ASSETS_BUCKET"),
            Some("assets-bucket".to_string())
        );
        // No flag: defer to the env for every key, including the backend
        // selector, so the resolved store matches whatever the deps run.
        let get = env(&[
            ("NAVIGATOR_ASSETS_BUCKET", "assets-bucket"),
            ("NAVIGATOR_STORAGE_BACKEND", "s3"),
        ]);
        assert_eq!(
            assets_lookup(None, &get, "NAVIGATOR_ASSETS_BUCKET"),
            Some("assets-bucket".to_string())
        );
        assert_eq!(
            assets_lookup(None, &get, "NAVIGATOR_STORAGE_BACKEND"),
            Some("s3".to_string())
        );
    }

    #[test]
    fn a_bucket_override_against_the_fs_backend_is_a_refused_contradiction() {
        // `--bucket` on an object store (gcs/s3) is honored.
        assert!(!bucket_without_object_store(
            Some("some-bucket"),
            Some("gcs".to_string())
        ));
        assert!(!bucket_without_object_store(
            Some("some-bucket"),
            Some("s3".to_string())
        ));
        // `--bucket` against an explicit `fs` would silently write to a local
        // root instead of the named bucket, so it is refused.
        assert!(bucket_without_object_store(
            Some("some-bucket"),
            Some("fs".to_string())
        ));
        // An unset or empty selector is not this guard's job — `cloud`'s
        // selector fails closed on it and names the variable (#618), which is
        // a better message than a `--bucket` complaint.
        assert!(!bucket_without_object_store(Some("some-bucket"), None));
        assert!(!bucket_without_object_store(
            Some("some-bucket"),
            Some(String::new())
        ));
        // No `--bucket`: the resolved backend stands, whatever it is.
        assert!(!bucket_without_object_store(None, None));
        assert!(!bucket_without_object_store(None, Some("fs".to_string())));
    }

    fn item(dir: &std::path::Path, with_blank: Option<&[u8]>, pinned: &str) -> SyncItem {
        let local_blank = dir.join("nv__test.pdf");
        if let Some(bytes) = with_blank {
            std::fs::write(&local_blank, bytes).unwrap();
        }
        SyncItem {
            code: "nv__test".into(),
            object_path: "forms/united_states/nevada/state/nv__test.pdf".into(),
            local_blank,
            pin_file: dir.join("nv__test.sha256"),
            pinned: pinned.into(),
        }
    }

    async fn fs_storage(tag: &str) -> cloud::FsStorage {
        cloud::FsStorage::new(std::env::temp_dir().join(format!(
            "navigator-forms-sync-{tag}-{}",
            uuid::Uuid::new_v4()
        )))
        .await
        .expect("temp FsStorage")
    }

    fn temp_repo(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "navigator-forms-sync-repo-{tag}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn a_working_copy_uploads_and_writes_the_pin_then_reverifies() {
        let storage = fs_storage("vendor").await;
        let dir = temp_repo("vendor");
        let blank = b"%PDF-1.5 working copy";
        let it = item(&dir, Some(blank), "");

        // First run vendors: uploads + writes the pin file.
        let outcome = sync_one(&storage, &it).await.unwrap();
        assert_eq!(
            outcome,
            SyncOutcome::Vendored {
                pin_rewritten: true
            }
        );
        let pin = std::fs::read_to_string(&it.pin_file).unwrap();
        assert_eq!(pin.trim(), forms::sha256_hex(blank));
        assert!(storage.exists(&it.object_path).await.unwrap());

        // Second run with the working copy still present: idempotent
        // (bucket bytes match, pin unchanged).
        let outcome = sync_one(&storage, &it).await.unwrap();
        assert_eq!(
            outcome,
            SyncOutcome::Vendored {
                pin_rewritten: false
            }
        );

        // Remove the working copy: the bucket verifies against the pin
        // file the first run wrote.
        std::fs::remove_file(&it.local_blank).unwrap();
        let outcome = sync_one(&storage, &it).await.unwrap();
        assert_eq!(outcome, SyncOutcome::Verified);
    }

    #[tokio::test]
    async fn a_missing_bucket_object_without_a_working_copy_fails_loudly() {
        let storage = fs_storage("missing").await;
        let dir = temp_repo("missing");
        let it = item(&dir, None, &forms::sha256_hex(b"whatever"));
        let err = sync_one(&storage, &it).await.unwrap_err();
        assert!(err.to_string().contains("no working copy"), "{err:#}");
    }

    #[tokio::test]
    async fn every_registered_production_form_requires_an_obtainable_pinned_blank() {
        // This is intentionally the real registry rather than `item()`'s
        // synthetic form. A registry entry is a production promise: without
        // a local working copy, sync must fail on both a missing object and
        // any object whose bytes do not match the committed pin.
        let storage = fs_storage("registered-production-forms").await;
        let dir = temp_repo("registered-production-forms");

        for form in forms::registry().expect("registry loads") {
            let it = SyncItem {
                code: form.code.to_string(),
                object_path: form.object_path.to_string(),
                local_blank: dir.join(format!("{}.pdf", form.code)),
                pin_file: dir.join(format!("{}.sha256", form.code)),
                pinned: form.pinned_sha256().to_string(),
            };

            let missing = sync_one(&storage, &it).await.unwrap_err();
            assert!(
                missing.to_string().contains(form.code),
                "missing registered blank must name {}: {missing:#}",
                form.code
            );

            storage
                .put(
                    &it.object_path,
                    b"not the committed blank",
                    "application/pdf",
                )
                .await
                .unwrap();
            let mismatched = sync_one(&storage, &it).await.unwrap_err();
            assert!(
                mismatched.to_string().contains("fails its pin"),
                "mismatched registered blank must fail its pin: {mismatched:#}"
            );
        }
    }

    #[tokio::test]
    async fn a_bucket_object_diverging_from_its_manifest_fails_verify_loudly() {
        // Pin verification alone cannot catch a coordinated re-vendor
        // that re-pinned pre-re-author bytes, or a hand-corrupted
        // manifest line — both leave `/T` names the fill path resolves
        // that the bytes do not carry.
        let storage = fs_storage("manifest-mismatch").await;
        let dir = temp_repo("manifest-mismatch");
        let blank = pdf::blank_acroform(&["entity__company.name", "unmapped__City"]);
        let it = item(&dir, None, &forms::sha256_hex(&blank));
        std::fs::write(
            it.local_blank.with_extension("fields"),
            "entity__company.name\nunmapped__Ghost\n",
        )
        .unwrap();
        storage
            .put(&it.object_path, &blank, "application/pdf")
            .await
            .unwrap();
        let err = sync_one(&storage, &it).await.unwrap_err();
        assert!(err.to_string().contains("manifest"), "{err:#}");
    }

    #[tokio::test]
    async fn a_bucket_object_matching_pin_and_manifest_verifies() {
        let storage = fs_storage("manifest-match").await;
        let dir = temp_repo("manifest-match");
        let blank = pdf::blank_acroform(&["entity__company.name", "unmapped__City"]);
        let it = item(&dir, None, &forms::sha256_hex(&blank));
        std::fs::write(
            it.local_blank.with_extension("fields"),
            "entity__company.name\nunmapped__City\n",
        )
        .unwrap();
        storage
            .put(&it.object_path, &blank, "application/pdf")
            .await
            .unwrap();
        let outcome = sync_one(&storage, &it).await.unwrap();
        assert_eq!(outcome, SyncOutcome::Verified);
    }

    #[tokio::test]
    async fn a_manifest_with_the_same_names_in_another_order_still_verifies() {
        // The fill path consumes the manifest as a name set; line order
        // carries no meaning, so a reordered-but-equal manifest must not
        // read as divergence.
        let storage = fs_storage("manifest-order").await;
        let dir = temp_repo("manifest-order");
        let blank = pdf::blank_acroform(&["entity__company.name", "unmapped__City"]);
        let it = item(&dir, None, &forms::sha256_hex(&blank));
        std::fs::write(
            it.local_blank.with_extension("fields"),
            "unmapped__City\nentity__company.name\n",
        )
        .unwrap();
        storage
            .put(&it.object_path, &blank, "application/pdf")
            .await
            .unwrap();
        let outcome = sync_one(&storage, &it).await.unwrap();
        assert_eq!(outcome, SyncOutcome::Verified);
    }

    #[tokio::test]
    async fn a_working_copy_diverging_from_its_manifest_is_refused_before_upload() {
        // The 2026-07-03 regression entered exactly here: a bulk
        // re-stage dropped the original (pre-re-author) blank at the
        // working-copy path while the tracked manifest still described
        // the re-authored layer.
        let storage = fs_storage("manifest-vendor").await;
        let dir = temp_repo("manifest-vendor");
        let blank = pdf::blank_acroform(&["1 Name of Entity"]);
        let it = item(&dir, Some(&blank), "");
        std::fs::write(
            it.local_blank.with_extension("fields"),
            "entity__company.name\n",
        )
        .unwrap();
        let err = sync_one(&storage, &it).await.unwrap_err();
        assert!(err.to_string().contains("manifest"), "{err:#}");
        assert!(
            !storage.exists(&it.object_path).await.unwrap(),
            "diverging bytes must never reach the bucket"
        );
        assert!(!it.pin_file.exists(), "and must never be pinned");
    }

    #[tokio::test]
    async fn a_pin_mismatch_fails_loudly_instead_of_repinning() {
        let storage = fs_storage("mismatch").await;
        let dir = temp_repo("mismatch");
        let it = item(&dir, None, &forms::sha256_hex(b"the pinned blank"));
        storage
            .put(&it.object_path, b"silently re-vendored", "application/pdf")
            .await
            .unwrap();
        let err = sync_one(&storage, &it).await.unwrap_err();
        assert!(err.to_string().contains("fails its pin"), "{err:#}");
        assert!(
            !it.pin_file.exists(),
            "verify-only mode must never rewrite the pin"
        );
    }

    #[test]
    fn load_reauthor_map_reads_and_parses_the_sibling_fields_toml() {
        let root = tempfile::tempdir().unwrap();
        let object_path = "forms/nv/state/x.pdf";
        let map_path = root
            .path()
            .join("templates")
            .join("notations")
            .join(object_path)
            .with_extension("fields.toml");
        std::fs::create_dir_all(map_path.parent().unwrap()).unwrap();
        std::fs::write(
            &map_path,
            "form_code = \"x\"\n[[field]]\nname = \"formation\"\nliteral = \"NRS 88A\"\n",
        )
        .unwrap();

        let map = load_reauthor_map(root.path(), object_path).expect("map loads");
        assert_eq!(map.form_code, "x");
        assert_eq!(map.field.len(), 1);
    }

    #[test]
    fn load_reauthor_map_missing_file_reports_already_reauthored() {
        let root = tempfile::tempdir().unwrap();
        let err = load_reauthor_map(root.path(), "forms/nv/state/x.pdf").unwrap_err();
        assert!(err.to_string().contains("already re-authored"), "{err:#}");
    }

    /// The working-copy path of a registry form under `root`.
    fn working_copy(root: &std::path::Path, object_path: &str) -> std::path::PathBuf {
        root.join("templates").join("notations").join(object_path)
    }

    #[test]
    fn registry_items_resolve_working_copies_and_pins_under_the_checkout() {
        let root = std::path::Path::new("/checkout");
        let items = items_from_registry(root).expect("registry loads");
        let registry = forms::registry().expect("registry loads");
        assert_eq!(items.len(), registry.len());
        for (item, form) in items.iter().zip(&registry) {
            assert_eq!(item.code, form.code);
            assert_eq!(item.object_path, form.object_path);
            assert_eq!(item.local_blank, working_copy(root, form.object_path));
            assert_eq!(item.pin_file, item.local_blank.with_extension("sha256"));
            assert_eq!(item.pinned, form.pinned_sha256());
        }
    }

    #[test]
    fn the_workspace_root_is_the_ancestor_carrying_the_forms_directory() {
        // Tests run from inside the checkout, so the walk finds its root.
        let root = workspace_root().expect("tests run inside the checkout");
        assert!(root.join("templates/notations/forms").is_dir());
    }

    #[test]
    fn questionnaire_states_drop_the_begin_and_end_sentinels() {
        let root = tempfile::tempdir().unwrap();
        let md = working_copy(root.path(), "forms/nv/state/x.md");
        std::fs::create_dir_all(md.parent().unwrap()).unwrap();
        std::fs::write(
            &md,
            "---\ntitle: X\nquestionnaire:\n  BEGIN: {}\n  entity__company: {}\n  \
             people__managing_members: {}\n  END: {}\n---\nBody\n",
        )
        .unwrap();
        let states = questionnaire_states(root.path(), "forms/nv/state/x.pdf").unwrap();
        assert_eq!(states, ["entity__company", "people__managing_members"]);
    }

    #[test]
    fn questionnaire_states_refuse_a_missing_or_frontmatterless_notation() {
        let root = tempfile::tempdir().unwrap();
        let missing = questionnaire_states(root.path(), "forms/nv/state/x.pdf").unwrap_err();
        assert!(missing.to_string().contains("read notation"), "{missing:#}");

        let md = working_copy(root.path(), "forms/nv/state/x.md");
        std::fs::create_dir_all(md.parent().unwrap()).unwrap();
        std::fs::write(&md, "no frontmatter here\n").unwrap();
        let bare = questionnaire_states(root.path(), "forms/nv/state/x.pdf").unwrap_err();
        assert!(bare.to_string().contains("frontmatter block"), "{bare:#}");

        std::fs::write(&md, "---\ntitle: X\n---\nBody\n").unwrap();
        let unparsed = questionnaire_states(root.path(), "forms/nv/state/x.pdf").unwrap_err();
        assert!(
            unparsed.to_string().contains("parse frontmatter"),
            "{unparsed:#}"
        );
    }

    #[test]
    fn a_form_without_a_sibling_manifest_falls_back_to_the_compiled_one() {
        let dir = tempfile::tempdir().unwrap();
        let synthetic = item(dir.path(), None, "");
        assert_eq!(
            tracked_manifest(&synthetic),
            None,
            "an unregistered form has no compiled manifest"
        );
        std::fs::write(synthetic.local_blank.with_extension("fields"), "a\n\nb\n").unwrap();
        assert_eq!(
            tracked_manifest(&synthetic),
            Some(vec!["a".to_string(), "b".to_string()]),
            "the sibling file wins and blank lines are not names"
        );
    }

    #[tokio::test]
    async fn sync_all_vendors_every_working_copy_then_verifies_without_them() {
        let storage = fs_storage("sync-all").await;
        let root = tempfile::tempdir().unwrap();
        let blank = pdf::blank_acroform(&["entity__company.name"]);
        let items = items_from_registry(root.path()).unwrap();
        for it in &items {
            std::fs::create_dir_all(it.local_blank.parent().unwrap()).unwrap();
            std::fs::write(&it.local_blank, &blank).unwrap();
            std::fs::write(
                it.local_blank.with_extension("fields"),
                "entity__company.name\n",
            )
            .unwrap();
        }

        sync_all(&storage, root.path(), &[], None)
            .await
            .expect("first run vendors");
        for it in &items {
            assert!(
                storage.exists(&it.object_path).await.unwrap(),
                "{}",
                it.code
            );
            assert_eq!(
                std::fs::read_to_string(&it.pin_file).unwrap().trim(),
                forms::sha256_hex(&blank)
            );
        }
        // Idempotent with the working copies still present.
        sync_all(&storage, root.path(), &[], None)
            .await
            .expect("second run is a no-op");

        // Without the working copies every bucket object verifies against
        // the pin file the first run wrote.
        for it in &items {
            std::fs::remove_file(&it.local_blank).unwrap();
        }
        sync_all(&storage, root.path(), &[], None)
            .await
            .expect("bucket objects verify against their rewritten pins");
    }

    #[tokio::test]
    async fn sync_all_stops_at_the_first_form_whose_blank_is_missing() {
        let storage = fs_storage("sync-all-missing").await;
        let root = tempfile::tempdir().unwrap();
        let err = sync_all(&storage, root.path(), &[], None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no working copy"), "{err:#}");
    }

    #[test]
    fn sync_stamps_when_the_official_blank_was_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        let card = dir.path().join("x.md");
        std::fs::write(
            &card,
            "---\ntitle: X\norigin_url: https://courts.ca.gov/x.pdf\nform: x\n---\n\nBody\n",
        )
        .unwrap();
        let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().to_utc();
        stamp_last_downloaded(&card, at("2026-12-21T22:00:00Z")).unwrap();
        stamp_last_downloaded(&card, at("2026-12-22T08:30:00Z")).unwrap();
        assert_eq!(
            std::fs::read_to_string(&card).unwrap(),
            "---\ntitle: X\norigin_url: https://courts.ca.gov/x.pdf\n\
             last_downloaded_at: 2026-12-22T08:30:00Z\nform: x\n---\n\nBody\n"
        );
        std::fs::write(&card, "---\ntitle: X\n---\n").unwrap();
        assert!(stamp_last_downloaded(&card, at("2026-12-21T22:00:00Z")).is_err());
        assert!(
            stamp_last_downloaded(&dir.path().join("none.md"), at("2026-12-21T22:00:00Z")).is_ok()
        );
    }

    #[test]
    fn positions_table_places_each_answer_and_leaves_out_unmapped_fields() {
        let flat = pdf::blank_acroform(&[]);
        let placed = |name: &str, rect: [f32; 4]| pdf::acroform::PositionedField {
            name: name.into(),
            page: 1,
            rect,
            checkbox: false,
        };
        let blank = pdf::acroform::with_positioned_fields(
            &flat,
            &[
                placed("person__client.name", [72.0, 700.0, 300.0, 714.0]),
                placed("unmapped__judge_signature", [72.0, 100.0, 300.0, 114.0]),
            ],
        )
        .unwrap();
        assert_eq!(
            field_listing(&blank, true).unwrap(),
            "| Answer | Page | x | y |\n| --- | --- | --- | --- |\n\
             | `person__client.name` | 1 | 72 | 700 |\n"
        );
        assert_eq!(
            field_listing(&blank, false).unwrap(),
            "person__client.name\nunmapped__judge_signature\n"
        );
        assert!(field_listing(b"not a PDF", false).is_err());
    }

    #[tokio::test]
    async fn fields_refuses_unknown_codes_missing_blanks_and_pin_mismatches() {
        let storage = fs_storage("fields").await;
        let unknown = print_fields(&storage, "zz__not_a_form", false)
            .await
            .unwrap_err();
        assert!(
            unknown
                .to_string()
                .contains("not in the vendored forms registry"),
            "{unknown:#}"
        );

        let form = forms::registry().unwrap().remove(0);
        let missing = print_fields(&storage, form.code, false).await.unwrap_err();
        assert!(
            missing.to_string().contains("hudson forms sync"),
            "{missing:#}"
        );

        storage
            .put(form.object_path, b"not the pinned blank", "application/pdf")
            .await
            .unwrap();
        assert!(print_fields(&storage, form.code, false).await.is_err());

        let blank = pdf::blank_acroform(&["person__client.name"]);
        let pinned = forms::FormMeta {
            sha256_pin: forms::sha256_hex(&blank).leak(),
            ..form
        };
        storage
            .put(pinned.object_path, &blank, "application/pdf")
            .await
            .unwrap();
        super::print_form_fields(&storage, &pinned, false)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn reauthor_writes_the_working_copy_and_its_sorted_manifest() {
        let storage = fs_storage("reauthor").await;
        let root = tempfile::tempdir().unwrap();
        let form = forms::registry().unwrap().remove(0);
        let local_blank = working_copy(root.path(), form.object_path);
        std::fs::create_dir_all(local_blank.parent().unwrap()).unwrap();

        let blank = pdf::blank_acroform(&["1 Name of Entity", "City", "formation_1"]);
        storage
            .put(form.object_path, &blank, "application/pdf")
            .await
            .unwrap();
        // A pin file in the checkout wins over the compiled-in pin.
        std::fs::write(
            local_blank.with_extension("sha256"),
            format!("{}\n", forms::sha256_hex(&blank)),
        )
        .unwrap();
        std::fs::write(
            local_blank.with_extension("fields.toml"),
            "form_code = \"x\"\n[[field]]\nname = \"formation_1\"\nliteral = \"NRS 86\"\n\
             [[field]]\nname = \"1 Name of Entity\"\nquestion = \"entity__company.name\"\n",
        )
        .unwrap();
        std::fs::write(
            working_copy(root.path(), &form.object_path.replace(".pdf", ".md")),
            "---\nquestionnaire:\n  BEGIN: {}\n  entity__company: {}\n  END: {}\n---\n",
        )
        .unwrap();

        reauthor(&storage, root.path(), form.code)
            .await
            .expect("re-author succeeds");

        let reauthored = std::fs::read(&local_blank).expect("working copy written");
        let manifest = std::fs::read_to_string(local_blank.with_extension("fields")).unwrap();
        let mut names = pdf::field_names(&reauthored).unwrap();
        names.sort();
        assert_eq!(manifest, names.join("\n") + "\n");
        assert!(manifest.contains("entity__company.name"), "{manifest}");
        assert!(manifest.contains("unmapped__City"), "{manifest}");
    }

    #[tokio::test]
    async fn reauthor_refuses_unknown_codes_missing_maps_and_unpinned_blanks() {
        let storage = fs_storage("reauthor-refusals").await;
        let root = tempfile::tempdir().unwrap();
        let unknown = reauthor(&storage, root.path(), "zz__not_a_form")
            .await
            .unwrap_err();
        assert!(
            unknown.to_string().contains("not in the vendored"),
            "{unknown:#}"
        );

        let form = forms::registry().unwrap().remove(0);
        let no_map = reauthor(&storage, root.path(), form.code)
            .await
            .unwrap_err();
        assert!(
            no_map.to_string().contains("already re-authored"),
            "{no_map:#}"
        );

        let local_blank = working_copy(root.path(), form.object_path);
        std::fs::create_dir_all(local_blank.parent().unwrap()).unwrap();
        std::fs::write(
            local_blank.with_extension("fields.toml"),
            "form_code = \"x\"\n[[field]]\nname = \"f\"\nliteral = \"L\"\n",
        )
        .unwrap();
        let no_blank = reauthor(&storage, root.path(), form.code)
            .await
            .unwrap_err();
        assert!(
            no_blank.to_string().contains("hudson forms sync"),
            "{no_blank:#}"
        );

        storage
            .put(form.object_path, b"not the pinned blank", "application/pdf")
            .await
            .unwrap();
        assert!(reauthor(&storage, root.path(), form.code).await.is_err());
        assert!(!local_blank.exists(), "a refused blank is never written");
    }

    fn lookup(vars: &[(&str, String)]) -> impl Fn(&str) -> Option<String> {
        let vars: Vec<(String, String)> = vars
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect();
        move |key: &str| vars.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    /// A command that records that it ran.
    fn marks(
        ran: &Cell<bool>,
    ) -> impl FnOnce(Arc<dyn StorageService>) -> std::future::Ready<anyhow::Result<()>> + '_ {
        |_| {
            ran.set(true);
            std::future::ready(Ok(()))
        }
    }

    #[test]
    fn a_bucket_flag_against_the_fs_backend_never_opens_storage() {
        let env = lookup(&[("NAVIGATOR_STORAGE_BACKEND", "fs".to_string())]);
        let ran = Cell::new(false);
        let code = with_assets_storage_from("forms sync", Some("named-bucket"), env, marks(&ran));
        assert_eq!(code, ExitCode::from(2));
        assert!(
            !ran.get(),
            "the contradiction is refused before any work runs"
        );
    }

    #[test]
    fn an_unset_storage_backend_is_refused_before_any_work_runs() {
        let ran = Cell::new(false);
        let code = with_assets_storage_from("forms sync", None, lookup(&[]), marks(&ran));
        assert_eq!(code, ExitCode::from(2));
        assert!(!ran.get());
    }

    #[test]
    fn the_fs_backend_runs_the_command_and_maps_its_result_to_an_exit_code() {
        let root = tempfile::tempdir().unwrap();
        let env = || {
            lookup(&[
                ("NAVIGATOR_STORAGE_BACKEND", "fs".to_string()),
                (
                    "NAVIGATOR_STORAGE_FS_ROOT",
                    root.path().display().to_string(),
                ),
            ])
        };
        let ran = Cell::new(false);
        let code = with_assets_storage_from("forms sync", None, env(), marks(&ran));
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(ran.get(), "a configured root runs the command");
        let ok = with_assets_storage_from("forms sync", None, env(), |storage| async move {
            storage
                .put("forms/probe.pdf", b"%PDF", "application/pdf")
                .await?;
            Ok(())
        });
        assert_eq!(ok, ExitCode::SUCCESS);
        // A second command over the same lookup sees the object the first
        // one wrote: both opened the same configured root.
        let probe = |key: &'static str| {
            with_assets_storage_from("forms sync", None, env(), |storage| async move {
                anyhow::ensure!(storage.exists(key).await?, "object missing");
                Ok(())
            })
        };
        assert_eq!(probe("forms/probe.pdf"), ExitCode::SUCCESS);
        assert_eq!(probe("forms/absent.pdf"), ExitCode::from(2));
    }

    /// Stage a minimal workspace layout for `verify_source_all`: the
    /// checkout root, a form's `.fields.toml` map, its
    /// `<code>.source.sha256` pin, and — offline — a synthetic official
    /// blank. Uses a real registry form's code and object path so the
    /// walk finds the sidecars; the bytes stay synthetic (`pdf::
    /// blank_acroform_with`), so no official blank is ever checked in.
    fn stage_verify_source_fixture(
        form: &forms::FormMeta,
        names: &[&str],
    ) -> (tempfile::TempDir, Vec<u8>) {
        let root = tempfile::tempdir().unwrap();
        let blank = pdf::blank_acroform_with(
            &names
                .iter()
                .map(|name| pdf::FieldSpec::Text {
                    name: (*name).to_string(),
                })
                .collect::<Vec<_>>(),
        );
        let blank_path = root
            .path()
            .join("templates/notations")
            .join(form.object_path);
        std::fs::create_dir_all(blank_path.parent().unwrap()).unwrap();
        let stem = std::path::Path::new(form.object_path)
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".pdf"))
            .unwrap();
        let map = names
            .iter()
            .map(|name| {
                format!("[[field]]\nname = \"{name}\"\nquestion = \"entity__probe.{name}\"\n")
            })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(
            blank_path.with_file_name(format!("{stem}.fields.toml")),
            format!("form_code = \"{}\"\n\n{map}", form.code),
        )
        .unwrap();
        std::fs::write(
            blank_path.with_file_name(format!("{stem}.source.sha256")),
            format!("{}\n", forms::sha256_hex(&blank)),
        )
        .unwrap();
        (root, blank)
    }

    /// Run the async `verify_source_all` on a blocking runtime — the
    /// same way the command entry point does.
    fn verify_source(
        root: &std::path::Path,
        source_dir: Option<&std::path::Path>,
    ) -> anyhow::Result<()> {
        tokio::runtime::Runtime::new()
            .expect("tokio runtime")
            .block_on(verify_source_all(root, source_dir))
    }

    #[test]
    fn verify_source_asserts_mapped_names_on_the_synthetic_official_blank() {
        let form = forms::get("us__form_w9").unwrap().unwrap();
        let names = [
            "topmostSubform[0].Page1[0].f1_01[0]",
            "topmostSubform[0].Page1[0].f1_02[0]",
        ];
        let (root, blank) = stage_verify_source_fixture(&form, &names);
        // Offline mode: the synthetic blank staged as the "local source
        // copy" stands in for a fetched official blank.
        let sources = tempfile::tempdir().unwrap();
        std::fs::write(
            sources.path().join(format!("{}.official.pdf", form.code)),
            &blank,
        )
        .unwrap();
        verify_source(root.path(), Some(sources.path())).expect("all names verified");

        // Without a sources directory the same check reads the recorded official URL.
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let office = wiremock::MockServer::start().await;
            wiremock::Mock::given(wiremock::matchers::method("GET"))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(blank))
                .expect(1)
                .mount(&office)
                .await;
            let live = forms::FormMeta {
                origin_url: office.uri().leak(),
                ..form
            };
            super::verify_sources(root.path(), None, vec![live])
                .await
                .unwrap();
        });
    }

    #[test]
    fn verify_source_refuses_a_mapped_name_missing_from_the_blank() {
        let form = forms::get("us__form_w9").unwrap().unwrap();
        // The map carries two names; the official blank below is built
        // with only the first, and its pin matches those bytes — so the
        // refusal must come from the missing name, not the pin.
        let names = [
            "topmostSubform[0].Page1[0].f1_01[0]",
            "topmostSubform[0].Page1[0].f1_02[0]",
        ];
        let (root, _blank) = stage_verify_source_fixture(&form, names.as_slice());
        // The official blank lacks one of the mapped names: the stale-map
        // failure the check exists to catch.
        let fewer = pdf::blank_acroform_with(&[pdf::FieldSpec::Text {
            name: "topmostSubform[0].Page1[0].f1_01[0]".into(),
        }]);
        std::fs::write(
            root.path()
                .join("templates/notations")
                .join(form.object_path)
                .with_file_name(format!(
                    "{}.source.sha256",
                    std::path::Path::new(form.object_path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .and_then(|name| name.strip_suffix(".pdf"))
                        .unwrap()
                )),
            format!("{}\n", forms::sha256_hex(&fewer)),
        )
        .unwrap();
        let sources = tempfile::tempdir().unwrap();
        std::fs::write(
            sources.path().join(format!("{}.official.pdf", form.code)),
            &fewer,
        )
        .unwrap();
        let error =
            verify_source(root.path(), Some(sources.path())).expect_err("stale map refused");
        let message = format!("{error:#}");
        assert!(
            message.contains("not present on the official blank"),
            "unexpected refusal: {message}"
        );
    }

    #[test]
    fn verify_source_refuses_a_changed_official_revision() {
        let form = forms::get("us__form_w9").unwrap().unwrap();
        let names = ["topmostSubform[0].Page1[0].f1_01[0]"];
        let (root, blank) = stage_verify_source_fixture(&form, names.as_slice());
        // A republished blank the court revised: same names, different bytes.
        let revised = pdf::blank_acroform_with(&[
            pdf::FieldSpec::Text {
                name: "topmostSubform[0].Page1[0].f1_01[0]".into(),
            },
            pdf::FieldSpec::Text {
                name: "topmostSubform[0].Page1[0].revised_field[0]".into(),
            },
        ]);
        let sources = tempfile::tempdir().unwrap();
        std::fs::write(
            sources.path().join(format!("{}.official.pdf", form.code)),
            &revised,
        )
        .unwrap();
        let error = verify_source(root.path(), Some(sources.path())).expect_err("revision refused");
        let message = format!("{error:#}");
        assert!(
            message.contains("official revision changed; review before re-vendoring"),
            "unexpected refusal: {message}"
        );
        // The pinned bytes themselves still verify — the drift is in the
        // blank, not the pin.
        forms::verify_sha256(&forms::sha256_hex(&blank), &blank).unwrap();
    }

    /// Stage the official source copy of the first registry form under
    /// `root`: its bytes in `sources/`, its `.source.sha256` pin, and the
    /// sibling notation declaring `entity__company`.
    fn stage_source(
        root: &std::path::Path,
        source: &[u8],
    ) -> (forms::FormMeta, std::path::PathBuf) {
        let form = forms::registry().unwrap().remove(0);
        let local_blank = working_copy(root, form.object_path);
        std::fs::create_dir_all(local_blank.parent().unwrap()).unwrap();
        std::fs::write(
            local_blank.with_extension("source.sha256"),
            format!("{}\n", forms::sha256_hex(source)),
        )
        .unwrap();
        std::fs::write(
            working_copy(root, &form.object_path.replace(".pdf", ".md")),
            "---\nquestionnaire:\n  BEGIN: {}\n  entity__company: {}\n  END: {}\n---\n",
        )
        .unwrap();
        let path = root.join(format!("{}-official.pdf", form.code));
        std::fs::write(&path, source).unwrap();
        (form, path)
    }

    #[test]
    fn reauthoring_from_a_pinned_source_applies_the_field_map() {
        let root = tempfile::tempdir().unwrap();
        let source = pdf::blank_acroform(&["1 Name of Entity", "City"]);
        let (form, path) = stage_source(root.path(), &source);
        let local_blank = working_copy(root.path(), form.object_path);
        std::fs::write(
            local_blank.with_extension("fields.toml"),
            "form_code = \"x\"\n[[field]]\nname = \"1 Name of Entity\"\n\
             question = \"entity__company.name\"\n",
        )
        .unwrap();

        reauthor_source(root.path(), form.code, &path).expect("re-author from source");
        let manifest = std::fs::read_to_string(local_blank.with_extension("fields")).unwrap();
        assert_eq!(manifest, "entity__company.name\nunmapped__City\n");

        std::fs::write(&path, b"a different revision").unwrap();
        assert!(reauthor_source(root.path(), form.code, &path).is_err());
        let unknown = reauthor_source(root.path(), "zz__not_a_form", &path).unwrap_err();
        assert!(
            unknown.to_string().contains("not in the vendored"),
            "{unknown:#}"
        );
    }

    #[test]
    fn reauthoring_from_a_source_layout_positions_declared_fields_only() {
        let root = tempfile::tempdir().unwrap();
        let (form, path) = stage_source(root.path(), &pdf::blank_acroform(&[]));
        let local_blank = working_copy(root.path(), form.object_path);
        let layout = |code: &str, name: &str| {
            std::fs::write(
                local_blank.with_extension("layout.toml"),
                format!(
                    "form_code = \"{code}\"\n[[field]]\nname = \"{name}\"\npage = 1\n\
                     rect = [40.0, 550.0, 200.0, 570.0]\n"
                ),
            )
            .unwrap();
        };

        layout("zz__other", "entity__company.name");
        let other = reauthor_source(root.path(), form.code, &path).unwrap_err();
        assert_eq!(
            other.to_string(),
            "the layout declares a different form code"
        );

        layout(form.code, "person__client.name");
        let undeclared = reauthor_source(root.path(), form.code, &path).unwrap_err();
        assert!(
            undeclared
                .to_string()
                .contains("`person__client.name` needs a declared questionnaire state"),
            "{undeclared:#}"
        );
        assert!(!local_blank.exists(), "a refused layout writes nothing");

        layout(form.code, "entity__company.name");
        reauthor_source(root.path(), form.code, &path).expect("positioned re-author");
        let reauthored = std::fs::read(&local_blank).unwrap();
        assert_eq!(
            pdf::field_names(&reauthored).unwrap(),
            ["entity__company.name"]
        );
    }

    #[tokio::test]
    async fn sync_refuses_an_official_source_that_fails_its_pin_before_any_upload() {
        let storage = fs_storage("sync-sources").await;
        let root = tempfile::tempdir().unwrap();
        let (form, path) = stage_source(root.path(), &pdf::blank_acroform(&["City"]));
        let sources = path.parent().unwrap();
        let selected = [form.code.to_string()];

        let unknown = sync_all(
            &storage,
            root.path(),
            &["zz__not_a_form".into()],
            Some(sources),
        )
        .await
        .unwrap_err();
        assert_eq!(unknown.to_string(), "unknown form code `zz__not_a_form`");

        std::fs::write(&path, b"a different revision").unwrap();
        let error = sync_all(&storage, root.path(), &selected, Some(sources))
            .await
            .unwrap_err();
        assert!(
            error.to_string().starts_with(&format!(
                "official revision for `{}` failed its source pin",
                form.code
            )),
            "{error:#}"
        );
        assert!(!storage.exists(form.object_path).await.unwrap());

        // A source that meets its pin is stamped on the form's card, which must name its origin.
        std::fs::write(&path, pdf::blank_acroform(&["City"])).unwrap();
        let unstamped = sync_all(&storage, root.path(), &selected, Some(sources))
            .await
            .unwrap_err();
        assert!(
            unstamped.to_string().ends_with("declares no `origin_url:`"),
            "{unstamped:#}"
        );
        assert!(!storage.exists(form.object_path).await.unwrap());
    }

    #[tokio::test]
    async fn an_official_blank_fetch_requires_a_successful_pdf_response() {
        use wiremock::{matchers, Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let blank = pdf::blank_acroform(&["City"]);
        Mock::given(matchers::path("/typed.pdf"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(b"bytes".to_vec(), "application/pdf"),
            )
            .mount(&server)
            .await;
        Mock::given(matchers::path("/sniffed"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(blank.clone(), "application/octet-stream"),
            )
            .mount(&server)
            .await;
        Mock::given(matchers::path("/challenge"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(b"<html>".to_vec(), "text/html"))
            .mount(&server)
            .await;
        let form = forms::registry().unwrap().remove(0);
        let at = |path: &str| forms::FormMeta {
            origin_url: Box::leak(format!("{}{path}", server.uri()).into_boxed_str()),
            ..form.clone()
        };

        assert_eq!(
            fetch_official_blank(&at("/typed.pdf")).await.unwrap(),
            b"bytes"
        );
        assert_eq!(fetch_official_blank(&at("/sniffed")).await.unwrap(), blank);
        let html = fetch_official_blank(&at("/challenge")).await.unwrap_err();
        assert!(
            html.to_string().ends_with("returned non-PDF content"),
            "{html:#}"
        );
        let missing = fetch_official_blank(&at("/gone")).await.unwrap_err();
        assert!(
            missing.to_string().ends_with("returned 404 Not Found"),
            "{missing:#}"
        );
        let unreachable = forms::FormMeta {
            origin_url: "http://127.0.0.1:9/blank.pdf",
            ..form.clone()
        };
        let refused = fetch_official_blank(&unreachable).await.unwrap_err();
        assert!(
            refused.to_string().contains("--sources <dir>"),
            "{refused:#}"
        );
    }

    #[test]
    fn the_command_entry_points_refuse_bad_input_before_touching_storage() {
        let sources = tempfile::tempdir().unwrap();
        let missing = sources.path().join("absent.pdf");
        assert_eq!(
            run_reauthor("zz__not_a_form", None, Some(&missing)),
            ExitCode::from(2)
        );
        // Every pinned form in the checkout needs its official copy here.
        let verified = run_verify_source(Some(sources.path()));
        assert!(
            [ExitCode::SUCCESS, ExitCode::from(1)].contains(&verified),
            "{verified:?}"
        );
        let _restore = crate::test_env::RestoreEnv::of(["NAVIGATOR_STORAGE_BACKEND"]);
        std::env::remove_var("NAVIGATOR_STORAGE_BACKEND");
        // Without a storage backend no command opens the assets bucket.
        let bucket = Some("example-assets");
        assert_eq!(run_sync(bucket, &[], None), ExitCode::from(2));
        assert_eq!(
            run_fields("zz__not_a_form", bucket, false),
            ExitCode::from(2)
        );
        assert_eq!(
            run_reauthor("zz__not_a_form", bucket, None),
            ExitCode::from(2)
        );
    }

    /// Configure the assets bucket as a local directory, as an operator's environment does.
    fn use_fs_storage(root: &std::path::Path) {
        std::env::set_var("NAVIGATOR_STORAGE_BACKEND", "fs");
        std::env::set_var("NAVIGATOR_STORAGE_FS_ROOT", root);
    }

    /// Outside a checkout every command that needs one says so and exits 2, before it opens storage or a source.
    #[test]
    fn commands_outside_a_checkout_exit_two() {
        let outside = tempfile::tempdir().unwrap();
        let bucket = tempfile::tempdir().unwrap();
        use_fs_storage(bucket.path());
        std::env::set_current_dir(outside.path()).unwrap();
        let error = workspace_root().unwrap_err().to_string();
        assert!(error.contains("run from the workspace checkout"));
        let code = forms::registry().unwrap().remove(0).code;
        assert_eq!(run_verify_source(None), ExitCode::from(2));
        assert_eq!(run_sync(None, &[], None), ExitCode::from(2));
        assert_eq!(run_reauthor(code, None, None), ExitCode::from(2));
        assert_eq!(std::fs::read_dir(bucket.path()).unwrap().count(), 0);
    }

    /// The three checkout commands succeed over one staged checkout and bucket: re-author from the official source,
    /// sync the result, and list its answers by name and by position.
    #[test]
    fn a_staged_checkout_reauthors_syncs_and_verifies_its_forms() {
        let checkout = tempfile::tempdir().unwrap();
        let bucket = tempfile::tempdir().unwrap();
        use_fs_storage(bucket.path());
        let source = pdf::blank_acroform(&["1 Name of Entity", "City"]);
        let (form, path) = stage_source(checkout.path(), &source);
        let local_blank = working_copy(checkout.path(), form.object_path);
        std::fs::create_dir_all(checkout.path().join("templates/notations/forms")).unwrap();
        std::fs::write(
            local_blank.with_extension("fields.toml"),
            "form_code = \"x\"\n[[field]]\nname = \"1 Name of Entity\"\n\
             question = \"entity__company.name\"\n",
        )
        .unwrap();
        std::env::set_current_dir(checkout.path()).unwrap();

        assert_eq!(
            run_reauthor(form.code, None, Some(&path)),
            ExitCode::SUCCESS
        );
        let names = pdf::field_names(&std::fs::read(&local_blank).unwrap()).unwrap();
        assert!(names.contains(&"entity__company.name".to_string()));

        let selected = [form.code.to_string()];
        assert_eq!(run_sync(None, &selected, None), ExitCode::SUCCESS);
        assert_eq!(
            std::fs::read(bucket.path().join(format!("{}.bin", form.object_path))).unwrap(),
            std::fs::read(&local_blank).unwrap()
        );
        // The synced bytes are not the blank this binary pins, so listing its answers refuses.
        assert_eq!(run_fields(form.code, None, true), ExitCode::from(2));
    }

    #[tokio::test]
    async fn a_bucket_that_cannot_be_read_fails_the_sync_instead_of_overwriting() {
        let bucket = tempfile::tempdir().unwrap();
        let storage = cloud::FsStorage::new(bucket.path().to_path_buf())
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let blank = pdf::blank_acroform(&[]);
        let synthetic = item(dir.path(), Some(&blank), "");
        // A directory where the object belongs can be neither read nor replaced.
        let object = bucket.path().join(format!("{}.bin", synthetic.object_path));
        std::fs::create_dir_all(&object).unwrap();
        assert!(sync_one(&storage, &synthetic).await.is_err());
        assert!(object.is_dir());
        assert!(!synthetic.pin_file.exists());
    }

    /// A map without a source pin is skipped, so one honest gap does not stop the other forms' check.
    #[test]
    fn verify_source_skips_an_unpinned_form_and_still_checks_a_pinned_one() {
        let form = forms::get("us__form_w9").unwrap().unwrap();
        let (root, _) = stage_verify_source_fixture(&form, &["synthetic_field"]);
        let pin = working_copy(root.path(), form.object_path).with_extension("source.sha256");
        std::fs::remove_file(&pin).unwrap();
        let sources = tempfile::tempdir().unwrap();
        std::env::set_current_dir(root.path()).unwrap();
        // No official copy exists in `sources`, so success shows the form was never read.
        assert_eq!(run_verify_source(Some(sources.path())), ExitCode::SUCCESS);
        std::fs::write(&pin, "a".repeat(64)).unwrap();
        assert_eq!(run_verify_source(Some(sources.path())), ExitCode::from(1));
    }

    /// Away from the checkout, the names a bucket object must carry come from
    /// the manifest this binary was built with.
    #[test]
    fn a_registered_form_without_a_sibling_file_uses_the_compiled_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let (code, names) = forms::registry()
            .unwrap()
            .into_iter()
            .find_map(|form| Some((form.code, forms::manifest(form.code)?)))
            .expect("a registered form has a compiled manifest");
        let registered = SyncItem {
            code: code.to_string(),
            ..item(dir.path(), None, "")
        };
        let tracked = tracked_manifest(&registered).unwrap();
        assert_eq!(tracked, names);
    }
}
