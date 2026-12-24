//! Shared local draft rendering, with authenticated runtime letterheads.
use crate::commands::{parse_answer, print_violation, severity_counts, strip_frontmatter};
use crate::{answers_file, palette, projects, remote};
use crate::{forms_render, rendering_letterhead as letterhead};
use chrono::TimeZone as _;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Render one notation template to PDF or editable Word (`pdf`/`word`,
/// `output_extension` `"pdf"`/`"docx"` respectively). Validates the file
/// against the notation rule set, resolves the render frame (`output:`
/// frontmatter → the `kind:`-derived default → plain), fills any
/// `{{code}}` placeholders from `answers`, and writes the compiled document
/// to `out`, which must carry the matching extension.
/// The render profile a template selects by declaring no `output:` and no
/// `kind:` with a frame of its own. Never a declarable `output:` value —
/// omitting the key is how a template selects it.
const PLAIN_PROFILE: &str = "plain";

/// The one profile `pdf::OutputFormat::parse` cannot construct from its
/// name, because its calibration comes from the template's
/// `jurisdiction:`. `run_render` resolves it itself.
const PLEADING_PROFILE: &str = "pleading";

fn rendered_answers(
    contents: &str,
    answers: &[(String, String)],
) -> std::collections::BTreeMap<String, String> {
    let mut context = views::notation::display_answers(
        contents,
        answers.iter().map(|(code, value)| (code, value)),
    );
    if let Some(yaml) = rules::frontmatter::extract(contents) {
        context.extend(rules::conditions::values(
            yaml,
            &answers.iter().cloned().collect(),
        ));
    }
    context
}

fn read_render_source(
    file: &Path,
    preview: bool,
    rewritten: Option<&str>,
) -> Result<String, ExitCode> {
    let contents = if let Some(rewritten) = rewritten {
        rewritten.to_owned()
    } else {
        std::fs::read_to_string(file).map_err(|error| {
            eprintln!(
                "navigator: could not read the template file: {}",
                error.kind()
            );
            ExitCode::from(2)
        })?
    };
    let composed =
        projects::firm_workspace::compose_project_draft(file, &contents).map_err(|error| {
            eprintln!("navigator: could not compose the Firm Clauses: {error:#}");
            ExitCode::from(2)
        })?;
    if let Some(code) = render_validation_gate(file, &contents, composed.as_deref(), preview) {
        return Err(code);
    }
    Ok(composed.unwrap_or(contents))
}

/// Run the validation gate for a render: print every violation and return
/// the exit code to stop with, or `None` when rendering may proceed.
fn render_validation_gate(
    file: &std::path::Path,
    contents: &str,
    composed: Option<&str>,
    preview: bool,
) -> Option<ExitCode> {
    // Gate on validation: render only when there are no blocking
    // (Error-severity) violations. Use the same DB-free classified rule
    // set as `validate`. Yellow advisories (e.g. N112, "step allowed but
    // not built yet") are printed but must not block rendering, mirroring
    // `validate` / `site seed`.
    let source = rules::SourceFile {
        path: file.to_path_buf(),
        contents: contents.to_string(),
    };
    let expanded = composed.map(|contents| rules::SourceFile {
        path: source.path.clone(),
        contents: contents.to_string(),
    });
    let expanded = expanded.as_ref().unwrap_or(&source);
    let violations: Vec<rules::Violation> =
        rules::navigator_classified_rules_with_codes(&source, &[])
            .iter()
            .flat_map(|r| r.lint(rules::source_for_rule(r.code(), &source, expanded)))
            .collect();
    // A preview exists to show a draft before it is final, so the one rule
    // that refuses a draft for being a draft, N131 (drafting markers), is
    // reported but does not block it; the markers render as highlighted
    // flags instead. A final render keeps the refusal.
    let blocking = |v: &&rules::Violation| !(preview && v.code == "N131");
    let blocking_violations: Vec<rules::Violation> =
        violations.iter().filter(blocking).cloned().collect();
    let (error_count, _) = severity_counts(&blocking_violations);
    for v in &violations {
        print_violation(&v.path.display().to_string(), v.line, v.code, &v.message);
    }
    if error_count > 0 {
        eprintln!("navigator: {error_count} validation error(s); not rendering");
        return Some(ExitCode::from(1));
    }
    None
}

/// Print the pleading frame a render would use.
#[must_use]
pub fn frame(file: &std::path::Path) -> ExitCode {
    let contents = match std::fs::read_to_string(file) {
        Ok(contents) => contents,
        Err(error) => {
            eprintln!(
                "navigator: could not read the template file: {}",
                error.kind()
            );
            return ExitCode::from(2);
        }
    };
    match crate::projects::matter::pleading_frame(file, &contents) {
        Ok(variant) => {
            if let Some(warning) = crate::projects::matter::pleading_margin_warning(&contents) {
                eprintln!("navigator: warning: {warning}");
            }
            println!("{}", variant.as_str());
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("navigator: {message}");
            ExitCode::from(2)
        }
    }
}

fn resolve_render_format(
    file: &std::path::Path,
    contents: &str,
    field: &dyn Fn(&str) -> Option<String>,
) -> Result<(String, pdf::OutputFormat), ExitCode> {
    let profile = field("output")
        .or_else(|| {
            field("kind")
                .and_then(|k| rules::Kind::parse(&k))
                .map(|k| k.default_output().to_string())
        })
        .unwrap_or_else(|| PLAIN_PROFILE.to_string());
    // `pleading` is the one profile a bare name cannot construct: its court
    // paper is chosen from the template's `pleading_frame:`, `jurisdiction:`
    // and the matter's court (LAW-435), fields `OutputFormat::parse` never
    // sees.
    let format = if profile == PLEADING_PROFILE {
        match crate::projects::matter::pleading_frame(file, contents) {
            Ok(variant) => {
                if let Some(warning) = crate::projects::matter::pleading_margin_warning(contents) {
                    eprintln!("navigator: warning: {warning}");
                }
                pdf::OutputFormat::Pleading(variant)
            }
            Err(message) => {
                eprintln!("navigator: {message}");
                return Err(ExitCode::from(2));
            }
        }
    } else {
        pdf::OutputFormat::parse(&profile).unwrap_or_default()
    };
    Ok((profile, format))
}

#[must_use]
pub fn run_render(
    file: &std::path::Path,
    out: &std::path::Path,
    answers: &[(String, String)],
    output_extension: &str,
    preview: bool,
    ci: bool,
) -> ExitCode {
    run_render_document(
        file,
        out,
        answers,
        output_extension,
        preview,
        ci,
        RenderInputs::default(),
    )
}

pub(crate) fn run_packet_part(file: &Path, out: &Path, rewritten: &str) -> ExitCode {
    run_render_document(
        file,
        out,
        &[],
        "pdf",
        false,
        false,
        RenderInputs {
            rewritten: Some(rewritten),
            ..RenderInputs::default()
        },
    )
}

#[derive(Clone, Copy, Default)]
struct RenderInputs<'a> {
    rewritten: Option<&'a str>,
    sources: Option<&'a BTreeMap<String, &'a str>>,
}

