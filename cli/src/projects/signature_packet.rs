//! `navigator project envelope packet`: assemble a Signature Packet from
//! local Markdown documents and passthrough PDFs, resolve where every
//! signature field lands before anything leaves this machine, and, on
//! `--draft`, create the unsent `DocuSign` draft at those positions.
//!
//! Markdown parts render through the same path as `navigator notation pdf`,
//! so each `{{role.signature}}` becomes a signing line carrying its invisible
//! `nlsig-…` anchor. The anchor's rectangle in the rendered part, offset by
//! the pages in front of it, is the field's absolute position. The merged
//! packet is scanned again so a passthrough PDF that happens to carry anchor
//! text, or a lost page, refuses the packet instead of shifting a signature.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, bail, ensure, Context, Result};
use model::project_envelope_fields::{Kind, Position, SignerField};
use serde::{Deserialize, Serialize};

const ANCHOR_PREFIX: &str = "nlsig-";

/// The tab sits where an anchored tab would: at the anchor's left edge,
/// [`TAB_Y_OFFSET`] points above its top, the `anchorYOffset` the portal's
/// anchored envelopes use, so both paths place a field identically.
const TAB_Y_OFFSET: f64 = -6.0;

/// The packet spec a lawyer writes beside the documents.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    /// The `DocuSign` email subject.
    #[serde(default)]
    pub subject: Option<String>,
    pub signers: Vec<Signer>,
    pub parts: Vec<Part>,
    /// Signer-completed fields on one-based pages of the assembled PDF.
    #[serde(default)]
    pub fields: Vec<SignerField>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Signer {
    pub role: String,
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub routing_order: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    /// A `.md` document to render, or a `.pdf` passed through as is.
    /// Relative to the spec's directory.
    pub file: PathBuf,
    /// A tab sheet printed before the part, e.g. `Exhibit A`.
    #[serde(default)]
    pub tab: Option<String>,
}

/// One signature field and where it lands in the packet.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Placement {
    pub role: String,
    pub field: String,
    pub anchor: String,
    pub part: String,
    /// One-based page of the merged packet.
    pub page: usize,
    /// The anchor's rectangle in points from the page's top-left.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// The absolute tab position sent to `DocuSign`, in points.
    pub tab_x: i64,
    pub tab_y: i64,
}

/// The assembled packet: its bytes and every field's position.
#[derive(Debug)]
pub struct Packet {
    pub pdf: Vec<u8>,
    pub pages: usize,
    pub placements: Vec<Placement>,
}

struct Rendered {
    label: String,
    bytes: Vec<u8>,
    /// Declared signing lines, `None` for a passthrough or tab sheet.
    declared: Option<Vec<word::paper::SigningLine>>,
    inputs: Vec<InlineInput>,
}

struct InlineInput {
    anchor: String,
    role: String,
    kind: Kind,
    label: String,
}

impl InlineInput {
    fn at(&self, placement: &Placement) -> Result<SignerField> {
        let position = Position {
            page: placement.page,
            x: u32::try_from(placement.tab_x).context("field is outside the page horizontally")?,
            y: u32::try_from(placement.tab_y).context("field is outside the page vertically")?,
        };
        Ok(SignerField {
            role: self.role.clone(),
            kind: self.kind,
            label: self.label.clone(),
            position: Some(position),
            width: match self.kind {
                Kind::Text | Kind::Number => Some(216),
                _ => None,
            },
            tooltip: None,
            required: true,
            choices: Vec::new(),
            when: None,
        })
    }
}

/// Read the spec, render and merge its parts, and place every field.
///
/// # Errors
/// An unreadable part, a failed render, an undeclared signer role, or any
/// anchor that is missing, repeated, or found outside its own document.
pub fn assemble(spec_path: &Path) -> Result<(Spec, Packet)> {
    let text = std::fs::read_to_string(spec_path)
        .with_context(|| format!("read {}", spec_path.display()))?;
    let mut spec: Spec =
        serde_yaml::from_str(&text).with_context(|| format!("parse {}", spec_path.display()))?;
    ensure!(!spec.parts.is_empty(), "the packet lists no parts");
    ensure!(!spec.signers.is_empty(), "the packet declares no signers");
    let root = spec_path.parent().unwrap_or(Path::new("."));
    let mut rendered = Vec::new();
    for part in &spec.parts {
        if let Some(tab) = &part.tab {
            rendered.push(Rendered {
                label: format!("tab sheet {tab}"),
                bytes: tab_sheet(tab)?,
                declared: None,
                inputs: Vec::new(),
            });
        }
        rendered.push(render_part(&root.join(&part.file), &part.file)?);
    }
    let (packet, inputs) = place(&rendered)?;
    spec.fields.extend(inputs);
    for placement in &packet.placements {
        ensure!(
            spec.signers.iter().any(|s| s.role == placement.role),
            "{} on page {} names role `{}`, which the packet's signers do not declare",
            placement.anchor,
            placement.page,
            placement.role
        );
    }
    validate_fields(&spec, &packet, &spec.fields)?;
    Ok((spec, packet))
}

fn render_part(path: &Path, label: &Path) -> Result<Rendered> {
    let label = label.display().to_string();
    match path.extension().and_then(std::ffi::OsStr::to_str) {
        Some(ext) if ext.eq_ignore_ascii_case("pdf") => {
            let bytes = std::fs::read(path).with_context(|| format!("read {label}"))?;
            pdf::validate_pdf(&bytes).map_err(|e| anyhow!("{label}: {e}"))?;
            Ok(Rendered {
                label,
                bytes,
                declared: None,
                inputs: Vec::new(),
            })
        }
        Some(ext) if ext.eq_ignore_ascii_case("md") => {
            let contents =
                std::fs::read_to_string(path).with_context(|| format!("read {label}"))?;
            let (rewritten, inputs) = inline_inputs(&contents)?;
            let mut declared = declared_lines(&rewritten).map_err(|e| anyhow!("{label}: {e}"))?;
            declared.extend(inputs.iter().map(|input| word::paper::SigningLine {
                anchor: input.anchor.clone(),
                field: "input".into(),
                signer: input.role.clone(),
            }));
            let out = tempfile::Builder::new()
                .prefix("navigator-packet-")
                .suffix(".pdf")
                .tempfile()?;
            let code = crate::notation_render::run_packet_part(path, out.path(), &rewritten);
            ensure!(code == ExitCode::SUCCESS, "{label} did not render");
            Ok(Rendered {
                label,
                bytes: std::fs::read(out.path())?,
                declared: Some(declared),
                inputs,
            })
        }
        _ => bail!("{label}: a packet part is a .md document or a .pdf"),
    }
}

fn placeholder_kind(name: &str) -> Result<Kind> {
    Ok(match name {
        "text" => Kind::Text,
        "number" => Kind::Number,
        "checkbox" => Kind::Checkbox,
        _ => bail!("Unknown packet field kind"),
    })
}

/// Name the document a PDF operation failed on.
fn of<T>(label: &str, result: Result<T, impl std::fmt::Display>) -> Result<T> {
    result.map_err(|error| anyhow!("{label}: {error}"))
}