fn run_render_document(
    file: &Path,
    out: &Path,
    answers: &[(String, String)],
    output_extension: &str,
    preview: bool,
    ci: bool,
    inputs: RenderInputs<'_>,
) -> ExitCode {
    if !has_extension(out, output_extension) {
        eprintln!("navigator: output file extension does not match the render format");
        return ExitCode::from(2);
    }
    let contents = match read_render_source(file, preview, inputs.rewritten) {
        Ok(contents) => contents,
        Err(code) => return code,
    };

    // Resolve the render frame from the document itself: the template's
    // own `output:` override first, else the default `Kind::default_output`
    // derives from its declared `kind:`, else plain.
    //
    // There is no third input. `--format` used to win over both, which
    // meant the frame was chosen twice and the outside choice silently
    // beat a correct header — `--format letter` on a will put the firm's
    // letterhead on an executed instrument with nothing to warn the
    // author (LAW-15). `output:` is now the only override, and it lives
    // in the document it frames.
    //
    // A template without a declared `kind:` or `output:` uses the plain frame.
    // N109 refuses an unknown output profile before rendering.
    let field = |key: &str| {
        rules::frontmatter::extract(&contents)
            .and_then(|fm| rules::frontmatter::field(fm, key))
            .filter(|value| !value.is_empty())
    };
    let (profile, format) = match resolve_render_format(file, &contents, &field) {
        Ok(resolved) => resolved,
        Err(code) => return code,
    };

    let report_sources = |firm_name_resolved| {
        if let Some(sources) = inputs.sources {
            answers_file::report_pdf_sources(
                answers_file::pdf_placeholders(&contents),
                sources,
                firm_name_resolved,
            );
        }
    };

    // `form` is the AcroForm fill mode, not a Typst frame: it fills the
    // pinned blank from the vendored forms registry (or refuses loudly)
    // and never reaches the body renderer below. `Kind::Filing`'s
    // default output is this profile, so a `kind: filing` template that
    // declares no `output:` fills too — `kind:` is not a second silent
    // path into the old plain fallback.
    if profile == forms_render::FORM_PROFILE {
        report_sources(false);
        return forms_render::run(file, &contents, out, answers, output_extension, ci);
    }

    // Body is everything after the frontmatter block; fill placeholders
    // through the same evaluator as preview and final document generation.
    // Bold each answer as it goes in, so a reader can find every fact
    // particular to their matter without reading the boilerplate. The other
    // half of the same idea lives in `pdf::markdown`: a placeholder that no
    // answer filled gets a yellow wash instead, so an unfinished document
    // is unmistakably unfinished.
    // A choice answer is *stored* as its declared key (`nevada`), but the
    // body interpolates it as prose ("the law of Nevada"). Resolve the key
    // back to its label through the template's own `choices:` /
    // `choices.<key>` frontmatter — the same map
    // `portal::retainer_walk::render_context_from_answers` resolves a
    // generated document against, so a preview renders the document the
    // matter will actually get rather than a second, differently-worded
    // one. A state with no declared options, or a value that is not one of
    // them, keeps its answer verbatim (`choice_label` returns `None`), so
    // free text is untouched.
    // An unanswered Signer Box prints as an empty rule for the signer's
    // hand, in the preview and the final render alike.
    let mut answer_context = rendered_answers(&contents, answers);
    // LAW-466: the Firm identity is resolved exactly once — one manifest
    // read, one Brand resolution — and the letterhead and the body's
    // `{{firm.legal_name}}` are two consumers of that one answer, so the
    // two surfaces cannot disagree.
    let Ok(identity) = resolve_firm_identity(file, &contents, answers, &format, ci)
        .map_err(|message| eprintln!("navigator: {message}"))
    else {
        return ExitCode::from(2);
    };
    report_sources(identity.legal_name.is_some());
    if matches!(format, pdf::OutputFormat::Letter(_)) {
        // The letter body uses the authoritative name even when the template's
        // display labels or whitespace would transform an explicit answer.
        answer_context.remove("firm.legal_name");
    }
    fill_firm_legal_name(identity.legal_name, &mut answer_context);
    fill_firm_office(file, &contents, &mut answer_context);
    let Ok(body) = pleading_body(file, &contents, &profile, &answer_context, preview)
        .map_err(|message| eprintln!("navigator: {message}"))
    else {
        return ExitCode::from(2);
    };
    if !preview && !final_body_is_finished(&body) {
        return ExitCode::from(1);
    }

    // Every letter render names the letterhead it wore: which source
    // framed it, which revision of that source (LAW-266).
    eprintln!("{}", identity.provenance);
    for warning in &identity.warnings {
        eprintln!("navigator: {warning}");
    }
    let letterhead = identity.letterhead;
    // A memo is the Firm's analysis for its client, so every page of it
    // says it is privileged, whatever its author typed (LAW-224).
    let privileged = field("kind").as_deref() == Some("memo");
    let body = if preview {
        flag_open_markers(&body)
    } else {
        body
    };
    let format_debug = format!("{format:?}");
    let bytes = match render_notation_artifact(
        file,
        &body,
        contents.as_bytes(),
        output_extension,
        format,
        &letterhead,
        preview,
        privileged,
    ) {
        Ok(bytes) => bytes,
        Err(_error) => {
            eprintln!("navigator: render failed");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = std::fs::write(out, &bytes) {
        eprintln!("navigator: write {}: {e}", out.display());
        return ExitCode::from(2);
    }
    println!(
        "{}",
        palette::dim(format!(
            "Rendered {} ({format_debug}, {} bytes) → {}",
            file.display(),
            bytes.len(),
            out.display()
        ))
    );
    ExitCode::SUCCESS
}

/// `notation word --redline-against`: render exactly as `notation word`
/// does, then turn the difference from the previous version into real Word
/// tracked changes ([`word::redline::against`]). The render stages in a
/// temporary file first, so a refusal never leaves an un-redlined document
/// sitting at `--out` looking final.
#[must_use]
pub fn run_word_redline(
    file: &std::path::Path,
    out: &std::path::Path,
    answers: &[(String, String)],
    preview: bool,
    previous: &std::path::Path,
    author: Option<&str>,
) -> ExitCode {
    let staging = match tempfile::Builder::new()
        .prefix("navigator-redline-")
        .suffix(".docx")
        .tempfile_in(out.parent().unwrap_or(std::path::Path::new(".")))
    {
        Ok(staging) => staging,
        Err(error) => {
            eprintln!("navigator: could not stage the render: {error}");
            return ExitCode::from(2);
        }
    };
    let code = run_render(file, staging.path(), answers, "docx", preview, false);
    if code != ExitCode::SUCCESS {
        return code;
    }
    let read = crate::files::read;
    let versions = read(staging.path()).and_then(|bytes| Ok((bytes, read(previous)?)));
    let (rendered, previous_bytes) = match versions {
        Ok(versions) => versions,
        Err(error) => {
            eprintln!("navigator: {error:#}");
            return ExitCode::from(2);
        }
    };
    let author = match author {
        Some(name) => name.to_string(),
        None => match resolve_redline_author(file) {
            Ok(name) => name,
            Err(message) => {
                eprintln!("navigator: {message}");
                return ExitCode::from(2);
            }
        },
    };
    let redlined = match word::redline::against(&rendered, &previous_bytes, &author) {
        Ok(redline) => redline,
        Err(error) => {
            eprintln!("navigator: {error}");
            return ExitCode::from(2);
        }
    };
    if let Err(error) = std::fs::write(out, &redlined.bytes) {
        eprintln!("navigator: write {}: {error}", out.display());
        return ExitCode::from(2);
    }
    let counts = redlined.counts;
    if counts.total() == 0 {
        println!(
            "{}",
            palette::dim("No differences from the previous version; the render is unchanged.")
        );
    } else {
        println!(
            "{}",
            palette::dim(format!(
                "Redlined {} insertion(s), {} deletion(s), {} rewrite(s), authored by \
                 {author} → {}",
                counts.insertions,
                counts.deletions,
                counts.replacements,
                out.display()
            ))
        );
    }
    ExitCode::SUCCESS
}

/// The signing lawyer's name, for the revision author of every tracked
/// change a redline writes. The same source the pleading `/s/` line signs
/// with: `matter.counsel.name` in the Project's manifest.
///
/// # Errors
///
/// When the manifest is missing or malformed, naming both outs — the flag
/// and the manifest key.
fn resolve_redline_author(file: &std::path::Path) -> Result<String, String> {
    projects::matter::counsel_name(file).map_err(|error| {
        format!(
            "a redline records who made each change: pass --redline-author, or add \
             `matter.counsel.name` to navigator.yaml ({error})"
        )
    })
}

/// Final documents only: the filled text carries nothing a person is still
/// meant to complete, and no draft counsel signature. Missing facts route to
/// the questionnaire state that answers them. Prints each refusal.
fn final_body_is_finished(body: &str) -> bool {
    if word::paper::has_draft_counsel_signature(body) {
        eprintln!(
            "navigator: a counsel signature is signed from the Project's `matter.counsel.name`, \
             which only a pleading reads; render this draft with `--preview`"
        );
        return false;
    }
    let unfinished = rules::final_document::scan(body);
    if unfinished.is_empty() {
        return true;
    }
    for finding in &unfinished {
        eprintln!("navigator: rendered {finding}");
    }
    eprintln!(
        "navigator: a final render carries no unfinished text; answer the questionnaire, \
         or pass `--preview` for a highlighted draft"
    );
    false
}

/// Binds `firm.legal_name` to the Firm legal name the render already
/// resolved (LAW-466), unless the answers already supply one.
fn fill_firm_legal_name(
    legal_name: Option<String>,
    answer_context: &mut std::collections::BTreeMap<String, String>,
) {
    if let Some(name) = legal_name {
        answer_context
            .entry("firm.legal_name".to_string())
            .or_insert_with(|| pdf::markdown::bold_answer(&name));
    }
}

/// Binds `{{firm.office.address}}`, `{{firm.office.phone}}`, and
/// `{{firm.office.email}}` to the Firm's office in the template's
/// `jurisdiction:` (LAW-329), unless the answers already supply them, and
/// says on stderr which office it used — a fallback to the default office
/// is never silent. A template that names none of them reads nothing.
fn fill_firm_office(
    file: &Path,
    contents: &str,
    answer_context: &mut std::collections::BTreeMap<String, String>,
) {
    if !contents.contains("firm.office.") {
        return;
    }
    let jurisdiction = projects::matter::jurisdiction_of(contents);
    let office = match projects::matter::find_manifest(file) {
        Some(path) => std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| projects::manifest::parse(&text).ok())
            .and_then(|manifest| {
                crate::letterhead::office_for_project(
                    manifest.brand.as_deref(),
                    manifest.host.as_deref(),
                    manifest.office_selector(&jurisdiction),
                )
                .ok()
                .flatten()
            }),
        None => crate::letterhead::office_for_brand(views::brand::BrandKey::Neon, &jurisdiction),
    };
    let Some(office) = office else {
        eprintln!(
            "navigator: the Project's Brand publishes no office; {{{{firm.office.*}}}} stays open"
        );
        return;
    };
    if office.fallback {
        eprintln!(
            "navigator: the Firm has no office in this template's jurisdiction; \
             {{{{firm.office.*}}}} is filled from its default office ({})",
            office.state
        );
    } else {
        eprintln!(
            "navigator: {{{{firm.office.*}}}} is filled from the Firm's {} office",
            office.state
        );
    }
    for (key, value) in [
        ("firm.office.address", office.address.join(", ")),
        ("firm.office.phone", office.phone),
        ("firm.office.email", office.email),
    ] {
        answer_context
            .entry(key.to_string())
            .or_insert_with(|| pdf::markdown::bold_answer(&value));
    }
}

/// The Firm identity one render wears (LAW-466): the frame it is drawn in
/// and the legal name its body binds, resolved together.
struct FirmIdentity {
    /// The frame the document is drawn in.
    letterhead: pdf::Letterhead,
    /// The provenance line the render reports beside the letterhead.
    provenance: String,
    /// Non-fatal degradations the render announces on stderr.
    warnings: Vec<String>,
    /// The resolved Brand's Firm legal name, as the body's
    /// `{{firm.legal_name}}` prints it. `None` when nothing resolves: the
    /// placeholder then washes in a preview or refuses a final render, the
    /// fallback the body always had.
    legal_name: Option<String>,
}

/// The Brand's legal name a compiled letterhead carries, trimmed of
/// padding; `None` when the Brand names none.
fn compiled_legal_name(letterhead: &pdf::Letterhead) -> Option<String> {
    let name = letterhead.entity.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Resolve the Project's identity exactly once (LAW-466): one manifest
/// read and one Brand resolution per render, returning the letterhead the
/// document wears and the legal name its body binds, so the two surfaces
/// cannot disagree.
///
/// A `Letter` frame wears the Project's letterhead — the runtime row the
/// deployment serves when it answers, the compiled registry when it
/// cannot (LAW-266) — and its `entity` line is the body's
/// `{{firm.legal_name}}`. Every other frame wears no letterhead, but its
/// body still binds the name, from the same manifest read. A template
/// outside any Project names the default Brand's Firm.
///
/// A letter's explicit `firm.legal_name` answer asserts the same identity
/// as the Project's letterhead (LAW-279). Other frames can still use an
/// explicit answer for the document body.
///
/// The fallback asymmetry is deliberate, not unified: an unresolvable
/// Brand refuses a letter (the letterhead would name the wrong firm) and
/// leaves any other frame nameless (the placeholder washes or the final
/// render refuses, as it already did).
///
/// # Errors
/// A letter whose manifest cannot be read or parsed, or whose Brand does
/// not resolve, whose letterhead row cannot be read under `--ci`, or whose
/// explicit Firm name disagrees with the resolved one.
fn resolve_firm_identity(
    file: &Path,
    contents: &str,
    answers: &[(String, String)],
    format: &pdf::OutputFormat,
    ci: bool,
) -> Result<FirmIdentity, String> {
    let letter = matches!(format, pdf::OutputFormat::Letter(_));
    let manifest = match projects::matter::find_manifest(file) {
        Some(path) => match std::fs::read_to_string(&path)
            .map_err(|error| format!("read {}: {error}", projects::manifest::FILE))
            .and_then(|text| projects::manifest::parse(&text))
        {
            Ok(manifest) => Some(manifest),
            // A letter refuses; any other frame renders nameless.
            Err(message) if letter => return Err(message),
            Err(_) => None,
        },
        None => None,
    };
    let identity = match manifest.as_ref() {
        Some(manifest) if letter => {
            let key =
                letterhead::resolve_brand(manifest.brand.as_deref(), manifest.host.as_deref())
                    .map_err(|error| error.to_string())?;
            let mut rendered = attempt_runtime_letterhead(key, manifest.host.as_deref(), ci)?;
            let template_jurisdiction = projects::matter::jurisdiction_of(contents);
            let selector = manifest.office_selector(&template_jurisdiction);
            crate::letterhead::address_office(&mut rendered.letterhead, key, selector);
            if key == views::brand::BrandKey::GuiebShook {
                letterhead::address_guieb_shook_letterhead(&mut rendered.letterhead, selector);
            }
            FirmIdentity {
                legal_name: compiled_legal_name(&rendered.letterhead),
                letterhead: rendered.letterhead,
                provenance: rendered.provenance,
                warnings: rendered.warnings,
            }
        }
        // No frame to wear, but the body still binds the name, from the
        // same one manifest read.
        nameless => {
            let compiled = match nameless {
                Some(manifest) => {
                    letterhead::for_project(manifest.brand.as_deref(), manifest.host.as_deref())
                }
                None => letterhead::for_brand(views::brand::BrandKey::Neon),
            };
            FirmIdentity {
                letterhead: pdf::Letterhead::default(),
                provenance: String::new(),
                warnings: Vec::new(),
                legal_name: compiled.ok().as_ref().and_then(compiled_legal_name),
            }
        }
    };
    if letter
        && answers
            .iter()
            .rev()
            .find(|(key, _)| key == "firm.legal_name")
            .is_some_and(|(_, answered)| identity.legal_name.as_deref() != Some(answered.trim()))
    {
        return Err(
            "firm.legal_name disagrees with the Firm on the Project's letterhead; \
                    correct the answer or select output: client_letter"
                .into(),
        );
    }
    Ok(identity)
}

/// The letterhead resolution's intermediate: the frame a render wears,
/// with the provenance the render reports beside it and the degradations
/// it announces. `resolve_firm_identity` (LAW-466) is the one caller that
/// turns this into a render's identity.
struct ProjectLetterhead {
    letterhead: pdf::Letterhead,
    provenance: String,
    warnings: Vec<String>,
}

/// The runtime source, tried within a bounded budget so a hung deployment
/// cannot hang the render. Any failure — no session, connect, read, or
/// budget — falls back to the compiled registry, announced; under `--ci`
/// the same failure refuses, because a CI render's bytes must not depend
/// on which answer a live read would have given (LAW-19).
fn attempt_runtime_letterhead(
    key: views::brand::BrandKey,
    firm_host: Option<&str>,
    ci: bool,
) -> Result<ProjectLetterhead, String> {
    letterhead_within(std::time::Duration::from_secs(3), key, firm_host, ci)
}

fn letterhead_within(
    budget: std::time::Duration,
    key: views::brand::BrandKey,
    firm_host: Option<&str>,
    ci: bool,
) -> Result<ProjectLetterhead, String> {
    // The read runs on its own thread and runtime: a render reached from an
    // async command (`project envelope packet`) is already on a runtime
    // thread, where a nested `block_on` panics (LAW-658). The timeout's
    // timer is built under the new runtime, not as a `block_on` argument —
    // `tokio::time::timeout` constructs its `Sleep` eagerly, and eager
    // construction needs the time driver it is about to run under.
    let attempted = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Runtime::new()
                    .expect("tokio runtime")
                    .block_on(async move {
                        tokio::time::timeout(budget, runtime_letterhead(key, firm_host, ci)).await
                    })
            })
            .join()
            .expect("letterhead read thread")
    });
    match attempted {
        Ok(Ok(rendered)) => Ok(rendered),
        Ok(Err(reason)) => letterhead_failure(key, &reason, ci),
        Err(elapsed) => letterhead_failure(
            key,
            &format!(
                "the deployment's letterhead door did not answer within {budget:?}: {elapsed:?}"
            ),
            ci,
        ),
    }
}