/// Replace each packet-only placeholder with a measurable PDF marker.
fn inline_inputs(contents: &str) -> Result<(String, Vec<InlineInput>)> {
    let body = rules::frontmatter::split(contents).map_or(contents, |(_, body)| body);
    let prefix_len = contents.len() - body.len();
    let pattern =
        regex::Regex::new(r"\{\{\s*([a-z_]+)\.(text|number|checkbox):([A-Za-z0-9_-]+)\s*\}\}")?;
    let mut inputs = Vec::new();
    let mut rewritten = contents[..prefix_len].to_owned();
    let mut offset = 0;
    for found in pattern.captures_iter(body) {
        let Some(token) = found.get(0) else { continue };
        rewritten.push_str(&body[offset..token.start()]);
        let kind = placeholder_kind(&found[2])?;
        let anchor = word::paper::signature_anchor(&found[1], "input", inputs.len() + 1);
        let _ = write!(rewritten, "<!-- signer-input: {} {anchor} -->", &found[2]);
        inputs.push(InlineInput {
            anchor,
            role: found[1].into(),
            kind,
            label: found[3].into(),
        });
        offset = token.end();
    }
    rewritten.push_str(&body[offset..]);
    Ok((rewritten, inputs))
}

/// The signing lines a Markdown document declares, numbered as the render
/// numbers them.
fn declared_lines(contents: &str) -> Result<Vec<word::paper::SigningLine>, String> {
    let composed = rules::clauses::compile(contents)?;
    let body = rules::frontmatter::split(&composed).map_or(composed.as_str(), |(_, body)| body);
    let marked = word::paper::mark_signing_lines(body);
    Ok(marked
        .match_indices("<!--")
        .filter_map(|(start, _)| {
            let end = marked[start..].find("-->")? + start + 3;
            word::paper::signing_line(&marked[start..end])
        })
        .collect())
}

fn tab_sheet(label: &str) -> Result<Vec<u8>> {
    let sheet = pdf::render(&format!(
        "#align(center + horizon)[#text(size: 28pt)[{}]]",
        pdf::escape_typst_markup(label)
    ));
    of(&format!("render tab sheet {label}"), sheet)
}

/// Merge the parts and place every declared field at its absolute page and
/// position.
fn place(parts: &[Rendered]) -> Result<(Packet, Vec<SignerField>)> {
    let mut placements = Vec::new();
    let mut ranges = Vec::new();
    let mut offset = 0;
    for part in parts {
        let pages = of(&part.label, pdf::page_count(&part.bytes))?;
        ranges.push(offset..offset + pages);
        if let Some(declared) = &part.declared {
            let found = of(&part.label, pdf::tokens(&part.bytes, ANCHOR_PREFIX))?;
            placements.extend(check_part(&part.label, declared, &found, offset)?);
        }
        offset += pages;
    }
    let mut pdf = parts[0].bytes.clone();
    for part in &parts[1..] {
        pdf = of("merge", pdf::append_document(&pdf, &part.bytes))?;
    }
    let pages = of("merged packet", pdf::page_count(&pdf))?;
    ensure!(
        pages == offset,
        "the merged packet has {pages} pages, expected {offset}"
    );

    // The merged scan catches anchor text in a passthrough PDF and any
    // anchor the merge moved off its document's pages.
    let merged = of("merged packet", pdf::tokens(&pdf, ANCHOR_PREFIX))?;
    for token in &merged {
        let page = token.page_index + 1;
        let owner = ranges
            .iter()
            .position(|range| range.contains(&token.page_index))
            .map_or("no part", |i| parts[i].label.as_str());
        ensure!(
            placements
                .iter()
                .any(|p| p.anchor == token.text && p.page == page && p.part == owner),
            "anchor text {} appears on page {page} ({owner}), where no declared field puts it",
            token.text
        );
    }
    let (carried, expected) = (merged.len(), placements.len());
    ensure!(
        carried == expected,
        "the merged packet carries {carried} anchors, expected {expected}"
    );
    let mut inputs = Vec::new();
    for (part, range) in parts.iter().zip(ranges) {
        for input in &part.inputs {
            let placement = placements
                .iter()
                .find(|p| p.anchor == input.anchor && range.contains(&(p.page - 1)))
                .ok_or_else(|| anyhow!("{}: field placement was lost", input.label))?;
            inputs.push(input.at(placement)?);
        }
    }
    placements.retain(|placement| placement.field != "input");
    Ok((
        Packet {
            pdf,
            pages,
            placements,
        },
        inputs,
    ))
}

/// Each declared line's anchor must appear in its rendered document exactly
/// once, and nothing undeclared may.
fn check_part(
    label: &str,
    declared: &[word::paper::SigningLine],
    found: &[pdf::TextToken],
    offset: usize,
) -> Result<Vec<Placement>> {
    if let Some(extra) = found
        .iter()
        .find(|t| !declared.iter().any(|line| line.anchor == t.text))
    {
        bail!(
            "{label}: anchor {} is in the rendered PDF but declared by no signature block",
            extra.text
        );
    }
    declared
        .iter()
        .map(|line| {
            let hits: Vec<&pdf::TextToken> =
                found.iter().filter(|t| t.text == line.anchor).collect();
            let [hit] = hits.as_slice() else {
                bail!(
                    "{label}: anchor {} appears {} times in the rendered PDF; it must appear exactly once",
                    line.anchor,
                    hits.len()
                );
            };
            let rect = hit
                .rect
                .ok_or_else(|| anyhow!("{label}: anchor {} cannot be measured", line.anchor))?;
            Ok(Placement {
                role: line.signer.clone(),
                field: line.field.clone(),
                anchor: line.anchor.clone(),
                part: label.to_owned(),
                page: offset + hit.page_index + 1,
                x: round(rect.x),
                y: round(rect.y),
                width: round(rect.width),
                height: round(rect.height),
                tab_x: points(rect.x),
                tab_y: points(rect.y + TAB_Y_OFFSET),
            })
        })
        .collect()
}