/// A letterhead read that could not answer: under `--ci` it refuses — a CI
/// render must render pinned bytes or not at all — and anywhere else it
/// falls back to the compiled registry, announced on stderr.
fn letterhead_failure(
    key: views::brand::BrandKey,
    reason: &str,
    ci: bool,
) -> Result<ProjectLetterhead, String> {
    if ci {
        return Err(format!(
            "--ci refuses a letter whose letterhead row could not be read from the deployment \
             ({reason}); warm the letterhead cache with a non---ci render, or repair the \
             `site login` session, before rendering under --ci"
        ));
    }
    compiled_fallback(key, reason)
}

/// Test-harness override for the letterhead door's base URL: points the
/// row read at a double instead of the Brand's signed-in deployment. The
/// double serves the row itself, so no `site login` session is resolved.
pub const LETTERHEAD_API_BASE_ENV: &str = "NAVIGATOR_LETTERHEAD_API_BASE";

/// The deployment base and bearer the letterhead row is read with: the
/// Project's firm host (`project.host`), the only host serving `/app`, with
/// the matching `navigator site login` session. The `NAVIGATOR_LETTERHEAD_API_BASE` override points the read
/// at a test double or harness endpoint instead, and skips the session —
/// such an endpoint serves the row itself.
fn letterhead_endpoint(
    key: views::brand::BrandKey,
    firm_host: Option<&str>,
) -> Result<(String, Option<String>), String> {
    if let Some(base) = std::env::var_os(LETTERHEAD_API_BASE_ENV).filter(|v| !v.is_empty()) {
        return Ok((base.to_string_lossy().into_owned(), None));
    }
    let compiled = compiled_letterhead(key)?.letterhead;
    let host = firm_host.unwrap_or(&compiled.web);
    match remote::matching_stored_session(host)
        .map_err(|error| format!("the `site login` session could not be read: {error}"))?
    {
        remote::MatchingSession::Valid(base, token) => Ok((base, Some(token))),
        remote::MatchingSession::Absent => Err(format!(
            "no `navigator site login` session for {host} — run `navigator site login --host {host}`"
        )),
        remote::MatchingSession::Expired => Err(format!(
            "the `site login` session for {} has expired — run `navigator site login --host {}`",
            compiled.web,
            key.apex().unwrap_or(key.as_str())
        )),
    }
}