fn round(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

#[allow(clippy::cast_possible_truncation)]
fn points(value: f64) -> i64 {
    value.round().max(0.0) as i64
}

/// The placement table the lawyer checks before creating the draft.
#[must_use]
pub fn table(placements: &[Placement]) -> String {
    let mut table = comfy_table::Table::new();
    table.load_style(comfy_table::presets::ASCII_MARKDOWN);
    table.set_header(["role", "field", "page", "x", "y", "part"]);
    for p in placements {
        table.add_row([
            p.role.clone(),
            p.field.clone(),
            p.page.to_string(),
            format!("{:.2}", p.x),
            format!("{:.2}", p.y),
            p.part.clone(),
        ]);
    }
    table.to_string()
}

/// The `/app/api/envelopes` request body for the unsent draft.
#[must_use]
pub fn draft_request(spec: &Spec, packet: &Packet, document_name: &str) -> serde_json::Value {
    use base64::Engine as _;
    let signers: Vec<Signer> = spec
        .signers
        .iter()
        .zip(1..)
        .map(|(signer, order)| Signer {
            routing_order: Some(signer.routing_order.unwrap_or(order)),
            ..signer.clone()
        })
        .collect();
    let mut request = serde_json::json!({
        "subject": spec.subject.as_deref().unwrap_or("Documents for signature"),
        "document_name": document_name,
        "document_base64": base64::engine::general_purpose::STANDARD.encode(&packet.pdf),
        "signers": signers,
        "tabs": packet.placements.iter().map(|p| serde_json::json!({
            "role": p.role,
            "field": p.field,
            "label": p.anchor,
            "page": p.page,
            "x": p.tab_x,
            "y": p.tab_y,
        })).collect::<Vec<_>>(),
    });
    if !spec.fields.is_empty() {
        request["fields"] = serde_json::json!(spec.fields);
    }
    request
}

/// `navigator project envelope packet SPEC [--out PDF] [--draft]`.
pub async fn run(
    host: Option<&str>,
    spec_path: &Path,
    out: Option<&Path>,
    draft: bool,
) -> ExitCode {
    match run_inner(host, spec_path, out, draft).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator project envelope packet: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run_inner(
    host: Option<&str>,
    spec_path: &Path,
    out: Option<&Path>,
    draft: bool,
) -> Result<()> {
    let (spec, packet) = assemble(spec_path)?;
    let out = out.map_or_else(|| spec_path.with_extension("pdf"), Path::to_path_buf);
    std::fs::write(&out, &packet.pdf).with_context(|| format!("write {}", out.display()))?;
    let mut table = table(&packet.placements);
    let mut report = serde_json::json!({
        "pdf": out.file_name().map(|n| n.to_string_lossy()),
        "pages": packet.pages,
        "placements": packet.placements,
    });
    if !spec.fields.is_empty() {
        table.push_str("\n\n");
        table.push_str(&input_field_table(&spec.fields));
        report["fields"] = serde_json::json!(spec.fields);
    }
    let json_path = out.with_extension("placements.json");
    std::fs::write(&json_path, serde_json::to_string_pretty(&report)?)?;
    std::fs::write(out.with_extension("placements.md"), format!("{table}\n"))?;
    println!("{table}");
    println!(
        "{} pages → {}; placements in {}",
        packet.pages,
        out.display(),
        json_path.display()
    );
    if !draft {
        println!("check the placements, then create the unsent DocuSign draft with --draft");
        return Ok(());
    }
    let name = out
        .file_name()
        .unwrap_or("packet.pdf".as_ref())
        .to_string_lossy();
    submit_draft(host, None, draft_request(&spec, &packet, &name), false).await
}

/// Prepare a reviewed Project PDF, with anchor roles or absolute field positions.
#[allow(clippy::too_many_arguments)] // Each flag of `project envelope prepare-pdf`.
pub async fn prepare_pdf(
    host: Option<&str>,
    project: &str,
    path: &Path,
    signers: &[String],
    anchors: &[String],
    open: bool,
    filing: bool,
    onboarding: Option<&str>,
) -> ExitCode {
    prepare_pdf_with_fields(
        host,
        project,
        path,
        signers,
        anchors,
        open,
        filing,
        onboarding,
        PdfFieldOptions::default(),
    )
    .await
}

/// Extra field placements for an unsent Project PDF draft.
#[derive(Default)]
pub struct PdfFieldOptions<'a> {
    pub spec: Option<&'a Path>,
    pub dry_run: bool,
    pub service_proof: bool,
}

/// Prepare or preview a reviewed Project PDF with its signer-completed fields.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_pdf_with_fields(
    host: Option<&str>,
    project: &str,
    path: &Path,
    signers: &[String],
    anchors: &[String],
    open: bool,
    filing: bool,
    onboarding: Option<&str>,
    options: PdfFieldOptions<'_>,
) -> ExitCode {
    let result = async {
        let name = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| anyhow!("Give the reviewed PDF a filename"))?;
        let pdf = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
        let (mut spec, packet) = reviewed_pdf(name, pdf, signers, anchors)?;
        let field_spec = read_field_spec(options.spec, &spec, &packet)?;
        spec.fields = field_spec.fields;
        if options.dry_run || options.spec.is_some() {
            println!("{}", table(&packet.placements));
            if let Some(form) = &field_spec.reviewed_form {
                println!(
                    "{} form {} revision {}",
                    form.court_profile, form.form_id, form.revision
                );
            }
            if !spec.fields.is_empty() {
                println!("{}", input_field_table(&spec.fields));
            }
        }
        if options.dry_run {
            return Ok(());
        }
        let mut request = draft_request(&spec, &packet, name);
        if let Some(reviewed_form) = field_spec.reviewed_form {
            request["reviewed_form"] = serde_json::json!(reviewed_form);
        }
        if filing {
            request["filing"] = serde_json::json!(true);
        }
        if options.service_proof {
            request["service_proof"] = serde_json::json!(true);
        }
        if let Some(retainer) = onboarding {
            request["kind"] = serde_json::json!("onboarding");
            request["retainer"] = serde_json::json!(onboarding_retainer(retainer)?);
        }
        submit_draft(host, Some(project), request, open).await
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator project envelope prepare-pdf: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn read_field_spec(
    path: Option<&Path>,
    packet_spec: &Spec,
    packet: &Packet,
) -> Result<model::project_envelope_fields::FieldSpec> {
    let Some(path) = path else {
        validate_fields(packet_spec, packet, &[])?;
        return Ok(model::project_envelope_fields::FieldSpec::default());
    };
    let contents =
        std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let spec: model::project_envelope_fields::FieldSpec =
        serde_yaml::from_str(&contents).with_context(|| format!("parse {}", path.display()))?;
    if let Some(reviewed_form) = &spec.reviewed_form {
        reviewed_form
            .validate(&packet.pdf)
            .map_err(anyhow::Error::msg)?;
    }
    validate_fields(packet_spec, packet, &spec.fields)?;
    Ok(spec)
}

fn validate_fields(spec: &Spec, packet: &Packet, fields: &[SignerField]) -> Result<()> {
    model::project_envelope_fields::validate(fields, packet.pages, |role| {
        spec.signers.iter().any(|signer| signer.role == role)
    })
    .map_err(anyhow::Error::msg)?;
    verify_pdf_geometry(packet, fields)
}

fn verify_pdf_geometry(packet: &Packet, fields: &[SignerField]) -> Result<()> {
    use pdf::signing::FixedPlacement;

    let signature_tabs = packet
        .placements
        .iter()
        .map(|tab| {
            let range = || format!("{}: outside page {}", tab.anchor, tab.page);
            Ok(FixedPlacement {
                label: &tab.anchor,
                page: tab.page,
                x: u32::try_from(tab.tab_x).with_context(range)?,
                y: u32::try_from(tab.tab_y).with_context(range)?,
                width: None,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let signer_fields = fields.iter().flat_map(|field| {
        field.placements().map(|(_, position)| FixedPlacement {
            label: &field.label,
            page: position.page,
            x: position.x,
            y: position.y,
            width: field.width,
        })
    });
    pdf::signing::validate_fixed_placements(
        &packet.pdf,
        signature_tabs.into_iter().chain(signer_fields),
    )
    .map_err(anyhow::Error::msg)
}

fn input_field_table(fields: &[SignerField]) -> String {
    let mut table = comfy_table::Table::new();
    table.load_style(comfy_table::presets::ASCII_MARKDOWN);
    table.set_header(["Signer", "Field", "Type", "Page", "X", "Y", "Width"]);
    for field in fields {
        for (choice, position) in field.placements() {
            let label = choice.map_or_else(
                || field.label.clone(),
                |value| format!("{} ({value})", field.label),
            );
            table.add_row([
                field.role.clone(),
                label,
                field.kind.label().to_owned(),
                position.page.to_string(),
                position.x.to_string(),
                position.y.to_string(),
                field
                    .width
                    .map_or_else(String::new, |width| width.to_string()),
            ]);
        }
    }
    table.to_string()
}

/// The retainer an engagement letter's PDF was generated from: named
/// directly as `<key>@<n>`, or read from the onboarding draft (or compiled
/// snapshot) the PDF was rendered from. Empty means no retainer.
fn onboarding_retainer(source: &str) -> Result<Option<String>> {
    if source.is_empty() {
        return Ok(None);
    }
    let path = Path::new(source);
    if !path.is_file() {
        return Ok(Some(source.to_string()));
    }
    let contents = std::fs::read_to_string(path).with_context(|| format!("read {source}"))?;
    let pin = rules::retainers::pinned(&contents)
        .ok_or_else(|| anyhow!("{source} pins no retainer; name it as <key>@<n>"))?;
    Ok(Some(pin.label()))
}

#[allow(clippy::too_many_lines)] // Coordinate and anchored placement validate the same PDF and signer set.
fn reviewed_pdf(
    name: &str,
    pdf: Vec<u8>,
    coordinates: &[String],
    anchors: &[String],
) -> Result<(Spec, Packet)> {
    pdf::validate_pdf(&pdf).map_err(|e| anyhow!("{e}"))?;
    let pages = of(name, pdf::page_count(&pdf))?;
    let mut signers = Vec::new();
    let mut placements = Vec::new();
    if anchors.is_empty() {
        for entry in coordinates {
            let (email, position) = entry
                .split_once('=')
                .ok_or_else(|| anyhow!("Use --sign EMAIL=PAGE,X,Y"))?;
            let mut position = position.split(',');
            let page: usize = position
                .next()
                .unwrap_or_default()
                .parse()
                .context("Missing page")?;
            let x: u32 = position
                .next()
                .ok_or_else(|| anyhow!("Missing x"))?
                .parse()?;
            let y: u32 = position
                .next()
                .ok_or_else(|| anyhow!("Missing y"))?
                .parse()?;
            ensure!(
                (1..=pages).contains(&page) && position.next().is_none(),
                "Use a page from 1 to {pages} and an x and y position"
            );
            let role = if let Some(signer) = signers
                .iter()
                .find(|signer: &&Signer| signer.email.eq_ignore_ascii_case(email))
            {
                signer.role.clone()
            } else {
                let role = format!("signer-{}", signers.len() + 1);
                signers.push(email_signer(&role, email));
                role
            };
            let anchor = word::paper::signature_anchor(&role, "signature", placements.len() + 1);
            placements.push(Placement {
                role,
                field: "signature".into(),
                anchor,
                part: name.into(),
                page,
                x: f64::from(x),
                y: f64::from(y),
                width: 0.0,
                height: 0.0,
                tab_x: i64::from(x),
                tab_y: i64::from(y),
            });
        }
    } else {
        for entry in anchors {
            let (role, email) = entry
                .split_once('=')
                .ok_or_else(|| anyhow!("Use --anchor ROLE=EMAIL"))?;
            ensure!(
                !role.is_empty() && !signers.iter().any(|s: &Signer| s.role == role),
                "Bind each anchor role exactly once"
            );
            signers.push(email_signer(role, email));
        }
        let found = of(name, pdf::tokens(&pdf, ANCHOR_PREFIX))?;
        let declared = found
            .iter()
            .map(|token| {
                let text = token.text.strip_prefix(ANCHOR_PREFIX).unwrap_or_default();
                let parts: Vec<_> = text.rsplitn(3, '-').collect();
                let [number, field, role] = parts.as_slice() else {
                    bail!(
                        "Malformed signature anchor on page {}",
                        token.page_index + 1
                    );
                };
                ensure!(
                    number.parse::<usize>().is_ok_and(|n| n > 0)
                        && matches!(*field, "signature" | "initials" | "date")
                        && signers.iter().any(|signer| signer.role == *role),
                    "Malformed or unbound signature anchor on page {}",
                    token.page_index + 1
                );
                Ok(word::paper::SigningLine {
                    signer: (*role).into(),
                    field: (*field).into(),
                    anchor: token.text.clone(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        placements = check_part(name, &declared, &found, 0)?;
    }
    ensure!(
        !signers.is_empty()
            && signers.iter().all(|signer| {
                signer.email.contains('@')
                    && placements.iter().any(|placement| {
                        placement.role == signer.role
                            && matches!(placement.field.as_str(), "signature" | "initials")
                    })
            }),
        "Each Person email needs at least one signature or initials field"
    );
    let spec = Spec {
        subject: None,
        signers,
        parts: Vec::new(),
        fields: Vec::new(),
    };
    Ok((
        spec,
        Packet {
            pdf,
            pages,
            placements,
        },
    ))
}

fn email_signer(role: &str, email: &str) -> Signer {
    Signer {
        role: role.into(),
        name: String::new(),
        email: email.trim().into(),
        routing_order: None,
    }
}

async fn submit_draft(
    host: Option<&str>,
    project: Option<&str>,
    mut request: serde_json::Value,
    open: bool,
) -> Result<()> {
    let (base, token) = crate::remote::resolve(host)?;
    if let Some(code) = project {
        request["project_id"] =
            serde_json::json!(super::surfaces::resolve_project_id(&base, &token, code).await?);
    }
    let client = crate::remote::authenticated_client_builder(&base)?
        .timeout(std::time::Duration::from_secs(120))
        .build()?;
    let response = client
        .post(format!("{base}/app/api/envelopes"))
        .bearer_auth(token)
        .json(&request)
        .send()
        .await
        .context("create the DocuSign draft")?;
    let status = response.status();
    let value: serde_json::Value = response.json().await.unwrap_or_default();
    ensure!(
        status.is_success(),
        "{status}: {}",
        value["message"].as_str().unwrap_or("refused")
    );
    println!(
        "created unsent draft {} (status: {})",
        value["envelopeId"].as_str().unwrap_or_default(),
        value["status"].as_str().unwrap_or_default()
    );
    if request.get("fields").is_some() {
        match value["fieldsVerified"].as_bool() {
            Some(true) => println!("DocuSign confirmed the field types and positions."),
            Some(false) => eprintln!("DocuSign returned different field placements. Review the saved draft before sending."),
            None => eprintln!("DocuSign field readback is unavailable. Review the saved draft before sending."),
        }
    }
    if let Some(digest) = value["reviewDigest"].as_str() {
        println!("Review the exact PDF, declarant, and fields before approving the service proof.");
        println!("{}", serde_json::to_string_pretty(&value["review"])?);
        println!("Review digest: {digest}");
        return Ok(());
    }
    if let Some(url) = value["senderViewUrl"].as_str() {
        println!("review and send in DocuSign: {url}");
        if open {
            let review = url::Url::parse(url)?;
            ensure!(
                review.scheme() == "https",
                "Expected a secure DocuSign review URL"
            );
            if !crate::host::open_browser(url) {
                println!("Open the printed URL to review the recorded draft.");
            }
        }
    } else {
        println!("Open the recorded draft in DocuSign to review it.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reviewed_pdf_dry_run_places_inputs_without_contacting_the_site() {
        let server = wiremock::MockServer::start().await;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("synthetic.pdf");
        let spec = temp.path().join("fields.yaml");
        let bytes = pdf::render("Synthetic page\n#pagebreak()\nSecond page").unwrap();
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(
            &spec,
            format!(
                "reviewed_form:\n  court_profile: sample-court\n  form_id: SAMPLE-01\n  revision: '1'\n  sha256: {}\n\
                 fields:\n  - role: signer-1\n    kind: phone\n    label: callback\n\
                 \x20   position: {{page: 2, x: 80, y: 140}}\n",
                model::documents::sha256_hex(&bytes),
            ),
        )
        .unwrap();
        let result = prepare_pdf_with_fields(
            Some(&server.uri()),
            "synthetic",
            &path,
            &["signer@example.invalid=1,90,140".to_owned()],
            &[],
            false,
            false,
            None,
            PdfFieldOptions {
                spec: Some(&spec),
                dry_run: true,
                service_proof: false,
            },
        )
        .await;
        assert_eq!(result, ExitCode::SUCCESS);
        std::fs::write(&path, pdf::render("Revised synthetic PDF").unwrap()).unwrap();
        let result = prepare_pdf_with_fields(
            Some(&server.uri()),
            "synthetic",
            &path,
            &["signer@example.invalid=1,90,140".to_owned()],
            &[],
            false,
            false,
            None,
            PdfFieldOptions {
                spec: Some(&spec),
                dry_run: false,
                service_proof: false,
            },
        )
        .await;
        assert_eq!(result, ExitCode::FAILURE);
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[test]
    fn a_reviewed_pdf_draft_keeps_the_bytes_and_binds_two_roles_without_sending() {
        let bytes =
            pdf::render("nlsig-client-signature-1\n\nnlsig-co-counsel-signature-1").unwrap();
        let (spec, packet) = reviewed_pdf(
            "notice.pdf",
            bytes.clone(),
            &[],
            &[
                "client=client@example.test".into(),
                "co-counsel=counsel@example.test".into(),
            ],
        )
        .unwrap();
        assert_eq!(packet.pdf, bytes);
        assert_eq!(spec.signers.len(), 2);
        assert_eq!(packet.placements.len(), 2);
        assert!(reviewed_pdf(
            "notice.pdf",
            bytes,
            &[],
            &["client=client@example.test".into()],
        )
        .is_err());
        let bytes = pdf::render("A single reviewed page").unwrap();
        let (_, packet) = reviewed_pdf(
            "notice.pdf",
            bytes.clone(),
            &["client@example.test=1,40,150".into()],
            &[],
        )
        .unwrap();
        assert_eq!(packet.placements[0].page, 1);
        assert_eq!(packet.placements[0].tab_y, 150);
        let rendered = table(&packet.placements);
        assert!(rendered.starts_with("| role"), "{rendered}");
        assert_eq!(
            rendered.lines().count(),
            3,
            "a header, its rule and one placement"
        );
        assert!(reviewed_pdf(
            "notice.pdf",
            bytes,
            &["client@example.test=2,40,150".into()],
            &[]
        )
        .is_err());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_reviewed_onboarding_pdf_becomes_an_unsent_draft_pinned_to_its_retainer() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let base = server.uri();
        let _login = crate::projects::test_login::signed_in(&base).await;
        let project = uuid::Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([{"id": project, "code": "sample-matter"}])),
            )
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let letter = dir.path().join("engagement-letter.pdf");
        std::fs::write(&letter, pdf::render("A single reviewed page").unwrap()).unwrap();
        let draft = dir.path().join("onboarding.md");
        std::fs::write(
            &draft,
            "---\nkind: onboarding\nretainer: a_b_retainer@1\n---\n",
        )
        .unwrap();
        let unpinned = dir.path().join("unpinned.md");
        std::fs::write(&unpinned, "---\nkind: onboarding\n---\n").unwrap();
        let prepare = |onboarding: Option<String>, filing: bool| {
            let (letter, base) = (letter.clone(), base.clone());
            async move {
                prepare_pdf(
                    Some(&base),
                    "sample-matter",
                    &letter,
                    &["client@example.test=1,40,150".into()],
                    &[],
                    false,
                    filing,
                    onboarding.as_deref(),
                )
                .await
            }
        };

        // The retainer is named outright, read from the draft that pins it, or left off.
        assert_eq!(onboarding_retainer("").unwrap(), None);
        assert_eq!(
            onboarding_retainer("a_b_retainer@2").unwrap().as_deref(),
            Some("a_b_retainer@2")
        );
        assert_eq!(
            onboarding_retainer(draft.to_str().unwrap())
                .unwrap()
                .as_deref(),
            Some("a_b_retainer@1")
        );
        assert!(onboarding_retainer(unpinned.to_str().unwrap()).is_err());

        Mock::given(method("POST"))
            .and(path("/app/api/envelopes"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "envelopeId": "synthetic-envelope", "status": "created",
                "senderViewUrl": "https://docusign.example.test/review",
            })))
            .expect(2)
            .mount(&server)
            .await;
        assert_eq!(
            prepare(Some(draft.to_string_lossy().into_owned()), false).await,
            ExitCode::SUCCESS
        );
        assert_eq!(prepare(None, true).await, ExitCode::SUCCESS);
        let sent: Vec<serde_json::Value> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request| request.method.as_str() == "POST")
            .map(|request| serde_json::from_slice(&request.body).unwrap())
            .collect();
        assert_eq!(sent[0]["kind"], "onboarding");
        assert_eq!(sent[0]["retainer"], "a_b_retainer@1");
        assert_eq!(sent[0]["project_id"], serde_json::json!(project));
        assert_eq!(sent[1]["filing"], true);
        assert!(sent[1].get("kind").is_none());

        // An unpinned draft, a missing PDF and a refused draft all fail.
        assert_eq!(
            prepare(Some(unpinned.to_string_lossy().into_owned()), false).await,
            ExitCode::FAILURE
        );
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([{"id": project, "code": "sample-matter"}])),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/envelopes"))
            .respond_with(
                ResponseTemplate::new(422)
                    .set_body_json(serde_json::json!({"message": "no signer"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(prepare(None, false).await, ExitCode::FAILURE);
        std::fs::remove_file(&letter).unwrap();
        assert_eq!(prepare(None, false).await, ExitCode::FAILURE);
    }

    #[test]
    fn a_reviewed_pdf_refuses_each_malformed_placement_or_anchor_binding() {
        let page = pdf::render("A single reviewed page").unwrap();
        let refused = |sign: &[&str], anchors: &[&str], bytes: &[u8]| {
            let sign: Vec<String> = sign.iter().map(|s| (*s).to_owned()).collect();
            let anchors: Vec<String> = anchors.iter().map(|s| (*s).to_owned()).collect();
            reviewed_pdf("notice.pdf", bytes.to_vec(), &sign, &anchors)
                .unwrap_err()
                .to_string()
        };
        assert!(refused(&["client@example.test"], &[], &page).contains("EMAIL=PAGE,X,Y"));
        assert!(refused(&["client@example.test=1"], &[], &page).contains("Missing x"));
        assert!(refused(&["client@example.test=1,40"], &[], &page).contains("Missing y"));
        assert!(refused(&["client@example.test=1,40,150,9"], &[], &page).contains("page from 1"));
        assert!(refused(&["not-an-email=1,40,150"], &[], &page).contains("Person email"));
        assert!(refused(&[], &[], &page).contains("Person email"));
        assert!(refused(&[], &["client"], &page).contains("ROLE=EMAIL"));
        assert!(refused(
            &[],
            &["client=a@example.test", "client=b@example.test"],
            &page
        )
        .contains("exactly once"));
        let unbound = pdf::render("nlsig-witness-signature-1").unwrap();
        assert!(refused(&[], &["client=client@example.test"], &unbound).contains("unbound"));
        let malformed = pdf::render("nlsig-client").unwrap();
        assert!(refused(&[], &["client=client@example.test"], &malformed).contains("Malformed"));
        assert!(!refused(&["client@example.test=1,40,150"], &[], b"not a pdf").is_empty());

        // One email signing twice keeps a single role.
        let (spec, packet) = reviewed_pdf(
            "notice.pdf",
            page,
            &[
                "client@example.test=1,40,150".into(),
                "CLIENT@example.test=1,40,300".into(),
            ],
            &[],
        )
        .unwrap();
        assert_eq!(spec.signers.len(), 1);
        assert_eq!(packet.placements.len(), 2);
        assert!(packet.placements.iter().all(|p| p.role == "signer-1"));
    }

    #[tokio::test]
    async fn a_packet_draft_posts_the_placements_and_reports_the_field_readback() {
        use wiremock::matchers::{method, path};
        let server = wiremock::MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "minutes.md", MINUTES.as_bytes());
        let path_with_fields = spec(dir.path(), "  - file: minutes.md\n");
        let source = std::fs::read_to_string(&path_with_fields).unwrap();
        std::fs::write(
            &path_with_fields,
            source
                + "fields:\n  - role: manager\n    kind: text\n    label: city\n    position: {page: 1, x: 72, y: 600}\n",
        )
        .unwrap();
        for verified in [Some(true), Some(false), None] {
            server.reset().await;
            let mut body = serde_json::json!({"envelopeId": "env-1", "status": "created"});
            if let Some(verified) = verified {
                body["fieldsVerified"] = verified.into();
            }
            wiremock::Mock::given(method("POST"))
                .and(path("/app/api/envelopes"))
                .respond_with(wiremock::ResponseTemplate::new(201).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
            assert_eq!(
                run(Some(&server.uri()), &path_with_fields, None, true).await,
                ExitCode::SUCCESS
            );
            let sent: serde_json::Value =
                serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
            assert_eq!(sent["document_name"], "packet.pdf");
            assert_eq!(sent["tabs"][0]["role"], "manager");
            assert_eq!(sent["fields"][0]["label"], "city");
        }
        assert!(dir.path().join("packet.pdf").is_file());
        assert!(dir.path().join("packet.placements.md").is_file());
        // A missing spec fails the command.
        assert_eq!(
            run(None, &dir.path().join("absent.yaml"), None, false).await,
            ExitCode::FAILURE
        );
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) {
        std::fs::write(dir.join(name), bytes).expect("write fixture");
    }

    fn spec(dir: &Path, parts: &str) -> PathBuf {
        let path = dir.join("packet.yaml");
        std::fs::write(
            &path,
            format!(
                "signers:\n  - role: manager\n    name: Pat Sample\n    email: pat@example.com\n\
                 parts:\n{parts}"
            ),
        )
        .expect("write spec");
        path
    }

    const MINUTES: &str = "Resolved, as stated.\n\n{{manager.signature}}\n\n{{manager.date}}\n";

    #[test]
    fn a_passthrough_then_markdown_places_the_signature_on_the_markdown_page() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(dir.path(), "minutes.md", MINUTES.as_bytes());
        let exhibit = pdf::render("An exhibit page.").expect("exhibit");
        write(dir.path(), "exhibit.pdf", &exhibit);
        let path = spec(dir.path(), "  - file: exhibit.pdf\n  - file: minutes.md\n");

        let (_, packet) = assemble(&path).expect("assemble");
        assert_eq!(packet.pages, 2);
        let fields: Vec<(&str, &str, usize)> = packet
            .placements
            .iter()
            .map(|p| (p.role.as_str(), p.field.as_str(), p.page))
            .collect();
        assert_eq!(
            fields,
            [("manager", "signature", 2), ("manager", "date", 2)]
        );

        // The coordinates are the anchor's rect in the rendered document,
        // unmoved by the exhibit in front of it: the plain frame's one-inch
        // left margin, the date line below the signature line.
        let signature = &packet.placements[0];
        let date = &packet.placements[1];
        assert!((signature.x - 72.0).abs() < 1.0, "x = {}", signature.x);
        assert!(
            signature.y > 72.0 && signature.y < 792.0 - 72.0,
            "y = {}",
            signature.y
        );
        assert!(date.y > signature.y, "the date sits below the signature");
        assert_eq!(signature.tab_x, 72);
        assert_eq!(signature.tab_y, points(signature.y - 6.0));
        let merged = pdf::tokens(&packet.pdf, ANCHOR_PREFIX).expect("merged tokens");
        let rect = merged[0].rect.expect("measurable");
        assert_eq!(merged[0].page_index, 1);
        assert!(
            (rect.y - signature.y).abs() < 0.01,
            "merge keeps the position"
        );

        let request = draft_request(&spec_of(&path), &packet, "packet.pdf");
        assert_eq!(request["tabs"][0]["page"], 2);
        assert_eq!(request["signers"][0]["routing_order"], 1);
    }

    #[test]
    fn a_tab_sheet_precedes_its_part_and_number_and_checkbox_inputs_are_placed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let minutes = format!(
            "{MINUTES}\nShares: {{{{manager.number:shares}}}}\n\nAgree: {{{{manager.checkbox:agree}}}}\n"
        );
        write(dir.path(), "minutes.md", minutes.as_bytes());
        write(
            dir.path(),
            "exhibit.pdf",
            &pdf::render("An exhibit page.").expect("exhibit"),
        );
        let path = spec(
            dir.path(),
            "  - file: exhibit.pdf\n    tab: Exhibit A\n  - file: minutes.md\n",
        );
        let (assembled, packet) = assemble(&path).expect("assemble");
        assert_eq!(packet.pages, 3, "the tab sheet adds a page");
        assert!(packet.placements.iter().all(|p| p.page == 3));
        let kinds: Vec<(&str, Option<u32>)> = assembled
            .fields
            .iter()
            .map(|field| (field.label.as_str(), field.width))
            .collect();
        assert_eq!(kinds, [("shares", Some(216)), ("agree", None)]);

        write(dir.path(), "notes.txt", b"not a packet part");
        let path = spec(dir.path(), "  - file: notes.txt\n");
        let error = assemble(&path).unwrap_err().to_string();
        assert!(error.contains("a .md document or a .pdf"), "{error}");
    }

    fn spec_of(path: &Path) -> Spec {
        serde_yaml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn packet_preview_reports_signer_fields_on_the_merged_document() {
        let dir = tempfile::tempdir().unwrap();
        let text = format!(
            "{MINUTES}\nName: {{{{manager.text:printed_name}}}}\n\nCity: {{{{manager.text:city}}}}\n\nAddress: {{{{manager.text:address}}}}\n"
        );
        write(dir.path(), "minutes.md", text.as_bytes());
        write(
            dir.path(),
            "exhibit.pdf",
            &pdf::render("An exhibit page.").unwrap(),
        );
        let path = spec(dir.path(), "  - file: exhibit.pdf\n  - file: minutes.md\n");
        let source = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            source + "fields:\n  - role: manager\n    kind: text\n    label: explanation\n    position: {page: 2, x: 72, y: 180}\n    width: 144\n",
        )
        .unwrap();
        let output = dir.path().join("packet.pdf");
        super::run_inner(None, &path, Some(&output), false)
            .await
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(
            &std::fs::read(output.with_extension("placements.json")).unwrap(),
        )
        .unwrap();
        let fields = report["fields"].as_array().unwrap();
        assert_eq!(fields.len(), 4);
        for field in fields {
            assert_eq!(field["position"]["page"], 2);
            assert_eq!(field["required"], true);
            assert_eq!(field["kind"], "text");
        }
        let table = std::fs::read_to_string(output.with_extension("placements.md")).unwrap();
        assert!(table.contains("explanation"));
        let (spec, packet) = assemble(&path).unwrap();
        let draft = draft_request(&spec, &packet, "packet.pdf");
        assert_eq!(draft["fields"], report["fields"]);
        assert_eq!(draft["tabs"][0]["field"], "signature");
    }

    #[test]
    fn anchor_text_inside_a_passthrough_pdf_refuses_the_packet() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(dir.path(), "minutes.md", MINUTES.as_bytes());
        let stray = pdf::render("nlsig-manager-signature-1").expect("stray");
        write(dir.path(), "letter.pdf", &stray);
        let path = spec(dir.path(), "  - file: minutes.md\n  - file: letter.pdf\n");
        let error = assemble(&path).unwrap_err().to_string();
        assert!(error.contains("appears on page 2 (letter.pdf)"), "{error}");
    }

    #[test]
    fn an_undeclared_signer_role_refuses_the_packet() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(dir.path(), "minutes.md", b"{{member.signature}}\n");
        let path = spec(dir.path(), "  - file: minutes.md\n");
        let error = assemble(&path).unwrap_err().to_string();
        assert!(error.contains("role `member`"), "{error}");
    }

    fn line(anchor: &str) -> word::paper::SigningLine {
        word::paper::signing_line(&format!("<!-- signing-line: {anchor} -->")).expect("line")
    }

    fn token(text: &str) -> pdf::TextToken {
        pdf::TextToken {
            text: text.into(),
            page_index: 0,
            page_width: 612.0,
            page_height: 792.0,
            rect: Some(pdf::PointRect {
                x: 72.0,
                y: 300.0,
                width: 40.0,
                height: 4.0,
            }),
        }
    }

    #[test]
    fn a_missing_or_repeated_anchor_refuses() {
        let declared = [line("nlsig-manager-signature-1")];
        let missing = check_part("minutes.md", &declared, &[], 0).unwrap_err();
        assert!(missing.to_string().contains("appears 0 times"), "{missing}");
        let twice = [
            token("nlsig-manager-signature-1"),
            token("nlsig-manager-signature-1"),
        ];
        let repeated = check_part("minutes.md", &declared, &twice, 0).unwrap_err();
        assert!(
            repeated.to_string().contains("appears 2 times"),
            "{repeated}"
        );
        let stray = [
            token("nlsig-manager-signature-1"),
            token("nlsig-manager-date-1"),
        ];
        let undeclared = check_part("minutes.md", &declared, &stray, 0).unwrap_err();
        assert!(undeclared
            .to_string()
            .contains("declared by no signature block"));
        let placed = check_part(
            "minutes.md",
            &declared,
            &[token("nlsig-manager-signature-1")],
            3,
        )
        .expect("one anchor, once");
        assert_eq!(placed[0].page, 4);
        assert_eq!((placed[0].tab_x, placed[0].tab_y), (72, 294));
    }

    #[test]
    fn an_onboarding_retainer_is_named_or_read_from_its_draft() {
        assert_eq!(onboarding_retainer("").unwrap(), None);
        assert_eq!(
            onboarding_retainer("sample_divorce_retainer@2").unwrap(),
            Some("sample_divorce_retainer@2".into())
        );
        let dir = tempfile::tempdir().unwrap();
        let draft = dir.path().join("onboarding.md");
        std::fs::write(
            &draft,
            "---\nkind: onboarding\nretainer: sample_divorce_retainer@1\n---\n",
        )
        .unwrap();
        assert_eq!(
            onboarding_retainer(draft.to_str().unwrap()).unwrap(),
            Some("sample_divorce_retainer@1".into())
        );
        std::fs::write(&draft, "---\nkind: onboarding\n---\n").unwrap();
        let error = onboarding_retainer(draft.to_str().unwrap()).unwrap_err();
        assert!(error.to_string().contains("pins no retainer"), "{error}");
    }

    #[tokio::test]
    async fn prepare_pdf_records_an_unsent_onboarding_draft_on_the_project() {
        use wiremock::matchers::{body_partial_json, method, path};
        let id = uuid::Uuid::new_v4();
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": id, "code": "sample-matter"}
        ]))
        .await;
        let host = server.uri();
        let dir = tempfile::tempdir().unwrap();
        let reviewed = dir.path().join("engagement.pdf");
        std::fs::write(&reviewed, pdf::render("A single reviewed page").unwrap()).unwrap();
        let sign = ["client@example.test=1,40,150".to_string()];
        let prepare = |onboarding: Option<String>, filing: bool| {
            let (host, reviewed, sign) = (host.clone(), reviewed.clone(), sign.clone());
            async move {
                prepare_pdf(
                    Some(&host),
                    "sample-matter",
                    &reviewed,
                    &sign,
                    &[],
                    false,
                    filing,
                    onboarding.as_deref(),
                )
                .await
            }
        };
        wiremock::Mock::given(method("POST"))
            .and(path("/app/api/envelopes"))
            .and(body_partial_json(serde_json::json!({
                "project_id": id,
                "filing": true,
                "kind": "onboarding",
                "retainer": "sample_divorce_retainer@2",
            })))
            .respond_with(
                wiremock::ResponseTemplate::new(201)
                    .set_body_json(serde_json::json!({"envelopeId": "env-1", "status": "created"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        wiremock::Mock::given(method("POST"))
            .and(path("/app/api/envelopes"))
            .and(body_partial_json(serde_json::json!({"project_id": id})))
            .respond_with(
                wiremock::ResponseTemplate::new(201).set_body_json(serde_json::json!({
                    "envelopeId": "env-2", "status": "created",
                    "senderViewUrl": "https://docusign.example.test/review",
                })),
            )
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            prepare(Some("sample_divorce_retainer@2".into()), true).await,
            ExitCode::SUCCESS
        );
        assert_eq!(prepare(None, false).await, ExitCode::SUCCESS);
        // A refused draft, an unreadable PDF, and a draft that pins no retainer fail the command.
        server.reset().await;
        crate::projects::test_login::answer(
            &server,
            "GET",
            "/app/api/projects",
            200,
            serde_json::json!([{"id": id, "code": "sample-matter"}]),
        )
        .await;
        crate::projects::test_login::answer(
            &server,
            "POST",
            "/app/api/envelopes",
            422,
            serde_json::json!({"message": "the signer needs a Person"}),
        )
        .await;
        assert_eq!(prepare(None, false).await, ExitCode::FAILURE);
        let unpinned = dir.path().join("onboarding.md");
        std::fs::write(&unpinned, "---\nkind: onboarding\n---\n").unwrap();
        assert_eq!(
            prepare(Some(unpinned.to_str().unwrap().into()), false).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            prepare_pdf(
                Some(&host),
                "sample-matter",
                &dir.path().join("missing.pdf"),
                &sign,
                &[],
                false,
                false,
                None,
            )
            .await,
            ExitCode::FAILURE
        );
    }

    /// A part or a spec that cannot be read, parsed, or measured is refused by
    /// the name the lawyer gave it.
    #[test]
    fn an_unusable_spec_or_part_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let missing = root.join("packet.yaml");
        let said = |result: Result<(Spec, Packet)>| result.err().unwrap().to_string();
        assert_eq!(
            said(assemble(&missing)),
            format!("read {}", missing.display())
        );
        write(root, "packet.yaml", b"parts: [");
        assert_eq!(
            said(assemble(&missing)),
            format!("parse {}", missing.display())
        );

        write(root, "broken.pdf", b"not a PDF");
        write(root, "clause.md", b"---\nkind: letter\nclauses:\n  sample: {source: no_such_clause@1}\n---\n{{> sample}}\n");
        write(root, "notes.txt", b"text");
        for (name, reason) in [
            ("absent.pdf", "read absent.pdf"),
            ("broken.pdf", "broken.pdf: "),
            ("absent.md", "read absent.md"),
            ("clause.md", "clause.md: "),
            ("notes.txt", "a packet part is a .md document or a .pdf"),
        ] {
            let error = render_part(&root.join(name), Path::new(name))
                .err()
                .unwrap();
            assert!(error.to_string().contains(reason), "{name}: {error:#}");
        }
        let part = |bytes: &[u8]| Rendered {
            label: "sample part".into(),
            bytes: bytes.to_vec(),
            declared: None,
            inputs: Vec::new(),
        };
        let error = place(&[part(b"not a PDF")]).err().unwrap();
        assert!(error.to_string().starts_with("sample part: "), "{error:#}");
        let unplaced = Rendered {
            inputs: vec![InlineInput {
                anchor: "nlsig-client-input-1".into(),
                role: "client".into(),
                kind: Kind::Text,
                label: "address".into(),
            }],
            ..part(&pdf::render("No fields here").unwrap())
        };
        let error = place(&[unplaced]).err().unwrap();
        assert_eq!(error.to_string(), "address: field placement was lost");
        assert!(placeholder_kind("date").is_err());
        let unmeasured = pdf::TextToken {
            rect: None,
            ..token("nlsig-client-signature-1")
        };
        let error = check_part(
            "letter",
            &[line("nlsig-client-signature-1")],
            &[unmeasured],
            0,
        );
        assert!(error
            .err()
            .unwrap()
            .to_string()
            .contains("cannot be measured"));
    }

    /// A placement outside the page, a choice field, and an unreadable field file
    /// each say which one.
    #[test]
    fn field_files_and_choices_are_named_in_errors_and_tables() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = pdf::render("A single reviewed page").unwrap();
        let sign = ["client@example.test=1,40,150".to_owned()];
        let (spec, mut packet) = reviewed_pdf("notice.pdf", bytes, &sign, &[]).unwrap();
        let fields = dir.path().join("fields.yaml");
        let error = read_field_spec(Some(&fields), &spec, &packet).unwrap_err();
        assert_eq!(error.to_string(), format!("read {}", fields.display()));
        std::fs::write(&fields, "fields: {").unwrap();
        let error = read_field_spec(Some(&fields), &spec, &packet).unwrap_err();
        assert_eq!(error.to_string(), format!("parse {}", fields.display()));
        std::fs::write(
            &fields,
            "fields:\n  - role: signer-1\n    kind: radio\n    label: plan\n    choices:\n      - value: monthly\n        position: {page: 1, x: 80, y: 240}\n      - value: yearly\n        position: {page: 1, x: 80, y: 280}\n",
        )
        .unwrap();
        let read = read_field_spec(Some(&fields), &spec, &packet).unwrap();
        let table = input_field_table(&read.fields);
        assert!(table.contains("plan (monthly)"), "{table}");
        packet.placements[0].tab_x = -1;
        let error = verify_pdf_geometry(&packet, &[]).unwrap_err();
        assert!(error.to_string().contains("outside page 1"), "{error:#}");

        let draft = dir.path().join("letter.md");
        std::fs::write(&draft, b"\xff").unwrap();
        let source = draft.to_str().unwrap();
        let error = onboarding_retainer(source).unwrap_err();
        assert_eq!(error.to_string(), format!("read {source}"));
        let (_, packet) = reviewed_pdf(
            "notice.pdf",
            pdf::render("Page").unwrap(),
            &[
                "client@example.test=1,40,150".into(),
                "CLIENT@example.test=1,40,250".into(),
            ],
            &[],
        )
        .unwrap();
        assert_eq!(packet.placements[1].role, "signer-1");
    }

    /// The review link opens only over HTTPS; without a browser it is printed.
    #[tokio::test]
    async fn the_review_link_must_be_https_and_is_printed_without_a_browser() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_review_link_must_be_https_and_is_printed_without_a_browser"
        )) {
            return;
        }
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([])).await;
        let host = server.uri();
        let empty = tempfile::tempdir().unwrap();
        std::env::set_var("PATH", empty.path());
        let draft = || serde_json::json!({"fields": []});
        let error = submit_draft(Some("http://127.0.0.1:1"), None, draft(), true).await;
        assert!(error.is_err());
        for (url, outcome) in [
            (Some("https://docusign.example.test/review"), ""),
            (
                Some("http://docusign.example.test/review"),
                "secure DocuSign",
            ),
            (Some("not a link"), "relative URL"),
            (None, ""),
        ] {
            let _answer = wiremock::Mock::given(wiremock::matchers::method("POST"))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"envelopeId": "e-1", "status": "created", "senderViewUrl": url}),
                ))
                .mount_as_scoped(&server)
                .await;
            let result = submit_draft(Some(&host), None, draft(), true).await;
            let said = result.map_or_else(|error| error.to_string(), |()| String::new());
            assert!(said.contains(outcome), "{said}");
            assert_eq!(said.is_empty(), outcome.is_empty(), "{said}");
        }
    }

    /// A reviewed court form travels with the draft it was checked against, and an
    /// output path that cannot be written is named.
    #[tokio::test]
    async fn a_reviewed_form_is_sent_with_its_draft_and_an_unwritable_packet_is_named() {
        let id = uuid::Uuid::now_v7();
        let (server, _login) =
            crate::projects::test_login::site(serde_json::json!([{"id": id, "code": "matter"}]))
                .await;
        crate::projects::test_login::answer(
            &server,
            "POST",
            "/app/api/envelopes",
            200,
            serde_json::json!({
                "envelopeId": "e-1", "status": "created", "fieldsVerified": true,
                "reviewDigest": "a".repeat(64), "review": {"document_name": "form.pdf"}
            }),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("form.pdf");
        let bytes = pdf::render("Synthetic form").unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let fields = dir.path().join("fields.yaml");
        std::fs::write(
            &fields,
            format!(
                "reviewed_form:\n  court_profile: sample-court\n  form_id: SAMPLE-01\n  revision: '1'\n  sha256: {}\nfields: []\n",
                model::documents::sha256_hex(&bytes)
            ),
        )
        .unwrap();
        let host = server.uri();
        let sign = ["signer@example.test=1,90,140".to_owned()];
        let prepared = prepare_pdf_with_fields(
            Some(&host),
            "matter",
            &path,
            &sign,
            &[],
            false,
            true,
            None,
            PdfFieldOptions {
                spec: Some(&fields),
                dry_run: false,
                service_proof: true,
            },
        )
        .await;
        assert_eq!(prepared, ExitCode::SUCCESS);
        let requests = server.received_requests().await.unwrap();
        let sent: serde_json::Value = requests.last().unwrap().body_json().unwrap();
        assert_eq!(sent["reviewed_form"]["form_id"], "SAMPLE-01");
        assert_eq!(sent["filing"], true);
        assert_eq!(sent["service_proof"], true);
        let nameless = prepare_pdf(
            Some(&host),
            "matter",
            Path::new(".."),
            &sign,
            &[],
            false,
            false,
            None,
        );
        assert_eq!(nameless.await, ExitCode::FAILURE);

        write(dir.path(), "part.pdf", &bytes);
        let packet = spec(dir.path(), "  - file: part.pdf\n");
        let error = run_inner(None, &packet, Some(dir.path()), false)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), format!("write {}", dir.path().display()));
    }
}