/// The Brand's letterhead from the signed-in deployment's letterhead door —
/// the same rows `/app/admin/brands` edits, served by
/// `GET /app/api/brands/{key}/letterhead` with the `site login` bearer
/// (LAW-341). `Err` names why the door could not answer; the caller falls
/// back to the compiled registry and announces it.
async fn runtime_letterhead(
    key: views::brand::BrandKey,
    firm_host: Option<&str>,
    ci: bool,
) -> Result<ProjectLetterhead, String> {
    let (base, token) = letterhead_endpoint(key, firm_host)?;
    let runtime = letterhead::for_brand_runtime(key, &base, token.as_deref(), ci)
        .await
        .map_err(letterhead_error)?;
    let Some(runtime) = runtime else {
        // A Brand with no runtime row wears its compiled frame — the
        // compiled mark included — but the render still names the source.
        return compiled_letterhead(key);
    };
    let mark = mark_label(&runtime.letterhead.mark);
    let revision = runtime
        .revision
        .clone()
        .unwrap_or_else(|| "n/a".to_string());
    let mut provenance = format!(
        "letterhead: source=runtime brand={} revision={revision} mark={mark}",
        key.as_str()
    );
    if let Some(font) = runtime.font_object_key.as_deref() {
        provenance.push_str(" font=");
        provenance.push_str(provenance_font(font));
    }
    Ok(ProjectLetterhead {
        provenance,
        letterhead: runtime.letterhead,
        warnings: runtime.warnings,
    })
}

#[allow(clippy::needless_pass_by_value)] // `map_err` hands over the error it maps.
fn letterhead_error(error: letterhead::LetterheadError) -> String {
    error.to_string()
}

/// The mark's name in a provenance line.
fn mark_label(mark: &pdf::LetterheadMark) -> &'static str {
    match mark {
        pdf::LetterheadMark::Png(_) => "logo",
        pdf::LetterheadMark::Wordmark => "wordmark",
        pdf::LetterheadMark::Compiled | pdf::LetterheadMark::GuiebShook => "compiled",
    }
}

/// The compiled frame for `key`, with its provenance line.
fn compiled_letterhead(key: views::brand::BrandKey) -> Result<ProjectLetterhead, String> {
    let compiled = letterhead::for_brand(key).map_err(letterhead_error)?;
    let mark = mark_label(&compiled.mark);
    Ok(ProjectLetterhead {
        provenance: format!(
            "letterhead: source=compiled brand={} revision=n/a mark={mark}",
            key.as_str()
        ),
        letterhead: compiled,
        warnings: Vec::new(),
    })
}

/// The compiled fallback, announced: a plain connectivity miss renders on
/// the compiled registry rather than refusing, and says so.
fn compiled_fallback(
    key: views::brand::BrandKey,
    reason: &str,
) -> Result<ProjectLetterhead, String> {
    let mut compiled = compiled_letterhead(key)?;
    compiled.warnings.push(format!(
        "letterhead: source=compiled brand={} revision=n/a (deployment unreachable: {reason}; \
         using compiled registry — re-render may differ from admin-set letterhead)",
        key.as_str()
    ));
    Ok(compiled)
}

/// A font object's bare file name for the provenance line.
fn provenance_font(font: &str) -> &str {
    font.rsplit('/').next().unwrap_or(font)
}

/// A preview's drafting markers, rewritten as visible flags (LAW-183): each
/// bracketed marker such as `[CONFIRM: amount and purpose]` becomes
/// `«OPEN: amount and purpose»`, which the PDF render washes yellow.
fn flag_open_markers(body: &str) -> String {
    let mut flagged = body.to_string();
    for finding in rules::final_document::drafting_markers(body) {
        if let rules::final_document::Marker::Bracket(text) = finding.marker {
            let inner = text.trim_start_matches('[').trim_end_matches(']').trim();
            let inner = inner
                .strip_prefix("CONFIRM:")
                .map_or(inner, str::trim_start);
            flagged = flagged.replace(
                &text,
                &format!(
                    "{}OPEN: {inner}{}",
                    pdf::markdown::OPEN_FLAG_START,
                    pdf::markdown::OPEN_FLAG_END
                ),
            );
        }
    }
    flagged
}

/// The Signer Box states a template declares, or none: the validation gate
/// above already refused a frontmatter that does not parse.
fn declared_signer_boxes(contents: &str) -> Vec<String> {
    rules::frontmatter::extract(contents)
        .and_then(|frontmatter| rules::signer_boxes(frontmatter).ok())
        .unwrap_or_default()
}

/// The filled body: every answer substituted and each unanswered Signer Box
/// printed as the rule marker, in the preview and the final render alike. A
/// pleading's caption and footer title are composed from the Project's
/// `matter:` and the notation's frontmatter, never from its body, so both
/// renders print one caption that a manifest edit changes everywhere. Its
/// certificate of service is composed the same way, from the Service
/// records on the pointer its `served_document:` names: a preview omits the
/// certificate while none is recorded, and a final render is refused. Any
/// other profile's body passes through.
fn pleading_body(
    file: &Path,
    contents: &str,
    profile: &str,
    answers: &std::collections::BTreeMap<String, String>,
    preview: bool,
) -> Result<String, String> {
    let composed = rules::clauses::compile(contents)?;
    let contents = composed.as_str();
    let signer_boxes = declared_signer_boxes(contents);
    // Each `{{<signer>.signature|initials|date}}` becomes a signing line with
    // the provider's anchor hidden on it, in every frame (LAW-344).
    let body = word::paper::mark_signing_lines(&views::notation::fill_signer_boxes(
        strip_frontmatter(contents),
        answers,
        signer_boxes.iter().map(String::as_str),
    ));
    if profile != PLEADING_PROFILE {
        return Ok(body);
    }
    let caption = projects::matter::caption_for_export(file, contents, !preview)?;
    let body = if caption.court_paper_style.bold_exhibit_references {
        model::pleading::bold_exhibit_references(&body)
    } else {
        body
    };
    let certificate = projects::service::certificate_for(file, contents, preview)?
        .map(|certificate| format!("\n\n{certificate}"))
        .unwrap_or_default();
    // A draft's counsel signature prints `/s/ DRAFT`; a final render signs
    // it `/s/ <counsel>` from `matter.counsel.name`.
    let body = pleading_signature_dates(&body, file, preview)?;
    let body = if preview {
        body
    } else {
        word::paper::sign_counsel_signatures(&body, &projects::matter::counsel_name(file)?)
    };
    let body = model::pleading::compose_stipulation(contents, body)?;
    Ok(format!("{}{body}{certificate}", caption.to_fence()))
}

/// The token a preview's date line carries while `matter.signed_on` is
/// unset: an unfilled placeholder, which both renders wash yellow. It is
/// inserted at fill time, so it never sits in the template for `F115` to
/// flag, and a final render — which never inserts it — never carries it.
pub const UNSIGNED_DATE_PLACEHOLDER: &str = "{{matter.signed_on}}";

/// Insert the signature block's date line (LAW-242): `Dated this …`,
/// sourced only from `matter.signed_on`, above every counsel signature
/// block. A preview with no `signed_on:` prints the highlighted
/// [`UNSIGNED_DATE_PLACEHOLDER`]; a final render with none is refused — an
/// undated signature page is not filable.
///
/// # Errors
///
/// No manifest above the pleading, a `signed_on:` that is not a real
/// calendar date, or a final pleading whose signature block has no
/// `signed_on:` to date it.
fn pleading_signature_dates(body: &str, file: &Path, preview: bool) -> Result<String, String> {
    if !word::paper::has_counsel_signature(body) {
        return Ok(body.to_string());
    }
    let line = match projects::matter::signed_on(file)? {
        Some(date) => word::matter::date_line(&date)
            .ok_or_else(|| format!("`matter.signed_on` is not a calendar date: {date}"))?,
        None if preview => UNSIGNED_DATE_PLACEHOLDER.to_string(),
        // LAW-242: a final pleading never prints an undated signature page.
        None => {
            return Err(
                "this final pleading has a signature block, but its `matter:` block declares \
                 no `signed_on:` signing date; set it before final export"
                    .to_string(),
            );
        }
    };
    Ok(word::paper::insert_before_counsel_signatures(body, &line))
}

#[must_use]
fn has_extension(out: &Path, expected: &str) -> bool {
    out.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
}

#[allow(clippy::too_many_arguments)]
fn render_notation_artifact(
    file: &Path,
    body: &str,
    template_bytes: &[u8],
    output_extension: &str,
    format: pdf::OutputFormat,
    letterhead: &pdf::Letterhead,
    preview: bool,
    privileged: bool,
) -> Result<Vec<u8>, String> {
    if output_extension == "docx" {
        let word_letterhead =
            matches!(&format, pdf::OutputFormat::Letter(_)).then(|| word::RenderLetterhead {
                name: &letterhead.name,
                entity: &letterhead.entity,
                phone: &letterhead.phone,
                email: &letterhead.email,
                web: &letterhead.web,
                postal_address: &letterhead.postal_address,
                font_family: &letterhead.font_family,
                wide_wordmark: letterhead.mark == pdf::LetterheadMark::GuiebShook,
                logo_png: match &letterhead.mark {
                    pdf::LetterheadMark::Png(bytes) => bytes.as_slice(),
                    pdf::LetterheadMark::Compiled => pdf::firm_logo_png(),
                    pdf::LetterheadMark::GuiebShook => pdf::guieb_shook_wordmark_png(),
                    pdf::LetterheadMark::Wordmark => &[],
                },
            });
        // A pleading's Word render takes the same calibrated court-paper
        // geometry as its PDF, so both carry the same frame and rail.
        let pleading = match &format {
            pdf::OutputFormat::Pleading(variant) => Some(variant.word_frame()),
            _ => None,
        };
        let source_revision = notation_render_revision(file);
        // Every Word render is a draft a lawyer may edit and import back,
        // so it embeds the export provenance the import verifies: the
        // template's file name and the hash of the template's bytes at
        // export time. The name — not the full path — keeps renders
        // byte-identical wherever the template lives; `notation import`
        // takes the template path explicitly and verifies it by hash.
        let template_name = file.file_name().unwrap_or(file.as_os_str());
        let template_name = template_name.to_string_lossy();
        let template_hash = word::template_hash(template_bytes);
        let provenance = word::Provenance {
            template_path: &template_name,
            template_hash: template_hash.as_str(),
        };
        return word::render_notation(
            body,
            word_letterhead.as_ref(),
            &word::RenderOptions {
                source_revision: source_revision.as_deref(),
                pleading,
                provenance: Some(provenance),
                preview,
            },
        )
        .map_err(|error| format!("render Word document: {error}"));
    }

    pdf::render_document_with_options(
        body,
        format,
        letterhead,
        &pdf::RenderOptions {
            creation_timestamp: notation_render_timestamp(file),
            preview,
            privileged,
        },
    )
    .map_err(|error| format!("render {}: {error}", file.display()))
}

/// One `git log --format` field of the latest commit that touched `file`,
/// or `None` for a file with no Git history.
fn latest_commit_field(file: &Path, format: &str) -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(file.parent()?)
        .args(["log", "-1", &format!("--format={format}"), "--"])
        .arg(file.file_name()?)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|field| !field.is_empty())
}

fn notation_render_revision(file: &Path) -> Option<String> {
    latest_commit_field(file, "%H")
}

/// The creation timestamp a rendered artifact carries: the latest commit
/// timestamp of a tracked file, so the artifact follows its source's own
/// history, and the Unix epoch for a file outside Git, which still needs a
/// stable artifact rather than the wall clock.
#[must_use]
fn notation_render_timestamp(file: &Path) -> chrono::DateTime<chrono::Utc> {
    latest_commit_field(file, "%ct")
        .and_then(|seconds| seconds.parse::<i64>().ok())
        .and_then(|seconds| chrono::Utc.timestamp_opt(seconds, 0).single())
        .unwrap_or(chrono::DateTime::UNIX_EPOCH)
}

#[derive(clap::Subcommand)]
pub enum RenderCmd {
    /// Render an uncommitted draft to a PDF without creating a Notation or workflow.
    Preview {
        file: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long = "answer", value_parser = parse_answer)]
        answers: Vec<(String, String)>,
        #[arg(long)]
        answers_file: Option<PathBuf>,
        #[arg(long)]
        no_open: bool,
    },
    /// List every `kind:` and `output:` value a notation may declare, with
    /// the frame each gets (letterhead, plain, contract, pleading, form).
    Kinds,
    /// Print the court paper a pleading would render on.
    Frame {
        /// Path to the notation template (`.md`).
        file: PathBuf,
    },
    /// Render a single notation template to PDF, framed by the render
    /// profile its declared `kind:` selects.
    ///
    /// The file is validated against the same notation rule set as
    /// `validate` first — a template with any violation is refused.
    ///
    /// A notation already declares what it is, and that is enough to pick
    /// the frame: `Kind::default_output` derives it from `kind:`, so a
    /// `letter` gets letterhead and a `will` gets the unadorned
    /// instrument. A template's own `output:` frontmatter field remains
    /// the deliberate override for the kinds that legitimately render two
    /// ways, and omitting `output:` is how a template selects the plain
    /// frame. There is no `--format` flag: it chose the frame a second
    /// time, from outside the document, and `--format letter` passed out
    /// of habit put the firm's letterhead on an executed instrument with
    /// no warning (LAW-15).
    ///
    /// A `kind: pleading` template is the one case that needs a second
    /// field: court geometry is calibrated by its `jurisdiction:`. That is
    /// resolved here, and a jurisdiction with no calibration is refused
    /// rather than quietly rendered on the plain frame.
    ///
    /// Compiled in pure Rust (no shell-out). Every render is final unless
    /// `--preview` is passed: a document that leaves Navigator carries no
    /// unanswered `{{placeholder}}` (fill one with `--answer code=value`),
    /// bracketed drafting marker, stray fill-in blank, or drafting note.
    #[command(after_long_help = crate::notation_kinds::RENDER_FRAME_HELP)]
    Pdf {
        /// Path to the notation template (`.md`).
        file: PathBuf,
        /// Where to write the rendered PDF. Must end in `.pdf`.
        #[arg(long)]
        out: PathBuf,
        /// Fill a `{{code}}` placeholder with `value`. Repeatable:
        /// `--answer counterparty_legal_name="NEON GmbH"`.
        #[arg(long = "answer", value_parser = parse_answer)]
        answers: Vec<(String, String)>,
        /// Load questionnaire Answers from a local YAML file.
        #[arg(long)]
        answers_file: Option<PathBuf>,
        /// Reuse Answers from the latest Notation for this Draft or a Notation UUID.
        #[arg(long, conflicts_with = "answers_file")]
        answers_from: Option<String>,
        /// Render a draft for review: unanswered placeholders survive,
        /// highlighted. Without it the render is final and refuses any
        /// unanswered placeholder, bracketed drafting marker, fill-in blank
        /// outside a signature block, or drafting note.
        #[arg(long)]
        preview: bool,
        /// Refuse to fetch render inputs over the network: render only
        /// from bytes already pinned in the checkout or the local blank
        /// cache (LAW-19). A form template whose blank is neither vendored
        /// nor cached is a loud refusal, never a silent download that
        /// could change the bytes between two runs.
        #[arg(long)]
        ci: bool,
    },
    /// Render a single notation template to editable Word, framed the same
    /// way as `pdf` — see its documentation for how the frame, jurisdiction,
    /// and placeholders resolve.
    #[command(after_long_help = crate::notation_kinds::RENDER_FRAME_HELP)]
    Word {
        /// Path to the notation template (`.md`).
        file: PathBuf,
        /// Where to write the rendered Word document. Must end in `.docx`.
        #[arg(long)]
        out: PathBuf,
        /// Fill a `{{code}}` placeholder with `value`. Repeatable:
        /// `--answer counterparty_legal_name="NEON GmbH"`.
        #[arg(long = "answer", value_parser = parse_answer)]
        answers: Vec<(String, String)>,
        /// Render a draft for review: unanswered placeholders survive,
        /// highlighted. Without it the render is final and refuses any
        /// unanswered placeholder, bracketed drafting marker, fill-in blank
        /// outside a signature block, or drafting note.
        #[arg(long)]
        preview: bool,
        /// Write the render as a **redline** against this previous `.docx`:
        /// every difference from it becomes a real Word tracked change
        /// (`w:ins`/`w:del`) in the output, for the lawyer to accept or
        /// reject in Word before the version is delivered. The previous
        /// document must be a fresh `notation word` export carrying no
        /// unresolved revisions or review comments of its own. Pairs with
        /// `notation import`, which still refuses any document carrying the
        /// revisions this writes — a redline is for review, never for
        /// splicing.
        #[arg(long, value_name = "PREVIOUS.docx")]
        redline_against: Option<PathBuf>,
        /// The name the tracked changes record as their author. Defaults to
        /// `matter.counsel.name` in `navigator.yaml` — the same name the
        /// `/s/` signature line signs with.
        #[arg(long, value_name = "NAME")]
        redline_author: Option<String>,
    },
    /// Apply an edited Word document back into the notation template it was
    /// rendered from — the second half of `notation word`.
    ///
    /// The edited `.docx` carries the export's provenance record; the
    /// import verifies the template hash and refuses a template that
    /// changed since the export, refuses drafts still carrying tracked
    /// changes or review comments, and refuses any edit that drops a
    /// `{{placeholder}}` or `{{> partial}}` the template needs or invents
    /// one it never had. With `--dry-run` it prints the block-level
    /// diff without writing.
    Import {
        /// Path to the notation template (`.md`) the document was rendered
        /// from. Updated in place without `--dry-run`.
        file: PathBuf,
        /// Path to the edited Word document (`navigator notation word`'s
        /// output, edited in Word and re-saved). Must end in `.docx`.
        edited: PathBuf,
        /// Print the block-level diff without writing.
        #[arg(long)]
        dry_run: bool,
    },
}

fn render_pdf_with_answers(
    file: &Path,
    out: &Path,
    answers: &answers_file::PdfAnswers,
    preview: bool,
    ci: bool,
) -> ExitCode {
    run_render_document(
        file,
        out,
        &answers.values,
        "pdf",
        preview,
        ci,
        RenderInputs {
            sources: Some(&answers.sources),
            ..RenderInputs::default()
        },
    )
}

/// Run the local notation rendering and authoring commands.
#[must_use]
pub fn run(action: RenderCmd) -> ExitCode {
    let runtime = || tokio::runtime::Runtime::new().expect("tokio runtime");
    let pdf_answers = |file: &Path, path: Option<&Path>, from: Option<&str>, overrides| {
        if let Some(path) = path {
            answers_file::pdf_answers(path, overrides)
        } else {
            runtime().block_on(remote::pdf_project_answers(file, from, overrides))
        }
    };
    match action {
        RenderCmd::Frame { file } => frame(&file),
        RenderCmd::Preview {
            file,
            out,
            answers,
            answers_file,
            no_open,
        } => {
            let out = out.unwrap_or_else(|| {
                std::env::temp_dir().join(format!("navigator-preview-{}.pdf", uuid::Uuid::now_v7()))
            });
            let answers = match pdf_answers(&file, answers_file.as_deref(), None, answers) {
                Ok(answers) => answers,
                Err(error) => {
                    eprintln!("navigator: {error:#}");
                    return ExitCode::FAILURE;
                }
            };
            let result = render_pdf_with_answers(&file, &out, &answers, true, false);
            if result == ExitCode::SUCCESS && !no_open {
                crate::login::open_in_browser(out.to_string_lossy().as_ref());
            }
            result
        }
        RenderCmd::Kinds => crate::notation_kinds::run(),
        RenderCmd::Pdf {
            file,
            out,
            answers,
            answers_file,
            answers_from,
            preview,
            ci,
        } => {
            let answers = match pdf_answers(
                &file,
                answers_file.as_deref(),
                answers_from.as_deref(),
                answers,
            ) {
                Ok(answers) => answers,
                Err(error) => {
                    eprintln!("navigator: {error:#}");
                    return ExitCode::from(2);
                }
            };
            render_pdf_with_answers(&file, &out, &answers, preview, ci)
        }
        RenderCmd::Word {
            file,
            out,
            answers,
            preview,
            redline_against,
            redline_author,
        } => match redline_against {
            Some(previous) => run_word_redline(
                &file,
                &out,
                &answers,
                preview,
                &previous,
                redline_author.as_deref(),
            ),
            None => run_render(&file, &out, &answers, "docx", preview, false),
        },
        RenderCmd::Import {
            file,
            edited,
            dry_run,
        } => crate::notation_import::run(&file, &edited, dry_run),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A letter reads its Firm from the nearest manifest: a malformed one is
    /// refused, a Guieb & Shook letter falls back to the compiled frame with
    /// no session, and an answered Firm name that disagrees is refused. Any
    /// other frame binds the name without a letterhead.
    #[tokio::test]
    async fn firm_identity_follows_the_manifest_and_refuses_a_disagreeing_name() {
        let _login = crate::projects::test_login::signed_in("http://127.0.0.1:1").await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("letter.md");
        std::fs::write(&file, "---\nkind: letter\n---\nBody.\n").unwrap();
        let letter = pdf::OutputFormat::Letter(pdf::LetterBlocks::default());
        let resolve = |answers: &[(String, String)], format: &pdf::OutputFormat| {
            resolve_firm_identity(&file, "---\nkind: letter\n---\n", answers, format, false)
        };

        std::fs::write(dir.path().join("navigator.yaml"), "project: [unclosed\n").unwrap();
        assert!(resolve(&[], &letter).is_err());
        assert!(resolve(&[], &pdf::OutputFormat::Plain).is_ok());

        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  name: sample-matter\n  host: www.guiebshook.com\n  brand: guieb-shook\n",
        )
        .unwrap();
        let identity = resolve(&[], &letter).unwrap();
        let legal_name = identity.legal_name.clone().expect("a compiled Firm name");
        let agreeing = [("firm.legal_name".to_string(), legal_name.clone())];
        assert!(resolve(&agreeing, &letter).is_ok());
        let disagreeing = [(
            "firm.legal_name".to_string(),
            "Another Firm PLLC".to_string(),
        )];
        let refusal = resolve(&disagreeing, &letter).err().unwrap();
        assert!(refusal.contains("disagrees"), "{refusal}");

        let plain = resolve(&disagreeing, &pdf::OutputFormat::Plain).unwrap();
        assert_eq!(plain.legal_name.as_deref(), Some(legal_name.as_str()));
        assert!(plain.provenance.is_empty());
    }
    #[test]
    fn notation_render_timestamp_uses_source_commit_or_fixed_fallback() {
        let repository = tempfile::tempdir().expect("temporary repository");
        let source = repository.path().join("notation.md");
        std::fs::write(&source, "source").expect("write source");
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(repository.path())
                .args(args)
                .output()
                .expect("git runs");
            assert!(output.status.success(), "git {args:?} failed");
        };
        git(&["init", "--quiet", "--initial-branch=main"]);
        git(&["config", "user.email", "notation-render@example.com"]);
        git(&["config", "user.name", "notation render"]);
        git(&["config", "commit.gpgsign", "false"]);
        git(&["add", "notation.md"]);
        let commit = std::process::Command::new("git")
            .arg("-C")
            .arg(repository.path())
            .args(["commit", "--quiet", "-m", "source"])
            .env("GIT_AUTHOR_DATE", "2024-01-02T03:04:05Z")
            .env("GIT_COMMITTER_DATE", "2024-01-02T03:04:05Z")
            .output()
            .expect("git commit runs");
        assert!(commit.status.success());

        assert_eq!(
            notation_render_timestamp(&source).timestamp(),
            chrono::DateTime::parse_from_rfc3339("2024-01-02T03:04:05Z")
                .expect("fixed test timestamp")
                .timestamp()
        );

        let non_git = tempfile::tempdir().expect("temporary input directory");
        let untracked = non_git.path().join("notation.md");
        std::fs::write(&untracked, "source").expect("write untracked source");
        assert_eq!(
            notation_render_timestamp(&untracked),
            chrono::DateTime::UNIX_EPOCH
        );
        assert_eq!(notation_render_revision(&untracked), None);
        assert_eq!(
            notation_render_revision(&source).as_deref().map(str::len),
            Some(40)
        );
    }

    #[test]
    fn has_extension_compares_case_insensitively() {
        assert!(has_extension(std::path::Path::new("out.pdf"), "pdf"));
        assert!(has_extension(std::path::Path::new("out.PDF"), "pdf"));
        assert!(!has_extension(std::path::Path::new("out.docx"), "pdf"));
        assert!(!has_extension(std::path::Path::new("out"), "pdf"));
    }

    const TAIL: &str = "respondent_type: person\nconfidential: true\nquestionnaire:\n  BEGIN:\n    _: END\n  END: {}\nworkflow:\n  BEGIN:\n    intake_submitted: lawyer_review\n  lawyer_review:\n    approved: END\n    rejected: END\n  END: {}\n---\n";

    fn will(dir: &Path, name: &str, clause: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(
            &path,
            format!("---\nkind: will\ntitle: Draft Will\n{TAIL}\n# Draft Will\n\n## I. Disposition\n\n{clause}\n"),
        )
        .unwrap();
        path
    }

    #[test]
    fn a_redline_records_each_change_against_the_previous_export() {
        let dir = tempfile::tempdir().unwrap();
        let first = will(dir.path(), "first.md", "I give my property to my sister.");
        let second = will(
            dir.path(),
            "second.md",
            "I give all of my property to my brother.",
        );
        let previous = dir.path().join("previous.docx");
        assert_eq!(
            run(RenderCmd::Word {
                file: first.clone(),
                out: previous.clone(),
                answers: Vec::new(),
                preview: true,
                redline_against: None,
                redline_author: None,
            }),
            ExitCode::SUCCESS
        );
        let redlined = dir.path().join("redlined.docx");
        assert_eq!(
            run_word_redline(
                &second,
                &redlined,
                &[],
                true,
                &previous,
                Some("Sample Counsel")
            ),
            ExitCode::SUCCESS
        );
        assert!(std::fs::read(&redlined).unwrap().starts_with(b"PK"));

        // No author flag and no manifest naming counsel refuses.
        let unauthored = dir.path().join("unauthored.docx");
        assert_eq!(
            run_word_redline(&second, &unauthored, &[], true, &previous, None),
            ExitCode::from(2)
        );
        assert!(!unauthored.exists());
        // A previous version that cannot be read refuses.
        assert_eq!(
            run_word_redline(
                &second,
                &unauthored,
                &[],
                true,
                &dir.path().join("missing.docx"),
                Some("Sample Counsel")
            ),
            ExitCode::from(2)
        );
        // A previous version that is not a Word document refuses.
        let bogus = dir.path().join("bogus.docx");
        std::fs::write(&bogus, b"not a docx").unwrap();
        assert_eq!(
            run_word_redline(
                &second,
                &unauthored,
                &[],
                true,
                &bogus,
                Some("Sample Counsel")
            ),
            ExitCode::from(2)
        );
        // A template that fails to render stops before the redline.
        assert_eq!(
            run_word_redline(
                &dir.path().join("missing.md"),
                &unauthored,
                &[],
                true,
                &previous,
                Some("Sample Counsel")
            ),
            ExitCode::from(2)
        );
    }

    #[test]
    fn frame_refuses_an_unreadable_template_and_names_a_readable_one() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            run(RenderCmd::Frame {
                file: dir.path().join("missing.md")
            }),
            ExitCode::from(2)
        );
        let plain = will(dir.path(), "will.md", "I give my property to my sister.");
        assert_eq!(frame(&plain), ExitCode::SUCCESS);
    }

    #[test]
    fn open_markers_become_visible_flags_and_signer_boxes_read_from_frontmatter() {
        let flagged = flag_open_markers("Pay [CONFIRM: amount and purpose] today.");
        assert!(
            flagged.contains(&format!(
                "{}OPEN: amount and purpose{}",
                pdf::markdown::OPEN_FLAG_START,
                pdf::markdown::OPEN_FLAG_END
            )),
            "{flagged}"
        );
        assert_eq!(flag_open_markers("Nothing open."), "Nothing open.");
        assert!(declared_signer_boxes("no frontmatter").is_empty());
        assert_eq!(provenance_font("fonts/serif/Body.ttf"), "Body.ttf");
        assert_eq!(provenance_font("Body.ttf"), "Body.ttf");
    }

    #[test]
    fn a_final_body_refuses_unfinished_text() {
        assert!(final_body_is_finished("Every fact is answered."));
        assert!(!final_body_is_finished("Pay [CONFIRM: amount] today."));
        assert!(!final_body_is_finished(
            "Dated.\n\n<!-- counsel-signature -->\n"
        ));
    }

    fn washington_pleading(signed_on: bool) -> (tempfile::TempDir, std::path::PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/synthetic_washington_matter/navigator.yaml");
        let manifest = std::fs::read_to_string(fixture).unwrap();
        let manifest = if signed_on {
            manifest
        } else {
            manifest.replace("  signed_on: 2026-11-12\n", "")
        };
        std::fs::write(dir.path().join("navigator.yaml"), manifest).unwrap();
        let notice = dir.path().join("notice.md");
        let contents = "---\nkind: pleading\njurisdiction: WA\ncaption_title: NOTICE\n\
                        footer_title: NOTICE\n---\n\n# NOTICE\n\nCounsel appears.\n\n\
                        <!-- counsel-signature -->\n"
            .to_string();
        std::fs::write(&notice, &contents).unwrap();
        (dir, notice, contents)
    }

    #[test]
    fn a_pleading_body_is_dated_from_the_matter_and_signed_only_when_final() {
        let (dir, notice, contents) = washington_pleading(true);
        let answers = std::collections::BTreeMap::new();
        let preview = pleading_body(&notice, &contents, PLEADING_PROFILE, &answers, true).unwrap();
        assert!(preview.contains("Counsel appears."));
        assert!(!preview.contains(UNSIGNED_DATE_PLACEHOLDER));
        let signed = pleading_body(&notice, &contents, PLEADING_PROFILE, &answers, false).unwrap();
        assert!(signed.contains("Pat Sample"));
        let plain = pleading_body(&notice, &contents, "letter", &answers, false).unwrap();
        assert!(!plain.contains("caption_title"));

        let manifest = dir.path().join("navigator.yaml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        let style = "matter:\n  court_paper_style:\n    bold_exhibit_references: true\n";
        std::fs::write(&manifest, text.replace("matter:\n", style)).unwrap();
        let cited = contents.replace("Counsel appears.", "See Exhibit A.");
        let bold = pleading_body(&notice, &cited, PLEADING_PROFILE, &answers, true).unwrap();
        assert!(bold.contains("**Exhibit A**"));
    }

    #[test]
    fn an_undated_pleading_previews_a_placeholder_and_refuses_a_final_render() {
        let (_dir, notice, contents) = washington_pleading(false);
        let answers = std::collections::BTreeMap::new();
        let preview = pleading_body(&notice, &contents, PLEADING_PROFILE, &answers, true).unwrap();
        assert!(preview.contains(UNSIGNED_DATE_PLACEHOLDER));
        let refused =
            pleading_body(&notice, &contents, PLEADING_PROFILE, &answers, false).unwrap_err();
        assert!(refused.contains("signed_on"));
        assert_eq!(
            pleading_signature_dates("no signature block", &notice, false).unwrap(),
            "no signature block"
        );
    }

    #[test]
    fn firm_office_placeholders_fill_from_the_project_or_the_default_brand() {
        let template = "---\njurisdiction: WA\n---\n{{firm.office.address}} {{firm.office.phone}}";
        let mut untouched = std::collections::BTreeMap::new();
        fill_firm_office(
            Path::new("/nonexistent/x.md"),
            "no office here",
            &mut untouched,
        );
        assert!(untouched.is_empty());

        let loose = tempfile::tempdir().unwrap();
        let mut defaults = std::collections::BTreeMap::new();
        defaults.insert(
            "firm.office.email".to_string(),
            "kept@example.com".to_string(),
        );
        fill_firm_office(&loose.path().join("x.md"), template, &mut defaults);
        assert_eq!(defaults["firm.office.email"], "kept@example.com");
        assert!(defaults.contains_key("firm.office.address"), "{defaults:?}");
        assert!(defaults.contains_key("firm.office.phone"), "{defaults:?}");

        let (_dir, notice, _) = washington_pleading(true);
        let mut project = std::collections::BTreeMap::new();
        fill_firm_office(&notice, template, &mut project);
        let mut elsewhere = std::collections::BTreeMap::new();
        fill_firm_office(
            &notice,
            "---\njurisdiction: ZZ\n---\n{{firm.office.address}}",
            &mut elsewhere,
        );
        assert!(project.contains_key("firm.office.address"), "{project:?}");
        assert!(
            elsewhere.contains_key("firm.office.address"),
            "{elsewhere:?}"
        );

        let manifest = notice.parent().unwrap().join("navigator.yaml");
        let text = std::fs::read_to_string(&manifest).unwrap().replacen(
            "  name:",
            "  firm_office: NV\n  name:",
            1,
        );
        std::fs::write(&manifest, text).unwrap();
        let mut named = std::collections::BTreeMap::new();
        fill_firm_office(&notice, template, &mut named);
        let address = named.get("firm.office.address").expect("filled");
        assert!(address.contains("NV"), "{named:?}");
        assert!(!address.contains("WA"), "{named:?}");
    }

    #[test]
    fn the_pleading_profile_reads_its_frame_from_the_document_and_matter() {
        let (dir, notice, contents) = washington_pleading(true);
        let field = |key: &str| (key == "kind").then(|| "pleading".to_owned());
        let (profile, format) = resolve_render_format(&notice, &contents, &field).unwrap();
        assert_eq!(profile, PLEADING_PROFILE);
        assert!(matches!(format, pdf::OutputFormat::Pleading(_)));

        let unframed = dir.path().join("unframed.md");
        let bare = "---\noutput: pleading\npleading_frame: no-such-frame\n---\n\nBody.\n";
        std::fs::write(&unframed, bare).unwrap();
        let output = |key: &str| (key == "output").then(|| PLEADING_PROFILE.to_owned());
        assert_eq!(
            resolve_render_format(&unframed, bare, &output).unwrap_err(),
            ExitCode::from(2)
        );
        assert_eq!(frame(&unframed), ExitCode::from(2));
    }

    #[test]
    fn a_drafting_marker_blocks_a_final_render_but_not_a_preview() {
        let dir = tempfile::tempdir().unwrap();
        let file = will(
            dir.path(),
            "will.md",
            "I give [CONFIRM: amount] to my sister.",
        );
        let contents = &std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            render_validation_gate(&file, contents, None, false),
            Some(ExitCode::from(1))
        );
        assert_eq!(render_validation_gate(&file, contents, None, true), None);
        let composed = Some(contents.as_str());
        assert_eq!(
            render_validation_gate(&file, contents, composed, true),
            None
        );
        assert_eq!(
            read_render_source(&file, false, Some(contents)).unwrap_err(),
            ExitCode::from(1)
        );
    }

    /// An output path that cannot take the bytes refuses after rendering,
    /// and a redline whose staging directory is missing refuses before it.
    #[test]
    fn unwritable_outputs_refuse_the_render_and_the_redline() {
        let dir = tempfile::tempdir().unwrap();
        let first = will(dir.path(), "first.md", "I give my property to my sister.");
        let occupied = dir.path().join("occupied.docx");
        std::fs::create_dir(&occupied).unwrap();
        assert_eq!(
            run(RenderCmd::Word {
                file: first.clone(),
                out: occupied.clone(),
                answers: Vec::new(),
                preview: true,
                redline_against: None,
                redline_author: None,
            }),
            ExitCode::from(2)
        );
        // The render itself is refused too, before any redline is staged.
        assert_eq!(
            run_render(&first, &occupied, &[], "docx", true, false),
            ExitCode::from(2)
        );
        let previous = dir.path().join("previous.docx");
        assert_eq!(
            run_render(&first, &previous, &[], "docx", true, false),
            ExitCode::SUCCESS
        );
        assert_eq!(
            run_word_redline(
                &first,
                &occupied,
                &[],
                true,
                &previous,
                Some("Sample Counsel")
            ),
            ExitCode::from(2)
        );
        assert_eq!(
            run_word_redline(
                &first,
                &dir.path().join("missing").join("redlined.docx"),
                &[],
                true,
                &previous,
                Some("Sample Counsel")
            ),
            ExitCode::from(2)
        );
    }

    /// Each kind of mark is named in the provenance and heads a Word letter.
    #[test]
    fn every_letterhead_mark_renders_a_word_letter() {
        use pdf::LetterheadMark;
        let base = compiled_letterhead(views::brand::BrandKey::Neon).unwrap();
        let logo = LetterheadMark::Png(pdf::firm_logo_png().to_vec());
        for (mark, label) in [
            (logo, "logo"),
            (LetterheadMark::Wordmark, "wordmark"),
            (LetterheadMark::Compiled, "compiled"),
            (LetterheadMark::GuiebShook, "compiled"),
        ] {
            assert_eq!(mark_label(&mark), label);
            let letterhead = pdf::Letterhead {
                mark,
                ..base.letterhead.clone()
            };
            let word = render_notation_artifact(
                Path::new("letter.md"),
                "Plain synthetic words.",
                b"",
                "docx",
                pdf::OutputFormat::Letter(pdf::LetterBlocks::default()),
                &letterhead,
                true,
                false,
            );
            assert!(word.unwrap().starts_with(b"PK"), "{label}");
        }
    }

    /// The matter's counsel signs a redline no flag names an author for.
    #[test]
    fn a_redline_takes_its_author_from_the_matter() {
        let (dir, _, _) = washington_pleading(true);
        let earlier = will(dir.path(), "earlier.md", "I give my property to my sister.");
        let previous = dir.path().join("previous.docx");
        let saved = run_render(&earlier, &previous, &[], "docx", true, false);
        assert_eq!(saved, ExitCode::SUCCESS);
        let notice = will(dir.path(), "later.md", "I give my property to my brother.");
        let out = dir.path().join("redlined.docx");
        let code = run_word_redline(&notice, &out, &[], true, &previous, None);
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(std::fs::read(&out).unwrap().starts_with(b"PK"));
    }

    /// A Washington pleading that overrides its court paper still renders,
    /// with a margin warning, and keeps the matter's exhibit style and
    /// certificate of service in both the PDF and the Word frame.
    #[test]
    fn a_pleading_override_renders_with_a_warning_and_a_word_frame() {
        let (dir, notice, contents) = washington_pleading(true);
        let framed = contents.replace(
            "jurisdiction: WA\n",
            "jurisdiction: WA\npleading_frame: numbered_rail_trial\n",
        );
        std::fs::write(&notice, &framed).unwrap();
        assert_eq!(frame(&notice), ExitCode::SUCCESS);
        let field = |key: &str| (key == "kind").then(|| "pleading".to_owned());
        let (_, format) = resolve_render_format(&notice, &framed, &field).unwrap();
        let compiled = compiled_letterhead(views::brand::BrandKey::GuiebShook).unwrap();
        assert!(compiled.provenance.ends_with("mark=compiled"));
        let word = |body: &str| {
            render_notation_artifact(
                &notice,
                body,
                framed.as_bytes(),
                "docx",
                format.clone(),
                &compiled.letterhead,
                true,
                false,
            )
        };
        assert!(word("Counsel appears.").unwrap().starts_with(b"PK"));
        let error = word("```caption\nnot a field line\n```\n").unwrap_err();
        assert!(error.starts_with("render Word document: "), "{error}");

        let unread = "---\noutput: pleading\npleading_frame: no-such-frame\n---\n\nBody.\n";
        let unframed = dir.path().join("unframed.md");
        std::fs::write(&unframed, unread).unwrap();
        let out = dir.path().join("unframed.pdf");
        assert_eq!(
            run_render(&unframed, &out, &[], "pdf", true, false),
            ExitCode::from(2)
        );
        assert!(!out.exists());
    }

    #[test]
    fn a_pleading_whose_matter_date_is_not_a_day_is_refused() {
        let (dir, notice, _) = washington_pleading(true);
        let manifest = dir.path().join("navigator.yaml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, text.replace("2026-11-12", "2026-13-41")).unwrap();
        let signed = "<!-- counsel-signature -->";
        let error = pleading_signature_dates(signed, &notice, false).unwrap_err();
        assert!(error.contains("signed_on"), "{error}");
        let out = dir.path().join("notice.pdf");
        let code = run_render(&notice, &out, &[], "pdf", true, false);
        assert_eq!(code, ExitCode::FAILURE);
        assert!(!out.exists());
    }

    #[test]
    fn an_unchanged_template_redlines_without_any_difference() {
        let dir = tempfile::tempdir().unwrap();
        let will = will(dir.path(), "will.md", "I give my property to my sister.");
        let previous = dir.path().join("previous.docx");
        let saved = run_render(&will, &previous, &[], "docx", true, false);
        assert_eq!(saved, ExitCode::SUCCESS);
        let out = dir.path().join("same.docx");
        let counsel = Some("Sample Counsel");
        let code = run_word_redline(&will, &out, &[], true, &previous, counsel);
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(std::fs::read(&out).unwrap().starts_with(b"PK"));
    }

    /// A letter needs a readable manifest naming a registered Brand, and
    /// reads its letterhead with the session stored for the Project's host.
    #[tokio::test]
    async fn a_letterhead_read_names_what_the_checkout_or_session_lacks() {
        let _login = crate::projects::test_login::signed_in("http://127.0.0.1:1").await;
        let neon = views::brand::BrandKey::Neon;
        let (base, session) = letterhead_endpoint(neon, Some("http://127.0.0.1:1")).unwrap();
        assert_eq!(base, "http://127.0.0.1:1");
        assert!(session.is_some());
        let absent = letterhead_endpoint(neon, None).unwrap_err();
        assert!(
            absent.contains("no `navigator site login` session"),
            "{absent}"
        );

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("letter.md");
        std::fs::write(&file, "---\nkind: letter\n---\nBody.\n").unwrap();
        let letter = pdf::OutputFormat::Letter(pdf::LetterBlocks::default());
        let refusal = || {
            let identity = resolve_firm_identity(&file, "", &[], &letter, false);
            identity.err().unwrap()
        };
        let manifest = dir.path().join("navigator.yaml");
        let unbranded = "project:\n  name: sample-matter\n  host: unregistered.example.com\n";
        std::fs::write(&manifest, unbranded).unwrap();
        assert!(refusal().contains("unregistered.example.com"));
        std::fs::write(&manifest, b"\xff\xfe").unwrap();
        assert!(refusal().starts_with("read navigator.yaml"));
    }

    #[test]
    fn firm_clauses_that_do_not_resolve_stop_the_render() {
        let dir = tempfile::tempdir().unwrap();
        let absent = dir.path().join("absent.md");
        let draft = Some("---\nkind: will\n---\n{{> clauses/none}}\n");
        let refused = read_render_source(&absent, true, draft);
        assert_eq!(refused.unwrap_err(), ExitCode::from(2));
    }

    /// A deployment that never answers costs one budget: `--ci` refuses and
    /// any other render keeps the compiled frame.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_letterhead_door_ends_within_its_budget() {
        use views::brand::BrandKey;
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_silent_letterhead_door_ends_within_its_budget"
        )) {
            return;
        }
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::any())
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(60)),
            )
            .mount(&server)
            .await;
        std::env::set_var(super::LETTERHEAD_API_BASE_ENV, server.uri());
        let cache = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_CACHE_HOME", cache.path());
        let budget = std::time::Duration::from_millis(20);
        let read = |ci| super::letterhead_within(budget, BrandKey::Neon, None, ci);
        assert!(read(false).is_ok());
        let refused = read(true).err().unwrap();
        assert!(refused.contains("--ci refuses a letter"));
    }

    #[test]
    fn a_letterhead_needs_a_readable_current_session() {
        use views::brand::BrandKey;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("navigator.json");
        let _credentials =
            crate::test_paths::Override::new(&crate::test_paths::CREDENTIALS, file.clone());
        let host = "https://navigator.example.test";
        let read = || super::letterhead_endpoint(BrandKey::Neon, Some(host)).unwrap_err();
        let mut stored = crate::credentials::Credentials::default();
        stored.set(
            host,
            crate::credentials::HostCredential {
                token: "synthetic".into(),
                person_email: None,
                role: None,
                expires_at: 0,
            },
        );
        crate::credentials::save(&file, &stored).unwrap();
        assert!(read().contains("has expired"));
        std::fs::write(&file, "not json").unwrap();
        assert!(read().contains("session could not be read"));
    }

    #[test]
    fn office_placeholders_stay_open_when_the_project_names_no_known_brand() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  name: sample\n  host: navigator.example.test\n  brand: no-such-brand\n",
        )
        .unwrap();
        let mut answers = std::collections::BTreeMap::new();
        let contents = "---\njurisdiction: NV\n---\n\n{{firm.office.address}}\n";
        let letter = dir.path().join("letter.md");
        std::fs::write(&letter, contents).unwrap();
        super::fill_firm_office(&letter, contents, &mut answers);
        assert!(answers.is_empty());
    }

    /// A deployment that answers within the budget frames the render.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_deployment_that_answers_in_time_lends_its_letterhead() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_deployment_that_answers_in_time_lends_its_letterhead"
        )) {
            return;
        }
        let server = wiremock::MockServer::start().await;
        let row = serde_json::json!({
            "brand_key": "vesta", "wordmark": "Sample Estate Planning", "mark": "wordmark",
        });
        let route = "/app/api/brands/vesta/letterhead";
        crate::projects::test_login::answer(&server, "GET", route, 200, row).await;
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", home.path());
        std::env::set_var("XDG_CACHE_HOME", home.path());
        std::env::set_var(LETTERHEAD_API_BASE_ENV, server.uri());
        let vesta = views::brand::BrandKey::Vesta;
        let budget = std::time::Duration::from_secs(30);
        let framed = letterhead_within(budget, vesta, None, false).unwrap();
        assert!(framed.provenance.contains("source=runtime brand=vesta"));
    }
}
