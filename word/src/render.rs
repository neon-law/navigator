//! Deterministic Office Open XML rendering for repository-authored notations.

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use crate::paper::{BriefTable, PageNumberPosition, AUTHORITY_LINK_TITLE};
use pulldown_cmark::{Event, HeadingLevel, Tag, TagEnd};
use zip::write::SimpleFileOptions;

use crate::provenance::{Provenance, PROVENANCE_PART, PROVENANCE_RELATIONSHIP_TYPE};

/// Firm identity carried by a letter-frame Word document.
pub struct RenderLetterhead<'a> {
    pub name: &'a str,
    /// The Firm's legal name, beneath the wordmark; empty, or equal to
    /// `name`, prints nothing.
    pub entity: &'a str,
    pub phone: &'a str,
    pub email: &'a str,
    pub web: &'a str,
    /// The Brand's postal address, one centred line per stored row
    /// beneath the contact line; empty prints nothing.
    pub postal_address: &'a str,
    /// The letterhead's font family, set on the header's runs when the
    /// Brand's admin named one; empty keeps the document's own face.
    pub font_family: &'a str,
    /// The mark heading the page; empty draws none, so a Brand without a
    /// mark opens on its wordmark.
    pub logo_png: &'a [u8],
    /// Use the horizontal wordmark and Guieb & Shook's print colors.
    pub wide_wordmark: bool,
}

/// Stable metadata recorded in a generated Word package.
#[derive(Default)]
pub struct RenderOptions<'a> {
    pub source_revision: Option<&'a str>,
    /// Court-paper geometry for a pleading; `None` for every other frame.
    pub pleading: Option<PleadingFrame>,
    /// Export provenance for a draft a lawyer will edit and import back:
    /// which template produced the package and its hash at export time.
    /// `None` leaves the package without the provenance part.
    pub provenance: Option<Provenance<'a>>,
    /// A `--preview` draft: every unanswered `{{placeholder}}` and every
    /// `«OPEN: …»` flag is highlighted yellow, as the PDF preview washes
    /// them, so an open item cannot pass for prose.
    pub preview: bool,
}

/// Court-paper geometry for a pleading's Word render, in Word's own units:
/// twips (twentieths of a point) for lengths and half-points for type size.
///
/// `pdf::pleading::Variant::word_frame` builds it from the same calibration
/// the PDF renders, so the `.docx` and the PDF frame a pleading alike. With
/// a rail, every body line sits on an exact `line_pitch_twips` baseline and
/// the header carries a numbered rail of `rail_lines` lines on that same
/// pitch, starting at the top margin, between a double rule on the left of
/// the text column and a single rule on its right. Without one, body text
/// is double-spaced and nothing is drawn in the margin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PleadingFrame {
    pub face: &'static str,
    pub type_size_half_points: u32,
    pub top_margin_twips: u32,
    /// Additional blank space above page one, in whole line pitches.
    pub first_page_clearance_twips: u32,
    pub bottom_margin_twips: u32,
    pub left_margin_twips: u32,
    pub right_margin_twips: u32,
    pub line_pitch_twips: u32,
    /// Lines in the numbered rail, or `None` for a calibration without one.
    pub rail_lines: Option<u32>,
}

impl PleadingFrame {
    /// Width from the body’s left margin to the physical middle of Letter paper.
    #[must_use]
    pub fn to_page_center_twips(self) -> u32 {
        PAGE_WIDTH_TWIPS / 2 - self.left_margin_twips
    }
}

/// Where the rail's numbers sit: 0.75in from the page's left edge, in a
/// 0.35in column, the same placement the PDF rail uses.
const RAIL_X_TWIPS: u32 = 1080;
const RAIL_WIDTH_TWIPS: u32 = 504;
/// Rail numbers are set at 12pt, as in the PDF.
const RAIL_TYPE_HALF_POINTS: u32 = 24;

/// Where a Signer Box sits in a paragraph's text. The Markdown walker
/// replaces the `<!-- signer-box -->` marker with this private-use
/// character so the text stays one string, and `runs_xml` turns each one
/// into an underlined run the signer completes by hand.
const SIGNER_BOX_RUN: char = '\u{E000}';
/// The rule a Signer Box draws: underlined no-break spaces, about an inch
/// and a half at body size. No-break spaces rather than spaces because Word
/// does not underline a space that ends a line.
const SIGNER_BOX_RULE: &str = "\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}\u{A0}";

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("write Word package: {0}")]
    Io(#[from] std::io::Error),
    #[error("write Word package: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("pleading paper: {0}")]
    Paper(#[from] crate::paper::PaperError),
}

#[derive(Default)]
struct Paragraph {
    style: Option<&'static str>,
    body_prose: bool,
    text: String,
    /// Byte ranges styled as Markdown emphasis; the import baseline stays plain text.
    italics: Vec<std::ops::Range<usize>>,
    bold: Vec<std::ops::Range<usize>>,
    underlines: Vec<std::ops::Range<usize>>,
    /// Byte ranges highlighted yellow: an open item in a draft.
    highlights: Vec<std::ops::Range<usize>>,
    /// Byte ranges set white at 4pt: an e-signature provider's anchor on a
    /// signing line, there for the provider and invisible to a reader.
    anchors: Vec<std::ops::Range<usize>>,
    /// Draw the signature rule beneath a draft counsel or provider signing line.
    signature_rule: bool,
    /// The `<!-- keep -->` group this paragraph belongs to. Paragraphs
    /// sharing a group are kept on one page: each is told to stay with the
    /// next, so Word moves the whole group together when it fits and
    /// breaks it where it must when it does not.
    group: Option<usize>,
    brief_table: Option<BriefTable>,
    proposed_order: bool,
    fields: Vec<(usize, InlineField)>,
}

enum InlineField {
    Footnote { id: usize, first: bool },
    Authority(String),
}

/// A GFM pipe table: the header row first, every row padded to the header's
/// width. Cells retain the same emphasis runs as body paragraphs.
struct Table {
    rows: Vec<Vec<Paragraph>>,
}

enum Block {
    Paragraph(Paragraph),
    Table(Table),
}

/// Render notation Markdown into a deterministic `.docx` package.
#[allow(clippy::too_many_lines)]
pub fn render_notation(
    markdown: &str,
    letterhead: Option<&RenderLetterhead<'_>>,
    options: &RenderOptions<'_>,
) -> Result<Vec<u8>, RenderError> {
    let pleading = options.pleading.as_ref();
    // A pleading's caption and title come out of the body once, so the
    // first page, the footer, and the paragraphs agree with the PDF.
    let paper = pleading
        .map(|_| crate::paper::parse(markdown))
        .transpose()?;
    let body = paper.as_ref().map_or(markdown, |paper| paper.body.as_str());
    let mut blocks = blocks(body);
    let california = paper
        .as_ref()
        .and_then(|paper| paper.caption.as_ref())
        .is_some_and(|caption| caption.california);
    if california {
        for block in &mut blocks {
            if let Block::Paragraph(paragraph) = block {
                if paragraph.body_prose && !paragraph.signature_rule {
                    paragraph.style = Some("PleadingBody");
                }
            }
        }
    }
    let notes = crate::paper::referenced_footnotes(body);
    let has_tables = blocks.iter().any(
        |block| matches!(block, Block::Paragraph(paragraph) if paragraph.brief_table.is_some()),
    );
    if options.preview {
        highlight_open_items(&mut blocks);
    }
    let mut caption = String::new();
    if let Some(frame) = pleading {
        if frame.first_page_clearance_twips > 0 {
            let _ = write!(
                caption,
                r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="{}" w:lineRule="exact"/></w:pPr></w:p>"#,
                frame.first_page_clearance_twips
            );
        }
        if let Some(paper_caption) = paper.as_ref().and_then(|paper| paper.caption.as_ref()) {
            caption.push_str(&caption_xml(frame, paper_caption));
        }
    }
    let stipulation =
        pleading.is_some() && body.trim_start().starts_with(crate::paper::STIPULATION);
    let roman = paper
        .as_ref()
        .and_then(crate::paper::Paper::roman_front_matter_end)
        .is_some();
    let document = document_xml(&blocks, letterhead, pleading, &caption, stipulation, roman);
    let core = core_xml(options.source_revision);
    let mut parts: Vec<(&str, Vec<u8>)> = vec![
        (
            "[Content_Types].xml",
            content_types(letterhead.is_some(), !notes.is_empty(), has_tables).into(),
        ),
        (
            "_rels/.rels",
            root_rels(options.provenance.is_some()).into(),
        ),
        ("docProps/core.xml", core.into()),
        ("docProps/app.xml", APP_XML.into()),
    ];
    if let Some(provenance) = &options.provenance {
        parts.push((PROVENANCE_PART, provenance.with_blocks(body).into()));
    }
    parts.push(("word/document.xml", document.into()));
    parts.push((
        "word/styles.xml",
        pleading
            .map_or_else(
                || STYLES_XML.to_string(),
                |frame| pleading_styles_xml(frame, california),
            )
            .into(),
    ));
    parts.push((
        "word/_rels/document.xml.rels",
        document_rels(letterhead.is_some(), !notes.is_empty(), has_tables).into(),
    ));
    if !notes.is_empty() {
        parts.push(("word/footnotes.xml", footnotes_xml(&notes).into()));
    }
    if has_tables {
        parts.push(("word/settings.xml", UPDATE_FIELDS_XML.into()));
    }
    parts.push(("word/header1.xml", running_header_xml(pleading).into()));
    let footer = match (pleading, &paper) {
        (Some(_), Some(paper)) => court_footer_xml(paper, roman),
        _ => footer_xml(),
    };
    parts.push(("word/footer1.xml", footer.clone().into()));
    parts.push(("word/footer2.xml", footer.into()));
    if let Some(letterhead) = letterhead {
        parts.push(("word/header2.xml", first_header_xml(letterhead).into()));
        if !letterhead.logo_png.is_empty() {
            parts.push(("word/_rels/header2.xml.rels", HEADER_RELS.into()));
            parts.push(("word/media/letterhead-mark.png", letterhead.logo_png.into()));
        }
    }
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in parts {
        archive.start_file(name, SimpleFileOptions::default())?;
        archive.write_all(&bytes)?;
    }
    Ok(archive.finish()?.into_inner())
}

/// One top-level Markdown block as the renderer's own walker sees it: the
/// normalized text the Word package carries and the byte range of that
/// block's source. `notation import` aligns a parsed, edited package against
/// these and splices replacements back into the template at the same ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceBlock {
    pub kind: SourceBlockKind,
    pub text: String,
    pub source: std::ops::Range<usize>,
    pub(crate) formatted: Vec<Vec<String>>,
}

/// The Markdown shape a source block was written as. Drives the prefix
/// (`## `, `- `, `> `) a rewritten block keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceBlockKind {
    Heading,
    Paragraph,
    ListItem,
    Quote,
    Table,
    Rule,
}

/// The block sequence of `markdown` exactly as [`render_notation`] walks it —
/// one source of truth for both the Word package and the import baseline, so
/// the two can never disagree about which paragraph is which.
#[must_use]
pub fn source_blocks(markdown: &str) -> Vec<SourceBlock> {
    blocks_with_source(markdown)
        .into_iter()
        .map(|pair| SourceBlock {
            kind: pair.kind,
            text: match &pair.block {
                Block::Paragraph(paragraph) => paragraph.text.clone(),
                Block::Table(table) => table
                    .rows
                    .iter()
                    .flat_map(|row| row.iter())
                    .map(|cell| cell.text.clone())
                    .collect::<Vec<_>>()
                    .join(" | "),
            },
            source: pair.source,
            formatted: match &pair.block {
                Block::Paragraph(paragraph) => vec![vec![crate::import::paragraph_markdown(
                    &paragraph_runs_xml(paragraph, false),
                    false,
                )]],
                Block::Table(table) => table
                    .rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|paragraph| {
                                crate::import::paragraph_markdown(
                                    &paragraph_runs_xml(paragraph, false),
                                    false,
                                )
                            })
                            .collect()
                    })
                    .collect(),
            },
        })
        .collect()
}

struct SourcePair {
    block: Block,
    kind: SourceBlockKind,
    source: std::ops::Range<usize>,
}

fn blocks(markdown: &str) -> Vec<Block> {
    blocks_with_source(markdown)
        .into_iter()
        .map(|pair| pair.block)
        .collect()
}

/// The paragraph text lands in: the open table cell, else the open block.
fn open_text<'a>(
    cell: &'a mut Option<Paragraph>,
    current: &'a mut Option<Paragraph>,
) -> &'a mut Paragraph {
    match cell {
        Some(cell) => cell,
        None => current.get_or_insert_with(Paragraph::default),
    }
}

#[allow(clippy::too_many_lines)]
fn blocks_with_source(markdown: &str) -> Vec<SourcePair> {
    let mut result = Vec::new();
    let mut current: Option<Paragraph> = None;
    let mut table: Option<Table> = None;
    let mut row: Vec<Paragraph> = Vec::new();
    let mut cell: Option<Paragraph> = None;
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut italic_depth = 0usize;
    let mut bold_depth = 0usize;
    let mut quote_depth = 0usize;
    let mut group: Option<usize> = None;
    let mut groups = 0usize;
    // Source tracking: where the block being accumulated starts and the
    // Markdown shape it was written as. Parallel to `result` — a range is
    // pushed exactly when a block is.
    let mut current_start: Option<usize> = None;
    let mut current_kind = SourceBlockKind::Paragraph;
    let mut table_start = 0usize;
    let note_ids: std::collections::BTreeMap<_, _> = crate::paper::referenced_footnotes(markdown)
        .into_iter()
        .enumerate()
        .map(|(index, (label, _))| (label, index + 1))
        .collect();
    let mut seen_notes = std::collections::BTreeSet::new();
    let mut in_definition = false;
    let stipulation = markdown.trim_start().starts_with(crate::paper::STIPULATION);
    let mut authority_start = None;
    let authorities = markdown.contains("<!-- table-of-authorities -->");
    for (event, range) in crate::paper::filing_events(markdown).into_offset_iter() {
        match event {
            Event::Start(Tag::FootnoteDefinition(_)) => in_definition = true,
            Event::End(TagEnd::FootnoteDefinition) => {
                in_definition = false;
                continue;
            }
            _ => {}
        }
        if in_definition {
            continue;
        }
        match event {
            Event::FootnoteReference(label) => {
                let paragraph = open_text(&mut cell, &mut current);
                if let Some(&id) = note_ids.get(label.as_ref()) {
                    let first = seen_notes.insert(id);
                    paragraph
                        .fields
                        .push((paragraph.text.len(), InlineField::Footnote { id, first }));
                } else {
                    append_text(
                        paragraph,
                        &markdown[range],
                        italic_depth > 0,
                        bold_depth > 0,
                    );
                }
            }
            Event::Start(Tag::Link { title, .. })
                if authorities && title.as_ref() == AUTHORITY_LINK_TITLE =>
            {
                authority_start = cell.as_ref().or(current.as_ref()).map(|p| p.text.len());
            }
            Event::End(TagEnd::Link) => {
                if let Some((paragraph, start)) = cell
                    .as_mut()
                    .or(current.as_mut())
                    .zip(authority_start.take())
                {
                    let citation = paragraph.text[start..].trim();
                    if !citation.is_empty() {
                        paragraph.fields.push((
                            paragraph.text.len(),
                            InlineField::Authority(citation.into()),
                        ));
                    }
                }
            }
            Event::Html(html)
                if stipulation
                    && quote_depth == 0
                    && lists.is_empty()
                    && current.is_none()
                    && table.is_none()
                    && html.trim() == crate::paper::PROPOSED_ORDER =>
            {
                result.push(SourcePair {
                    kind: SourceBlockKind::Heading,
                    source: range,
                    block: Block::Paragraph(Paragraph {
                        proposed_order: true,
                        ..Paragraph::default()
                    }),
                });
            }
            Event::Html(html)
                if quote_depth == 0
                    && lists.is_empty()
                    && current.is_none()
                    && table.is_none()
                    && BriefTable::from_comment(&html).is_some() =>
            {
                result.extend(BriefTable::from_comment(&html).map(|table| SourcePair {
                    kind: SourceBlockKind::Paragraph,
                    source: range,
                    block: Block::Paragraph(Paragraph {
                        text: table.title().into(),
                        brief_table: Some(table),
                        ..Paragraph::default()
                    }),
                }));
            }
            Event::Start(Tag::Heading { level, .. }) => {
                current_start.get_or_insert(range.start);
                current_kind = SourceBlockKind::Heading;
                current = Some(Paragraph {
                    style: Some(heading_style(level)),
                    ..Paragraph::default()
                });
            }
            Event::Start(Tag::Paragraph) => {
                current_start.get_or_insert(range.start);
                if current.is_none() {
                    current_kind = SourceBlockKind::Paragraph;
                    current = Some(Paragraph {
                        body_prose: quote_depth == 0 && lists.is_empty(),
                        ..Paragraph::default()
                    });
                }
            }
            Event::Start(Tag::Item) => {
                current_start.get_or_insert(range.start);
                current_kind = SourceBlockKind::ListItem;
                let mut paragraph = Paragraph::default();
                paragraph
                    .text
                    .push_str(&"    ".repeat(lists.len().saturating_sub(1)));
                if let Some(Some(number)) = lists.last_mut() {
                    let separator = if stipulation { '\t' } else { ' ' };
                    let _ = write!(paragraph.text, "{number}.{separator}");
                    *number = number.saturating_add(1);
                } else {
                    paragraph.text.push_str("• ");
                }
                current = Some(paragraph);
            }
            Event::Start(Tag::List(start)) => {
                // A tight list has no paragraph-end event before its nested list.
                // Finish the parent item before starting the child's counter.
                if let Some(mut paragraph) = current.take().filter(|p| !p.text.is_empty()) {
                    paragraph.group = group;
                    result.push(SourcePair {
                        kind: current_kind,
                        source: current_start.take().unwrap_or(range.start)..range.start,
                        block: Block::Paragraph(paragraph),
                    });
                }
                lists.push(start);
            }
            Event::Start(Tag::Strong) => bold_depth += 1,
            Event::End(TagEnd::Strong) => bold_depth = bold_depth.saturating_sub(1),
            Event::Start(Tag::Emphasis) => italic_depth += 1,
            Event::End(TagEnd::Emphasis) => italic_depth = italic_depth.saturating_sub(1),
            Event::Start(Tag::BlockQuote(_)) => quote_depth += 1,
            Event::Start(Tag::Table(_)) => {
                table = Some(Table { rows: Vec::new() });
                table_start = range.start;
            }
            Event::Start(Tag::TableHead | Tag::TableRow) => row = Vec::new(),
            Event::Start(Tag::TableCell) => cell = Some(Paragraph::default()),
            Event::End(TagEnd::TableCell) => row.extend(cell.take()),
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                if let Some(table) = table.as_mut() {
                    table.rows.push(std::mem::take(&mut row));
                }
            }
            Event::End(TagEnd::Table) => {
                result.extend(table.take().map(|mut finished| {
                    let width = finished.rows.first().map_or(0, Vec::len);
                    for row in &mut finished.rows {
                        row.resize_with(width, Paragraph::default);
                    }
                    SourcePair {
                        kind: SourceBlockKind::Table,
                        source: table_start..range.end,
                        block: Block::Table(finished),
                    }
                }));
            }
            Event::Text(text) | Event::Code(text) => {
                append_text(
                    open_text(&mut cell, &mut current),
                    &text,
                    italic_depth > 0,
                    bold_depth > 0,
                );
            }
            // A soft break is a plain source-line wrap (S102 packs prose to
            // 120 columns, so most paragraphs carry several); CommonMark
            // renders it as a space, not a line break. Only a real hard
            // break — a trailing `\` or two trailing spaces, and not at the
            // end of the block — becomes a `<w:br/>` in `document_xml`.
            Event::SoftBreak => {
                append_text(
                    open_text(&mut cell, &mut current),
                    " ",
                    italic_depth > 0,
                    bold_depth > 0,
                );
            }
            Event::HardBreak => open_text(&mut cell, &mut current).text.push('\n'),
            Event::Rule => {
                let text = "────────────────────────".into();
                result.push(SourcePair {
                    kind: SourceBlockKind::Rule,
                    source: range,
                    block: Block::Paragraph(Paragraph {
                        text,
                        group,
                        ..Paragraph::default()
                    }),
                });
            }
            Event::Html(html) | Event::InlineHtml(html)
                if crate::paper::is_html_line_break(&html) =>
            {
                open_text(&mut cell, &mut current).text.push('\n');
            }
            // A Signer Box the fill wrote in place of an unanswered
            // placeholder: an empty rule the signer completes by hand.
            Event::Html(html) | Event::InlineHtml(html) if crate::paper::is_signer_box(&html) => {
                if let Some(cell) = cell.as_mut() {
                    append_text(
                        cell,
                        &SIGNER_BOX_RUN.to_string(),
                        italic_depth > 0,
                        bold_depth > 0,
                    );
                } else {
                    current
                        .get_or_insert_with(Paragraph::default)
                        .text
                        .push(SIGNER_BOX_RUN);
                }
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                if let Some(line) = crate::paper::signing_line(&html) {
                    // A signer's signing line (LAW-344): on its own line, a
                    // ruled paragraph holding the provider's anchor invisibly,
                    // then its caption; inside a paragraph, a Signer Box rule
                    // and the anchor.
                    if let Some(paragraph) = cell.as_mut().or(current.as_mut()) {
                        paragraph.text.push(SIGNER_BOX_RUN);
                        append_anchor(paragraph, &line.anchor);
                    } else {
                        let mut rule = Paragraph {
                            group,
                            signature_rule: true,
                            ..Paragraph::default()
                        };
                        append_anchor(&mut rule, &line.anchor);
                        let caption = Paragraph {
                            group,
                            text: line.label().to_string(),
                            ..Paragraph::default()
                        };
                        for paragraph in [rule, caption] {
                            result.push(SourcePair {
                                kind: SourceBlockKind::Paragraph,
                                source: range.clone(),
                                block: Block::Paragraph(paragraph),
                            });
                        }
                    }
                } else if let Some(signature) = crate::paper::counsel_signature(&html) {
                    // A counsel signature: italic `/s/` and the name on a
                    // signature rule, `DRAFT` highlighted until a final render
                    // names counsel.
                    if let Some(paragraph) = cell.as_mut().or(current.as_mut()) {
                        append_counsel_signature(paragraph, &signature);
                    } else {
                        // The marker on its own line is an HTML block, not a
                        // paragraph: it is the signature paragraph itself.
                        let mut paragraph = Paragraph {
                            group,
                            ..Paragraph::default()
                        };
                        append_counsel_signature(&mut paragraph, &signature);
                        result.push(SourcePair {
                            kind: SourceBlockKind::Paragraph,
                            source: range,
                            block: Block::Paragraph(paragraph),
                        });
                    }
                } else {
                    match crate::paper::keep_marker(&html) {
                        Some(crate::paper::Keep::Open) if quote_depth == 0 && lists.is_empty() => {
                            groups += 1;
                            group = Some(groups);
                        }
                        Some(crate::paper::Keep::Close) => group = None,
                        _ => {}
                    }
                }
            }
            Event::End(TagEnd::Heading(_) | TagEnd::Paragraph | TagEnd::Item) => {
                if let Some(mut paragraph) = current.take() {
                    if quote_depth > 0 {
                        paragraph.text.insert_str(0, "    ");
                        for (offset, _) in &mut paragraph.fields {
                            *offset += 4;
                        }
                        for range in paragraph
                            .italics
                            .iter_mut()
                            .chain(&mut paragraph.underlines)
                        {
                            range.start += 4;
                            range.end += 4;
                        }
                    }
                    strip_trailing_escaped_break(&mut paragraph.text);
                    if !paragraph.text.is_empty() || !paragraph.fields.is_empty() {
                        paragraph.group = group;
                        let kind = if quote_depth > 0 {
                            SourceBlockKind::Quote
                        } else {
                            current_kind
                        };
                        result.push(SourcePair {
                            kind,
                            source: current_start.take().unwrap_or(range.start)..range.end,
                            block: Block::Paragraph(paragraph),
                        });
                    }
                }
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::End(TagEnd::BlockQuote(_)) => quote_depth = quote_depth.saturating_sub(1),
            _ => {}
        }
    }
    if let Some(mut paragraph) = current.filter(|paragraph| !paragraph.text.is_empty()) {
        paragraph.group = group;
        result.push(SourcePair {
            kind: current_kind,
            source: current_start.unwrap_or(markdown.len())..markdown.len(),
            block: Block::Paragraph(paragraph),
        });
    }
    result
}

/// A trailing `\` written as `CommonMark` hard-break syntax loses that meaning
/// when it lands on a block's last line — pulldown-cmark then passes it
/// through as an ordinary character instead of emitting `Event::HardBreak`.
/// Templates wrap every line (S102 packs prose to 120 columns), so the habit
/// of ending a source line with `\` survives onto a paragraph's final line
/// too; drop it rather than print a stray backslash nobody meant to keep.
fn strip_trailing_escaped_break(text: &mut String) {
    if text.ends_with('\\') && !text.ends_with("\\\\") {
        text.pop();
    }
}

fn heading_style(level: HeadingLevel) -> &'static str {
    match level {
        HeadingLevel::H1 => "Title",
        HeadingLevel::H2 => "Heading1",
        HeadingLevel::H3 => "Heading2",
        HeadingLevel::H4 => "Heading3",
        HeadingLevel::H5 => "Heading4",
        HeadingLevel::H6 => "Heading5",
    }
}

fn document_xml(
    blocks: &[Block],
    letterhead: Option<&RenderLetterhead<'_>>,
    pleading: Option<&PleadingFrame>,
    caption: &str,
    stipulation: bool,
    roman: bool,
) -> String {
    let text_width = pleading.map_or(DEFAULT_TEXT_WIDTH_TWIPS, |frame| {
        PAGE_WIDTH_TWIPS - frame.left_margin_twips - frame.right_margin_twips
    });
    let mut body = String::from(caption);
    let has_letterhead = letterhead.is_some();
    let break_after = roman
        .then(|| {
            blocks.iter().rposition(|block| {
            matches!(block, Block::Paragraph(paragraph) if paragraph.brief_table.is_some())
        })
        })
        .flatten();
    let front_section =
        break_after.map(|_| section_properties(pleading, has_letterhead, Some("lowerRoman")));
    let signature_rule_border = if letterhead.is_some_and(|head| head.wide_wordmark) {
        BRONZE_RULE
    } else {
        SIGNATURE_RULE_BORDER
    };
    for (index, block) in blocks.iter().enumerate() {
        let paragraph = match block {
            Block::Paragraph(paragraph) => paragraph,
            Block::Table(table) => {
                body.push_str(&table_xml(table, text_width));
                continue;
            }
        };
        if paragraph.proposed_order {
            body.push_str(r#"<w:p><w:pPr><w:keepNext/><w:pageBreakBefore/><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>[Proposed] Order</w:t></w:r></w:p>"#);
            continue;
        }
        if let Some(table) = paragraph.brief_table {
            let title = table.title();
            let instruction = match table {
                BriefTable::Contents => r#"TOC \o "1-5" \h"#,
                BriefTable::Authorities => r#"TOA \c "1""#,
            };
            let properties = front_section
                .as_deref()
                .filter(|_| break_after == Some(index))
                .map_or_else(String::new, |section| format!("<w:pPr>{section}</w:pPr>"));
            let _ = write!(
                body,
                r#"<w:p><w:pPr><w:keepNext/><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>{title}</w:t></w:r></w:p><w:p>{properties}{}</w:p>"#,
                updating_field(instruction)
            );
            continue;
        }
        body.push_str("<w:p>");
        let keep_next = paragraph.group.is_some()
            && matches!(
                blocks.get(index + 1),
                Some(Block::Paragraph(next)) if next.group == paragraph.group
            );
        let keep_lines = paragraph.group.is_some();
        let justify = stipulation
            && matches!(paragraph.style, None | Some("PleadingBody"))
            && !paragraph.signature_rule
            && paragraph.underlines.is_empty();
        if paragraph.style.is_some() || keep_lines || paragraph.signature_rule || justify {
            body.push_str("<w:pPr>");
            if let Some(style) = paragraph.style {
                let _ = write!(body, "<w:pStyle w:val=\"{style}\"/>");
            }
            if keep_next {
                body.push_str("<w:keepNext/>");
            }
            if keep_lines {
                body.push_str("<w:keepLines/>");
            }
            if paragraph.signature_rule {
                let _ = write!(
                    body,
                    "{signature_rule_border}<w:ind w:right=\"{}\"/>",
                    text_width.saturating_sub(SIGNATURE_RULE_TWIPS)
                );
            }
            if justify {
                if paragraph.style.is_none() {
                    body.push_str(r#"<w:ind w:firstLine="720"/>"#);
                }
                body.push_str(r#"<w:jc w:val="both"/>"#);
            }
            body.push_str("</w:pPr>");
        }
        body.push_str(&paragraph_runs_xml(paragraph, false));
        body.push_str("</w:p>");
    }
    let section = section_properties(pleading, has_letterhead, break_after.map(|_| "decimal"));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>{body}{section}</w:body></w:document>"#
    )
}

fn section_properties(
    pleading: Option<&PleadingFrame>,
    has_letterhead: bool,
    numbering: Option<&str>,
) -> String {
    let first_header = if has_letterhead {
        "<w:headerReference w:type=\"first\" r:id=\"rId3\"/>"
    } else {
        ""
    };
    let title_page = if has_letterhead { "<w:titlePg/>" } else { "" };
    let page_margins =
        pleading.map_or_else(|| DEFAULT_PAGE_MARGINS.to_string(), pleading_page_margins);
    let (section_break, number_type) = numbering.map_or_else(
        || ("", String::new()),
        |format| {
            (
                r#"<w:type w:val="nextPage"/>"#,
                format!(r#"<w:pgNumType w:fmt="{format}" w:start="1"/>"#),
            )
        },
    );
    format!(
        r#"<w:sectPr><w:headerReference w:type="default" r:id="rId2"/>{first_header}<w:footerReference w:type="default" r:id="rId4"/><w:footerReference w:type="first" r:id="rId5"/>{section_break}<w:pgSz w:w="12240" w:h="15840"/>{page_margins}{number_type}{title_page}</w:sectPr>"#
    )
}

/// Append a text event without losing its emphasis or contaminating the plain import baseline.
fn append_text(paragraph: &mut Paragraph, text: &str, italic: bool, bold: bool) {
    let start = paragraph.text.len();
    paragraph.text.push_str(text);
    if !text.is_empty() {
        for (enabled, ranges) in [
            (italic, &mut paragraph.italics),
            (bold, &mut paragraph.bold),
        ] {
            if enabled {
                if let Some(last) = ranges.last_mut().filter(|range| range.end == start) {
                    last.end = paragraph.text.len();
                } else {
                    ranges.push(start..paragraph.text.len());
                }
            }
        }
    }
}

/// The signature rule: a single bottom border on the signature paragraph.
const SIGNATURE_RULE_BORDER: &str =
    r#"<w:pBdr><w:bottom w:val="single" w:sz="6" w:space="1" w:color="auto"/></w:pBdr>"#;
/// How far the signature rule runs: three and a half inches.
const SIGNATURE_RULE_TWIPS: u32 = 5040;

/// Append a signing line's anchor to `paragraph`, set invisibly.
fn append_anchor(paragraph: &mut Paragraph, anchor: &str) {
    let start = paragraph.text.len();
    paragraph.text.push_str(anchor);
    paragraph.anchors.push(start..paragraph.text.len());
}

/// Append a counsel signature's `/s/` line to `paragraph` and draw its rule.
fn append_counsel_signature(paragraph: &mut Paragraph, signature: &crate::paper::CounselSignature) {
    let signature_start = paragraph.text.len();
    append_text(paragraph, "/s/ ", true, false);
    let start = paragraph.text.len();
    append_text(paragraph, signature.name(), true, false);
    if *signature == crate::paper::CounselSignature::Draft {
        paragraph.highlights.push(start..paragraph.text.len());
        paragraph.signature_rule = true;
    } else {
        paragraph
            .underlines
            .push(signature_start..paragraph.text.len());
    }
}

/// Highlight every open item a preview carries: each unanswered
/// `{{placeholder}}` and each `«OPEN: …»` flag.
fn highlight_open_items(blocks: &mut [Block]) {
    for block in blocks {
        match block {
            Block::Paragraph(paragraph) => mark_open_items(paragraph),
            Block::Table(table) => table.rows.iter_mut().flatten().for_each(mark_open_items),
        }
    }
}

fn mark_open_items(paragraph: &mut Paragraph) {
    let text = &paragraph.text;
    let mut spans = Vec::new();
    for (opening, closing) in [("{{", "}}"), ("\u{ab}OPEN:", "\u{bb}")] {
        let mut from = 0;
        while let Some(start) = text[from..].find(opening).map(|at| from + at) {
            let Some(end) = text[start + opening.len()..]
                .find(closing)
                .map(|at| start + opening.len() + at + closing.len())
            else {
                break;
            };
            spans.push(start..end);
            from = end;
        }
    }
    paragraph.highlights.extend(spans);
}

/// A paragraph's runs, split wherever emphasis or a highlight starts or ends.
fn paragraph_runs_xml(paragraph: &Paragraph, bold: bool) -> String {
    let length = paragraph.text.len();
    let mut cuts = vec![0, length];
    for range in paragraph
        .italics
        .iter()
        .chain(&paragraph.bold)
        .chain(&paragraph.underlines)
        .chain(&paragraph.highlights)
        .chain(&paragraph.anchors)
    {
        cuts.push(range.start.min(length));
        cuts.push(range.end.min(length));
    }
    cuts.extend(
        paragraph
            .fields
            .iter()
            .map(|(offset, _)| (*offset).min(length)),
    );
    cuts.sort_unstable();
    cuts.dedup();
    let covers = |ranges: &[std::ops::Range<usize>], at: usize| {
        ranges.iter().any(|range| range.contains(&at))
    };
    let mut out = String::new();
    let mut fields = paragraph.fields.iter().peekable();
    for (index, &start) in cuts.iter().enumerate() {
        while fields
            .peek()
            .is_some_and(|(offset, _)| (*offset).min(length) == start)
        {
            if let Some((_, field)) = fields.next() {
                out.push_str(&inline_field_xml(field));
            }
        }
        let Some(&end) = cuts.get(index + 1) else {
            break;
        };
        let style = RunStyle {
            bold: bold || covers(&paragraph.bold, start),
            italic: covers(&paragraph.italics, start),
            underline: covers(&paragraph.underlines, start),
            highlight: covers(&paragraph.highlights, start),
            anchor: covers(&paragraph.anchors, start),
        };
        out.push_str(&runs_xml(&paragraph.text[start..end], style));
    }
    out
}

fn inline_field_xml(field: &InlineField) -> String {
    match field {
        InlineField::Footnote { id, first: true } => format!(
            r#"<w:bookmarkStart w:id="{id}" w:name="NavigatorNote{id}"/><w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:footnoteReference w:id="{id}"/></w:r><w:bookmarkEnd w:id="{id}"/>"#
        ),
        InlineField::Footnote { id, first: false } => format!(
            r#"<w:fldSimple w:instr=" NOTEREF NavigatorNote{id} \f \h "><w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:t>{id}</w:t></w:r></w:fldSimple>"#
        ),
        InlineField::Authority(citation) => {
            let citation = citation.replace('\\', "\\\\").replace('"', "\\\"");
            let instruction = xml(&format!(r#" TA \l "{citation}" \s "{citation}" \c 1 "#));
            format!(
                r#"<w:r><w:rPr><w:vanish/></w:rPr><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:rPr><w:vanish/></w:rPr><w:instrText xml:space="preserve">{instruction}</w:instrText></w:r><w:r><w:rPr><w:vanish/></w:rPr><w:fldChar w:fldCharType="end"/></w:r>"#
            )
        }
    }
}

fn updating_field(instruction: &str) -> String {
    format!(
        r#"<w:r><w:fldChar w:fldCharType="begin" w:dirty="true"/></w:r><w:r><w:instrText xml:space="preserve"> {} </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
        xml(instruction)
    )
}

fn footnotes_xml(notes: &[(String, String)]) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote><w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>"#,
    );
    for (index, (_, note)) in notes.iter().enumerate() {
        let _ = write!(out, r#"<w:footnote w:id="{}">"#, index + 1);
        out.push_str(r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="240" w:lineRule="auto"/></w:pPr><w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:footnoteRef/></w:r><w:r><w:t xml:space="preserve"> </w:t></w:r>"#);
        let mut first = true;
        for block in blocks(note) {
            if let Block::Paragraph(paragraph) = block {
                if !first {
                    out.push_str(r#"</w:p><w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="240" w:lineRule="auto"/></w:pPr>"#);
                }
                out.push_str(&paragraph_runs_xml(&paragraph, false));
                first = false;
            }
        }
        out.push_str("</w:p></w:footnote>");
    }
    out.push_str("</w:footnotes>");
    out
}

/// How one run is set.
#[derive(Clone, Copy)]
#[allow(clippy::struct_excessive_bools)]
struct RunStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    highlight: bool,
    anchor: bool,
}

/// A paragraph's text as runs, a `<w:br/>` for each hard break and an
/// underlined rule for each Signer Box.
fn runs_xml(text: &str, style: RunStyle) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut weight = String::new();
    if style.bold || style.italic || style.underline || style.highlight || style.anchor {
        weight.push_str("<w:rPr>");
        if style.bold {
            weight.push_str("<w:b/>");
        }
        if style.italic {
            weight.push_str("<w:i/>");
        }
        if style.underline {
            weight.push_str(r#"<w:u w:val="single"/>"#);
        }
        if style.highlight {
            weight.push_str("<w:highlight w:val=\"yellow\"/>");
        }
        if style.anchor {
            weight.push_str("<w:color w:val=\"FFFFFF\"/><w:sz w:val=\"8\"/>");
        }
        weight.push_str("</w:rPr>");
    }
    let mut runs = String::new();
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            runs.push_str("<w:r><w:br/></w:r>");
        }
        for (piece, text) in line.split(SIGNER_BOX_RUN).enumerate() {
            if piece > 0 {
                let _ = write!(
                    runs,
                    "<w:r><w:rPr><w:u w:val=\"single\"/></w:rPr><w:t xml:space=\"preserve\">{SIGNER_BOX_RULE}</w:t></w:r>"
                );
            }
            if text.is_empty() && piece > 0 {
                continue;
            }
            for (index, text) in text.split('\t').enumerate() {
                if index > 0 {
                    runs.push_str("<w:r><w:tab/></w:r>");
                }
                let _ = write!(
                    runs,
                    "<w:r>{weight}<w:t xml:space=\"preserve\">{}</w:t></w:r>",
                    xml(text)
                );
            }
        }
    }
    runs
}

/// A bordered table of equal columns spanning the text column. The header
/// row is bold and repeats at the top of each page the table spans; no row
/// splits across pages. An empty paragraph follows, as Word requires after a
/// table, and it keeps adjacent tables apart.
fn table_xml(table: &Table, text_width: u32) -> String {
    let columns = table.rows.first().map_or(0, Vec::len);
    let Some(count) = u32::try_from(columns).ok().filter(|count| *count > 0) else {
        return String::new();
    };
    let width = text_width / count;
    let mut borders = String::new();
    for side in ["top", "left", "bottom", "right", "insideH", "insideV"] {
        let _ = write!(
            borders,
            r#"<w:{side} w:val="single" w:sz="4" w:space="0" w:color="auto"/>"#
        );
    }
    let mut out = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="{}" w:type="dxa"/><w:tblBorders>{borders}</w:tblBorders><w:tblLayout w:type="fixed"/></w:tblPr><w:tblGrid>"#,
        width * count
    );
    for _ in 0..count {
        let _ = write!(out, r#"<w:gridCol w:w="{width}"/>"#);
    }
    out.push_str("</w:tblGrid>");
    for (index, row) in table.rows.iter().enumerate() {
        let header = index == 0;
        out.push_str("<w:tr><w:trPr><w:cantSplit/>");
        if header {
            out.push_str("<w:tblHeader/>");
        }
        out.push_str("</w:trPr>");
        for text in row {
            let _ = write!(
                out,
                r#"<w:tc><w:tcPr><w:tcW w:w="{width}" w:type="dxa"/></w:tcPr><w:p>{}</w:p></w:tc>"#,
                paragraph_runs_xml(text, header)
            );
        }
        out.push_str("</w:tr>");
    }
    out.push_str("</w:tbl><w:p/>");
    out
}

fn running_header_xml(pleading: Option<&PleadingFrame>) -> String {
    let rail = pleading.map(rail_xml).unwrap_or_default();
    // A pleading's page number sits at the bottom (CRC 2.109), in its
    // footer; its header carries the rail alone.
    let page = if pleading.is_some() {
        "<w:p/>".to_string()
    } else {
        format!(
            r#"<w:p><w:pPr><w:jc w:val="right"/></w:pPr><w:r><w:t>Page </w:t></w:r>{}</w:p>"#,
            field("PAGE")
        )
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{rail}{page}</w:hdr>"#
    )
}

const PAGE_WIDTH_TWIPS: u32 = 12_240;
/// The text column of the default page: 8.5in less two 1in margins.
const DEFAULT_TEXT_WIDTH_TWIPS: u32 = PAGE_WIDTH_TWIPS - 2 * 1440;
const DEFAULT_PAGE_MARGINS: &str = r#"<w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720"/>"#;

/// The pleading page: its margins, with the header and footer kept clear
/// of the text column, and — when the frame has a rail — a double rule on
/// the left of the text column and a single rule on its right, running the
/// column's full height.
fn pleading_page_margins(frame: &PleadingFrame) -> String {
    let rules = if frame.rail_lines.is_some() {
        r#"<w:pgBorders w:offsetFrom="text"><w:left w:val="double" w:sz="4" w:space="20" w:color="auto"/><w:right w:val="single" w:sz="4" w:space="4" w:color="auto"/></w:pgBorders>"#
    } else {
        ""
    };
    format!(
        r#"<w:pgMar w:top="{top}" w:right="{right}" w:bottom="{bottom}" w:left="{left}" w:header="720" w:footer="360"/>{rules}"#,
        top = frame.top_margin_twips,
        right = frame.right_margin_twips,
        bottom = frame.bottom_margin_twips,
        left = frame.left_margin_twips,
    )
}

/// The numbered rail: one exact-pitch paragraph per line, all sharing one
/// page-anchored frame whose top is the top margin, so number `n` sits on
/// the baseline of body line `n`. Header content repeats on every page.
fn rail_xml(frame: &PleadingFrame) -> String {
    let Some(lines) = frame.rail_lines else {
        return String::new();
    };
    let pitch = frame.line_pitch_twips;
    let height = pitch * lines;
    let top = frame.top_margin_twips;
    let face = xml(frame.face);
    let mut rail = String::new();
    for number in 1..=lines {
        let _ = write!(
            rail,
            r#"<w:p><w:pPr><w:framePr w:w="{RAIL_WIDTH_TWIPS}" w:h="{height}" w:hRule="exact" w:wrap="around" w:hAnchor="page" w:vAnchor="page" w:x="{RAIL_X_TWIPS}" w:y="{top}"/><w:spacing w:before="0" w:after="0" w:line="{pitch}" w:lineRule="exact"/><w:jc w:val="right"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{face}" w:hAnsi="{face}"/><w:sz w:val="{RAIL_TYPE_HALF_POINTS}"/></w:rPr><w:t>{number}</w:t></w:r></w:p>"#,
        );
    }
    rail
}

/// Styles for a pleading: one face and one type size throughout, with
/// headings set apart by weight alone, and every paragraph on the frame's
/// line pitch — exact when a rail registers against it, double-spaced
/// otherwise.
fn pleading_styles_xml(frame: &PleadingFrame, california: bool) -> String {
    let face = xml(frame.face);
    let size = frame.type_size_half_points;
    let spacing = if frame.rail_lines.is_some() {
        format!(
            r#"<w:spacing w:before="0" w:after="0" w:line="{}" w:lineRule="exact"/>"#,
            frame.line_pitch_twips
        )
    } else {
        r#"<w:spacing w:before="0" w:after="0" w:line="480" w:lineRule="auto"/>"#.to_string()
    };
    let mut styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:pPr>{spacing}</w:pPr><w:rPr><w:rFonts w:ascii="{face}" w:hAnsi="{face}"/><w:sz w:val="{size}"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Title"><w:name w:val="Title"/><w:basedOn w:val="Normal"/><w:pPr><w:jc w:val="center"/></w:pPr><w:rPr><w:b/></w:rPr></w:style>"#
    );
    for (id, name) in [
        ("Heading1", "heading 1"),
        ("Heading2", "heading 2"),
        ("Heading3", "heading 3"),
        ("Heading4", "heading 4"),
        ("Heading5", "heading 5"),
    ] {
        let _ = write!(
            styles,
            r#"<w:style w:type="paragraph" w:styleId="{id}"><w:name w:val="{name}"/><w:basedOn w:val="Normal"/><w:qFormat/><w:rPr><w:b/></w:rPr></w:style>"#
        );
    }
    if california {
        let first_line = crate::paper::CALIFORNIA_FIRST_LINE_TWIPS;
        let _ = write!(
            styles,
            r#"<w:style w:type="paragraph" w:styleId="PleadingBody"><w:name w:val="Pleading Body"/><w:basedOn w:val="Normal"/><w:next w:val="PleadingBody"/><w:pPr><w:ind w:firstLine="{first_line}"/></w:pPr></w:style>"#,
        );
    }
    styles.push_str("</w:styles>");
    styles
}

fn footer_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:t>Page </w:t></w:r>{}<w:r><w:t> of </w:t></w:r>{}</w:p></w:ftr>"#,
        field("PAGE"),
        field("NUMPAGES")
    )
}

fn court_footer_xml(paper: &crate::paper::Paper, roman: bool) -> String {
    let office = paper
        .caption
        .as_ref()
        .map_or(&[][..], |caption| caption.office.as_slice());
    let position = paper.page_number_position();
    if office.is_empty() {
        pleading_footer_xml(paper.footer(), position, roman)
    } else {
        office_footer_xml(paper.footer(), office, position, roman)
    }
}

/// A pleading's footer: the Arabic page number (CRC 2.109), then a printed
/// rule, then the paper's title at 10pt (CRC 2.110), on one line.
///
/// Both lines sit on exact pitches (14pt and 12pt) so the footer stays
/// inside the 48pt bottom margin with the 0.25in footer distance and
/// never pushes the text column up off the rail.
fn pleading_footer_xml(title: Option<&str>, position: PageNumberPosition, roman: bool) -> String {
    let left = position == PageNumberPosition::Left;
    let align = if left { "left" } else { "center" };
    let rule = r#"<w:pBdr><w:top w:val="single" w:sz="4" w:space="1" w:color="auto"/></w:pBdr><w:spacing w:before="0" w:after="0" w:line="240" w:lineRule="exact"/>"#;
    let title = match title
        .map(crate::paper::footer_title)
        .filter(|title| !title.is_empty())
    {
        Some(title) => format!(
            r#"<w:p><w:pPr>{rule}<w:jc w:val="{align}"/></w:pPr><w:r><w:rPr><w:sz w:val="{FOOTER_TITLE_HALF_POINTS}"/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
            xml(&title)
        ),
        None => format!("<w:p><w:pPr>{rule}</w:pPr></w:p>"),
    };
    let number = sized_field("PAGE", FOOTER_NUMBER_HALF_POINTS);
    let number = if left {
        let total = sized_field(
            if roman { "SECTIONPAGES" } else { "NUMPAGES" },
            FOOTER_NUMBER_HALF_POINTS,
        );
        format!(
            r#"<w:r><w:t xml:space="preserve">Page </w:t></w:r>{number}<w:r><w:t xml:space="preserve"> of </w:t></w:r>{total}"#
        )
    } else {
        number
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="280" w:lineRule="exact"/><w:jc w:val="{align}"/></w:pPr>{number}</w:p>{title}</w:ftr>"#
    )
}

/// A Washington pleading's footer: a rule, then the paper's title and "Page
/// N of M" on the left and counsel's office on the right, as the PDF lays
/// it out, small enough to sit in the 76pt bottom margin.
fn office_footer_xml(
    title: Option<&str>,
    office: &[String],
    position: PageNumberPosition,
    roman: bool,
) -> String {
    let line = |text: String, half_points: u32, right: bool| {
        let jc = if right {
            r#"<w:jc w:val="right"/>"#
        } else {
            ""
        };
        format!(
            r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="{}" w:lineRule="exact"/>{jc}</w:pPr>{text}</w:p>"#,
            half_points * 10 + 40
        )
    };
    let run = |text: &str, half_points: u32| {
        format!(
            r#"<w:r><w:rPr><w:sz w:val="{half_points}"/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r>"#,
            xml(text)
        )
    };
    let mut left = String::new();
    if let Some(title) = title
        .map(crate::paper::footer_title)
        .filter(|title| !title.is_empty())
    {
        left.push_str(&line(
            run(&title, FOOTER_TITLE_HALF_POINTS),
            FOOTER_TITLE_HALF_POINTS,
            false,
        ));
    }
    let mut centered = String::new();
    if position == PageNumberPosition::Left {
        let total = if roman { "SECTIONPAGES" } else { "NUMPAGES" };
        left.push_str(&line(
            format!(
                "{}{}{}{}",
                run("Page ", FOOTER_TITLE_HALF_POINTS),
                sized_field("PAGE", FOOTER_TITLE_HALF_POINTS),
                run(" of ", FOOTER_TITLE_HALF_POINTS),
                sized_field(total, FOOTER_TITLE_HALF_POINTS)
            ),
            FOOTER_TITLE_HALF_POINTS,
            false,
        ));
    } else {
        centered = format!(
            r#"<w:p><w:pPr><w:jc w:val="center"/></w:pPr>{}</w:p>"#,
            sized_field("PAGE", FOOTER_NUMBER_HALF_POINTS)
        );
    }
    if left.is_empty() {
        left.push_str("<w:p/>");
    }
    let mut right: String = office
        .iter()
        .map(|text| {
            line(
                run(text, FOOTER_OFFICE_HALF_POINTS),
                FOOTER_OFFICE_HALF_POINTS,
                true,
            )
        })
        .collect();
    if right.is_empty() {
        right.push_str("<w:p/>");
    }
    let border =
        r#"<w:tcBorders><w:top w:val="single" w:sz="4" w:space="0" w:color="auto"/></w:tcBorders>"#;
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{centered}<w:tbl><w:tblPr><w:tblW w:w="5000" w:type="pct"/><w:tblLayout w:type="autofit"/></w:tblPr><w:tblGrid><w:gridCol/><w:gridCol/></w:tblGrid><w:tr><w:tc><w:tcPr>{border}</w:tcPr>{left}</w:tc><w:tc><w:tcPr>{border}</w:tcPr>{right}</w:tc></w:tr></w:tbl><w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="20" w:lineRule="exact"/></w:pPr></w:p></w:ftr>"#
    )
}

/// Office-line size in a Washington footer: 9pt, as in the PDF.
const FOOTER_OFFICE_HALF_POINTS: u32 = 18;
/// Paper-title size in the footer: CRC 2.110's 10-point floor.
const FOOTER_TITLE_HALF_POINTS: u32 = 20;
/// Page-number size in the footer.
const FOOTER_NUMBER_HALF_POINTS: u32 = 24;
/// Counsel lines reserved above the court's title (CRC 2.111(1)): the
/// title then lands on line 8, 3⅓in down a page whose top margin is 1in.
const COUNSEL_LINES: u32 = 7;
/// Space between compactly set caption lines, in twips (4pt), as in the PDF.
const CAPTION_LEADING_TWIPS: u32 = 80;
/// Average glyph width as a fraction of the em in Tinos prose, used only to
/// estimate how many lines a caption cell wraps to.
const AVERAGE_GLYPH_EM: f64 = 0.45;

fn sized_field(instruction: &str, half_points: u32) -> String {
    let run = format!(r#"<w:r><w:rPr><w:sz w:val="{half_points}"/></w:rPr>"#);
    format!("{run}<w:fldChar w:fldCharType=\"begin\"/></w:r>{run}<w:instrText xml:space=\"preserve\"> {instruction} </w:instrText></w:r>{run}<w:fldChar w:fldCharType=\"end\"/></w:r>")
}

/// How many 24pt grid lines a caption cell needs: its wrapped lines, set
/// compactly, rounded up to the grid. An estimate, used as the row's
/// minimum height so the body lands on a numbered line when the estimate
/// holds and the row simply grows (never clips) when it does not.
fn grid_lines_for(frame: &PleadingFrame, lines: &[String], width_twips: u32, min: u32) -> u32 {
    let size_pt = f64::from(frame.type_size_half_points) / 2.0;
    let width_pt = f64::from(width_twips) / 20.0;
    let per_line = (width_pt / (size_pt * AVERAGE_GLYPH_EM)).floor().max(1.0);
    // A caption line is a few dozen characters, far below f64's exact range.
    #[allow(clippy::cast_precision_loss)]
    let wrapped: f64 = lines
        .iter()
        .map(|line| (line.chars().count() as f64 / per_line).ceil().max(1.0))
        .sum();
    let pitch_pt = size_pt + f64::from(CAPTION_LEADING_TWIPS) / 20.0;
    let grid_pt = f64::from(frame.line_pitch_twips) / 20.0;
    // `wrapped` is a small positive count of lines.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let needed = ((wrapped * pitch_pt) / grid_pt - 0.001).ceil().max(0.0) as u32;
    needed.max(min)
}

/// A caption line; `border` is any paragraph border it carries, such as the
/// rule under a main action that a cross-action follows.
fn caption_paragraph(frame: &PleadingFrame, text: &str, border: &str) -> String {
    let pitch = frame.type_size_half_points * 10 + CAPTION_LEADING_TWIPS;
    format!(
        r#"<w:p><w:pPr>{border}<w:spacing w:before="0" w:after="0" w:line="{pitch}" w:lineRule="exact"/></w:pPr><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
        xml(text)
    )
}

/// The rule under the main action's last line (`Defendants.`) when a
/// cross-action's block follows it in the same cell.
const CROSS_ACTION_RULE: &str =
    r#"<w:pBdr><w:bottom w:val="single" w:sz="4" w:space="1" w:color="auto"/></w:pBdr>"#;

/// The caption's left cell lines: the main action, then any cross-action,
/// with the index of the line the rule sits under.
fn party_cell_lines(caption: &crate::paper::Caption) -> (Vec<String>, Option<usize>) {
    if caption.cross_parties.is_empty() {
        return (caption.parties.clone(), None);
    }
    let rule = caption.parties.len().checked_sub(1);
    let lines = caption
        .parties
        .iter()
        .chain(&caption.cross_parties)
        .cloned()
        .collect();
    (lines, rule)
}

fn caption_cell(
    frame: &PleadingFrame,
    width: u32,
    borders: &str,
    lines: &[String],
    rule: Option<usize>,
) -> String {
    let paragraphs = if lines.is_empty() {
        "<w:p/>".to_string()
    } else {
        lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let border = if rule == Some(index) {
                    CROSS_ACTION_RULE
                } else {
                    ""
                };
                caption_paragraph(frame, line, border)
            })
            .collect()
    };
    format!(
        r#"<w:tc><w:tcPr><w:tcW w:w="{width}" w:type="dxa"/>{borders}</w:tcPr>{paragraphs}</w:tc>"#
    )
}

fn caption_table(widths: [u32; 2], height: u32, cells: &[String; 2], split: bool) -> String {
    let total = widths[0] + widths[1];
    let row_properties = if split {
        String::new()
    } else {
        format!(r#"<w:cantSplit/><w:trHeight w:val="{height}" w:hRule="atLeast"/>"#)
    };
    format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="{total}" w:type="dxa"/><w:tblLayout w:type="fixed"/><w:tblCellMar><w:left w:w="0" w:type="dxa"/><w:right w:w="120" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblGrid><w:gridCol w:w="{}"/><w:gridCol w:w="{}"/></w:tblGrid><w:tr><w:trPr>{row_properties}</w:trPr>{}{}</w:tr></w:tbl>"#,
        widths[0], widths[1], cells[0], cells[1]
    )
}

/// The first-page caption: the counsel block over seven grid lines with the
/// right of them left clear for the clerk (CRC 2.111(1)–(2)), the court's
/// title on line 8, and the two-column party/case caption, set compactly
/// and padded to a whole number of grid lines so the body that follows
/// starts on a numbered line.
fn caption_xml(frame: &PleadingFrame, caption: &crate::paper::Caption) -> String {
    let text_width = PAGE_WIDTH_TWIPS - frame.left_margin_twips - frame.right_margin_twips;
    let grid = frame.line_pitch_twips;
    let mut out = String::new();
    let mut counsel_height = 0;
    if caption.page_count {
        // In the top margin of page 1, clear of the rail and the text: a
        // page-anchored frame half an inch down.
        let _ = write!(
            out,
            r#"<w:p><w:pPr><w:framePr w:wrap="around" w:hAnchor="margin" w:vAnchor="page" w:x="0" w:y="720"/><w:spacing w:before="0" w:after="0" w:line="240" w:lineRule="auto"/></w:pPr><w:r><w:t xml:space="preserve">Total pages: </w:t></w:r>{}</w:p>"#,
            field("NUMPAGES")
        );
    }
    // A caption with no counsel block (Washington) keeps the railed page's
    // first seven lines blank, holding the court's title below GR 14's 3in.
    let reserve_blank =
        caption.counsel.is_empty() && frame.rail_lines.is_some() && !caption.court.is_empty();
    if !caption.counsel.is_empty() || reserve_blank {
        let counsel_width = if caption.california {
            frame.to_page_center_twips()
        } else {
            text_width * 58 / 100
        };
        let min = if frame.rail_lines.is_some() {
            COUNSEL_LINES
        } else {
            0
        };
        counsel_height = grid_lines_for(frame, &caption.counsel, counsel_width, min) * grid;
        out.push_str(&caption_table(
            [counsel_width, text_width - counsel_width],
            counsel_height,
            &[
                caption_cell(frame, counsel_width, "", &caption.counsel, None),
                caption_cell(frame, text_width - counsel_width, "", &[], None),
            ],
            false,
        ));
    }
    for line in &caption.court {
        let _ = write!(
            out,
            r#"<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
            xml(line)
        );
    }
    if !caption.parties.is_empty() || !caption.case.is_empty() {
        let (party_lines, rule) = party_cell_lines(caption);
        let left = if rule.is_some() {
            // Two actions' parties take the wider share, 5400 of 9360 twips
            // on a 6.5in text column, so the caption stays on page 1.
            text_width * 15 / 26
        } else if caption.california {
            frame.to_page_center_twips()
        } else {
            text_width / 2
        };
        let right = text_width - left;
        let height = grid_lines_for(frame, &party_lines, left, 1).max(grid_lines_for(
            frame,
            &caption.case,
            right,
            1,
        )) * grid;
        out.push_str(&caption_table(
            [left, right],
            height,
            &[
                caption_cell(
                    frame,
                    left,
                    r#"<w:tcBorders><w:bottom w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:right w:val="single" w:sz="4" w:space="0" w:color="auto"/></w:tcBorders>"#,
                    &party_lines,
                    rule,
                ),
                caption_cell(
                    frame,
                    right,
                    r#"<w:tcMar><w:left w:w="160" w:type="dxa"/></w:tcMar>"#,
                    &caption.case,
                    None,
                ),
            ],
            caption.california
                && frame.rail_lines.is_some_and(|count| {
                    let court_lines = u32::try_from(caption.court.len()).unwrap_or(u32::MAX);
                    (count.saturating_sub(court_lines) * grid).saturating_sub(counsel_height)
                        < height
                }),
        ));
    }
    out
}

fn field(instruction: &str) -> String {
    format!("<w:r><w:fldChar w:fldCharType=\"begin\"/></w:r><w:r><w:instrText xml:space=\"preserve\"> {instruction} </w:instrText></w:r><w:r><w:fldChar w:fldCharType=\"end\"/></w:r>")
}

/// The letterhead's rule, a bottom border on the mark's last paragraph.
const RULE: &str = r#"<w:pBdr><w:bottom w:val="single" w:sz="8" w:color="06B6D4"/></w:pBdr>"#;
const BRONZE_RULE: &str =
    r#"<w:pBdr><w:bottom w:val="single" w:sz="6" w:color="85714F"/></w:pBdr>"#;

/// The run properties every header run carries: the letterhead font when
/// the Brand named one, then the run's own emphasis. Word walks its font
/// list per run, so a family the host cannot resolve falls through the
/// same way the PDF's stack does.
fn run_properties(font_family: &str, emphasis: &str) -> String {
    let family = font_family.trim();
    let rfonts = if family.is_empty() {
        String::new()
    } else {
        let name = xml(family);
        format!(r#"<w:rFonts w:ascii="{name}" w:hAnsi="{name}"/>"#)
    };
    format!("<w:rPr>{rfonts}{emphasis}</w:rPr>")
}

fn first_header_xml(letterhead: &RenderLetterhead<'_>) -> String {
    let contact = [letterhead.phone, letterhead.email, letterhead.web]
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let (width, height) = if letterhead.wide_wordmark {
        (2_423_160, 342_984)
    } else {
        (329_184, 329_184)
    };
    let logo = if letterhead.logo_png.is_empty() {
        String::new()
    } else {
        format!(
            r#"<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:drawing><wp:inline><wp:extent cx="{width}" cy="{height}"/><wp:docPr id="1" name="Brand mark"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="1" name="letterhead-mark.png"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rId1"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{width}" cy="{height}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
        )
    };
    let rule = if letterhead.wide_wordmark {
        BRONZE_RULE
    } else {
        RULE
    };
    // The rule sits under the last line of the mark: beneath the Firm's
    // name when the letterhead carries one, else beneath the wordmark.
    let entity = letterhead.entity.trim();
    let names_entity = !entity.is_empty() && !entity.eq_ignore_ascii_case(letterhead.name.trim());
    let (wordmark_rule, entity) = if names_entity {
        (
            "",
            format!(
                r#"<w:p><w:pPr><w:jc w:val="center"/>{rule}</w:pPr><w:r>{}<w:t>{}</w:t></w:r></w:p>"#,
                run_properties(letterhead.font_family, r#"<w:sz w:val="16"/>"#),
                xml(entity)
            ),
        )
    } else {
        (rule, String::new())
    };
    // The postal address prints one centred line per stored row beneath
    // the contact line; a Brand whose admin set none leaves no trace.
    let postal: String = letterhead
        .postal_address
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .fold(String::new(), |mut paragraphs, line| {
            let _ = write!(
                paragraphs,
                r#"<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r>{}<w:t>{}</w:t></w:r></w:p>"#,
                run_properties(letterhead.font_family, ""),
                xml(line)
            );
            paragraphs
        });
    let wordmark = if letterhead.wide_wordmark && !letterhead.logo_png.is_empty() {
        String::new()
    } else {
        let color = if letterhead.wide_wordmark {
            "092039"
        } else {
            "06B6D4"
        };
        let emphasis = format!(r#"<w:b/><w:color w:val="{color}"/><w:spacing w:val="80"/>"#);
        format!(
            r#"<w:p><w:pPr><w:jc w:val="center"/>{wordmark_rule}</w:pPr><w:r>{}<w:t>{}</w:t></w:r></w:p>"#,
            run_properties(letterhead.font_family, &emphasis),
            xml(&letterhead.name.to_uppercase())
        )
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">{logo}{wordmark}{entity}<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r>{}<w:t>{}</w:t></w:r></w:p>{postal}</w:hdr>"#,
        run_properties(letterhead.font_family, ""),
        xml(&contact)
    )
}

const UPDATE_FIELDS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:updateFields w:val="true"/></w:settings>"#;

fn additional_parts(
    has_footnotes: bool,
    has_tables: bool,
) -> impl Iterator<Item = (&'static str, &'static str)> {
    [
        (has_footnotes, "rId6", "footnotes"),
        (has_tables, "rId7", "settings"),
    ]
    .into_iter()
    .filter_map(|(include, id, part)| include.then_some((id, part)))
}

fn document_rels(has_letterhead: bool, has_footnotes: bool, has_tables: bool) -> String {
    let first = if has_letterhead {
        r#"<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header2.xml"/>"#
    } else {
        ""
    };
    let mut rels = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>{first}<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/><Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer2.xml"/>"#
    );
    for (id, part) in additional_parts(has_footnotes, has_tables) {
        let _ = write!(
            rels,
            r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{part}" Target="{part}.xml"/>"#
        );
    }
    rels.push_str("</Relationships>");
    rels
}

fn content_types(has_letterhead: bool, has_footnotes: bool, has_tables: bool) -> String {
    let header = if has_letterhead {
        r#"<Override PartName="/word/header2.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>"#
    } else {
        ""
    };
    let mut types = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>{header}<Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/><Override PartName="/word/footer2.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>"#
    );
    for (_, part) in additional_parts(has_footnotes, has_tables) {
        let _ = write!(
            types,
            r#"<Override PartName="/word/{part}.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.{part}+xml"/>"#
        );
    }
    types.push_str("</Types>");
    types
}

fn core_xml(revision: Option<&str>) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>Neon Law Navigator</dc:creator><dc:identifier>{}</dc:identifier></cp:coreProperties>"#,
        xml(revision.unwrap_or("uncommitted"))
    )
}

pub(crate) fn xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/></Relationships>"#;

/// The package's root relationships, plus the provenance part's relationship
/// when the package carries a provenance record.
fn root_rels(provenance: bool) -> String {
    const CLOSE: &str = "</Relationships>";
    let mut rels = ROOT_RELS
        .strip_suffix(CLOSE)
        .unwrap_or(ROOT_RELS)
        .to_string();
    if provenance {
        let _ = write!(
            rels,
            "<Relationship Id=\"rId4\" Type=\"{PROVENANCE_RELATIONSHIP_TYPE}\" \
             Target=\"docProps/navigator.xml\"/>"
        );
    }
    rels.push_str(CLOSE);
    rels
}
const HEADER_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/letterhead-mark.png"/></Relationships>"#;
const APP_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>Neon Law Navigator</Application></Properties>"#;
const STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:rPr><w:rFonts w:ascii="Noto Serif" w:hAnsi="Noto Serif"/><w:sz w:val="22"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Title"><w:name w:val="Title"/><w:basedOn w:val="Normal"/><w:rPr><w:b/><w:sz w:val="32"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:uiPriority w:val="9"/><w:qFormat/><w:rPr><w:b/><w:sz w:val="28"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/><w:basedOn w:val="Normal"/><w:qFormat/><w:rPr><w:b/><w:sz w:val="24"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading3"><w:name w:val="heading 3"/><w:basedOn w:val="Normal"/><w:qFormat/></w:style><w:style w:type="paragraph" w:styleId="Heading4"><w:name w:val="heading 4"/><w:basedOn w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="Heading5"><w:name w:val="heading 5"/><w:basedOn w:val="Normal"/></w:style></w:styles>"#;

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::{blocks, render_notation, PleadingFrame, RenderLetterhead, RenderOptions};

    /// The California numbered-rail frame `pdf::pleading` hands the CLI.
    const RAILED: PleadingFrame = PleadingFrame {
        face: "Tinos",
        type_size_half_points: 29,
        top_margin_twips: 1440,
        first_page_clearance_twips: 0,
        bottom_margin_twips: 960,
        left_margin_twips: 2160,
        right_margin_twips: 720,
        line_pitch_twips: 480,
        rail_lines: Some(28),
    };

    /// The federal frame: deeper top margin, no rail.
    const UNRAILED: PleadingFrame = PleadingFrame {
        top_margin_twips: 2160,
        bottom_margin_twips: 1440,
        left_margin_twips: 1440,
        right_margin_twips: 1440,
        rail_lines: None,
        ..RAILED
    };

    fn render_pleading(frame: PleadingFrame) -> Vec<u8> {
        render_notation(
            "# Complaint\n\n## 1. Section\n\nPlaintiff states as follows.",
            None,
            &RenderOptions {
                provenance: None,
                source_revision: None,
                pleading: Some(frame),
                preview: false,
            },
        )
        .unwrap()
    }

    /// The paragraphs of `markdown`, tables aside.
    fn paragraphs(markdown: &str) -> Vec<super::Paragraph> {
        blocks(markdown)
            .into_iter()
            .filter_map(|block| match block {
                super::Block::Paragraph(paragraph) => Some(paragraph),
                super::Block::Table(_) => None,
            })
            .collect()
    }

    fn tables(markdown: &str) -> Vec<super::Table> {
        blocks(markdown)
            .into_iter()
            .filter_map(|block| match block {
                super::Block::Table(table) => Some(table),
                super::Block::Paragraph(_) => None,
            })
            .collect()
    }

    fn part(bytes: &[u8], name: &str) -> String {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut xml = String::new();
        archive
            .by_name(name)
            .unwrap()
            .read_to_string(&mut xml)
            .unwrap();
        xml
    }

    #[test]
    fn california_ordinary_paragraphs_inherit_a_first_line_indent_in_word() {
        let source = "```caption\ncalifornia: true\n```\n\n# Complaint\n\n\
                      ## Allegations\n\nOrdinary body text.\n\n\
                      1. Numbered evidence.\n\n> Quoted text.\n\n\
                      | Term | Note |\n| --- | --- |\n| Fee | Flat |\n";
        let bytes = render_notation(
            source,
            None,
            &RenderOptions {
                pleading: Some(RAILED),
                ..RenderOptions::default()
            },
        )
        .unwrap();
        let styles = part(&bytes, "word/styles.xml");
        let body_style = styles.split(r#"w:styleId="PleadingBody""#).nth(1).unwrap();
        let body_style = body_style.split("</w:style>").next().unwrap();
        assert!(body_style.contains(r#"w:firstLine="720""#));
        assert!(body_style.contains(r#"w:next w:val="PleadingBody""#));
        let document = part(&bytes, "word/document.xml");
        let body_paragraphs = document
            .split("</w:p>")
            .filter(|paragraph| paragraph.contains(r#"w:pStyle w:val="PleadingBody""#))
            .collect::<Vec<_>>();
        assert_eq!(body_paragraphs.len(), 1);
        assert!(body_paragraphs[0].contains("Ordinary body text."));
    }

    #[test]
    fn word_brief_exports_editable_footnotes_and_tables() {
        let body = concat!(
            "# MOTION\n\n<!-- table-of-contents -->\n\n<!-- table-of-authorities -->\n\n",
            "## 1. Argument\n\n",
            "A [Synthetic Rule](https://example.com/rule \"authority\")[^note] applies.[^note]\n\n",
            "[^note]: A **synthetic** footnote.\n",
        );
        let bytes = render_notation(body, None, &RenderOptions::default()).unwrap();
        let document = part(&bytes, "word/document.xml");
        let refs = part(&bytes, "word/_rels/document.xml.rels");
        let notes = part(&bytes, "word/footnotes.xml");
        assert!(refs.contains("Target=\"footnotes.xml\""));
        assert!(part(&bytes, "word/settings.xml").contains("w:updateFields"));
        assert!(document.contains("TOC \\o") && document.contains("TOA \\c"));
        assert!(document.contains(" TA \\l &quot;Synthetic Rule&quot;"));
        assert!(document.contains(r#"<w:footnoteReference w:id="1"/>"#));
        assert!(document.contains("NOTEREF NavigatorNote1"));
        assert!(notes.contains(r#"<w:footnote w:id="1">"#) && notes.contains("synthetic"));
        assert!(!document.contains("synthetic</w:t>"));
    }

    #[test]
    fn word_brief_restarts_page_numbers_after_the_front_matter() {
        let body = concat!(
            "```caption\npage_number_position: left\nroman_front_matter: true\n```\n\n",
            "# Motion\n\n<!-- table-of-contents -->\n\n<!-- table-of-authorities -->\n\n",
            "Substantive example body.\n",
        );
        let bytes = render_notation(
            body,
            None,
            &RenderOptions {
                pleading: Some(RAILED),
                ..RenderOptions::default()
            },
        )
        .unwrap();
        let document = part(&bytes, "word/document.xml");
        let front = document.find(r#"w:fmt="lowerRoman" w:start="1""#).unwrap();
        let body = document.find("Substantive example body.").unwrap();
        let final_section = document.find(r#"w:fmt="decimal" w:start="1""#).unwrap();
        assert!(front < body && body < final_section);
        let footer = part(&bytes, "word/footer1.xml");
        assert!(footer.contains(" SECTIONPAGES "));
    }

    /// Rail numbers in a header, in order: the text of each framed paragraph.
    fn rail_numbers(header: &str) -> Vec<String> {
        header
            .split("<w:p>")
            .filter(|paragraph| paragraph.contains("<w:framePr "))
            .filter_map(|paragraph| {
                let start = paragraph.find("<w:t>")? + "<w:t>".len();
                let end = paragraph[start..].find("</w:t>")? + start;
                Some(paragraph[start..end].to_string())
            })
            .collect()
    }

    #[test]
    fn a_railed_pleading_numbers_its_frame_one_through_twenty_eight() {
        let bytes = render_pleading(RAILED);
        let header = part(&bytes, "word/header1.xml");
        let expected: Vec<String> = (1..=28).map(|n| n.to_string()).collect();
        assert_eq!(rail_numbers(&header), expected);
        // Every rail line sits on the same exact 24pt pitch, in one frame
        // whose top is the 1in top margin and whose height is the frame.
        assert_eq!(
            header.matches(r#"w:line="480" w:lineRule="exact""#).count(),
            28
        );
        assert_eq!(header.matches(r#"w:h="13440" w:hRule="exact""#).count(), 28);
        assert_eq!(header.matches(r#"w:y="1440""#).count(), 28);

        let styles = part(&bytes, "word/styles.xml");
        assert!(
            styles.contains(r#"w:line="480" w:lineRule="exact""#),
            "body text must sit on the same exact 24pt pitch: {styles}"
        );
        assert!(styles.contains(r#"w:ascii="Tinos""#) && styles.contains(r#"<w:sz w:val="29"/>"#));

        let document = part(&bytes, "word/document.xml");
        assert!(document
            .contains(r#"<w:pgMar w:top="1440" w:right="720" w:bottom="960" w:left="2160""#));
        assert!(document.contains(r#"<w:left w:val="double""#));
        assert!(document.contains(r#"<w:right w:val="single""#));
    }

    #[test]
    fn an_unrailed_pleading_draws_no_rail() {
        let bytes = render_pleading(UNRAILED);
        let header = part(&bytes, "word/header1.xml");
        assert!(rail_numbers(&header).is_empty());
        assert!(!header.contains("w:framePr"));
        let document = part(&bytes, "word/document.xml");
        assert!(!document.contains("w:pgBorders"));
        assert!(document.contains(r#"<w:pgMar w:top="2160""#));
        let styles = part(&bytes, "word/styles.xml");
        assert!(!styles.contains(r#"w:lineRule="exact""#));
    }

    #[test]
    fn a_railed_first_page_can_reserve_additional_space_above_counsel() {
        let frame = PleadingFrame {
            first_page_clearance_twips: 3220,
            ..RAILED
        };
        let document = part(&render_captioned(frame), "word/document.xml");
        let clearance = document
            .find(r#"w:line="3220" w:lineRule="exact""#)
            .unwrap();
        let first_caption_table = document.find("<w:tbl>").unwrap();
        assert!(clearance < first_caption_table);
        assert_eq!(document.matches(r#"w:line="3220""#).count(), 1);
        assert!(document.contains(r#"<w:pgMar w:top="1440""#));
    }

    /// The Washington frame `pdf::pleading` hands the CLI: GR 14(a) —
    /// three-inch top margin kept clear for the clerk's file stamp,
    /// one-inch margins elsewhere, no rail.
    const WASHINGTON: PleadingFrame = PleadingFrame {
        top_margin_twips: 4320,
        bottom_margin_twips: 1440,
        left_margin_twips: 1440,
        right_margin_twips: 1440,
        rail_lines: None,
        ..RAILED
    };

    #[test]
    fn a_washington_pleading_uses_the_gr_14_frame() {
        let bytes = render_pleading(WASHINGTON);
        let header = part(&bytes, "word/header1.xml");
        assert!(rail_numbers(&header).is_empty(), "GR 14 requires no rail");
        let document = part(&bytes, "word/document.xml");
        assert!(document
            .contains(r#"<w:pgMar w:top="4320" w:right="1440" w:bottom="1440" w:left="1440""#));
        assert!(!document.contains("w:pgBorders"));
    }

    /// LAW-327: the WA pattern-form primitives reach the Word engine —
    /// numbered paragraphs keep their literal numbers, and the check box
    /// character passes through for Word's own font fallback (Word
    /// substitutes a symbol font for an uncovered glyph; the drawn square
    /// primitive is the PDF engine's answer to the same gap).
    #[test]
    fn a_washington_pattern_form_numbers_its_items_and_prints_its_check_boxes() {
        let bytes = render_notation(
            "# PARENTING PLAN\n\n## 1. Residential Schedule\n\n1. The child resides with the \
             custodial parent.\n2. The other parent has visitation.\n3. Holidays alternate.\n\n\
             \u{2610} Proposed by mother    \u{2610} Proposed by father\n",
            None,
            &RenderOptions {
                provenance: None,
                source_revision: None,
                pleading: Some(WASHINGTON),
                preview: false,
            },
        )
        .unwrap();
        let document = part(&bytes, "word/document.xml");
        for item in [
            "1. The child resides with the custodial parent.",
            "2. The other parent has visitation.",
            "3. Holidays alternate.",
        ] {
            assert!(
                document.contains(&format!(r#"<w:t xml:space="preserve">{item}</w:t>"#)),
                "the numbered item was lost: {document}"
            );
        }
        assert_eq!(
            document.matches('\u{2610}').count(),
            2,
            "both check boxes must print"
        );
    }

    #[test]
    fn repeated_pleading_renders_are_byte_identical() {
        assert_eq!(render_pleading(RAILED), render_pleading(RAILED));
    }

    const CAPTIONED: &str = "```caption\ncounsel: Pat Sample (SBN 000000)\ncounsel: SAMPLE & SONS <LLP>\n\
        counsel: **100 Example \\* Way**\ncourt: SUPERIOR COURT OF CALIFORNIA\ncourt: COUNTY OF SAMPLE\n\
        parties: SAMPLE PLAINTIFF,\nparties: Plaintiff,\nparties: v.\nparties: EXAMPLE DEFENDANT,\n\
        parties: Defendant.\ncase: Case No. 00CV000000\ncase: Dept. 12\n```\n\n\
        # RESPONSES TO REQUESTS FOR ADMISSION\n\n## 1. Responses\n\n<!-- keep -->\n\nREQUEST NO. 1:\n\n\
        Admit it.\n\nRESPONSE NO. 1:\n\nDenied.\n\n<!-- /keep -->\n\nAfter the group.\n";

    fn render_captioned(frame: PleadingFrame) -> Vec<u8> {
        render_notation(
            CAPTIONED,
            None,
            &RenderOptions {
                provenance: None,
                source_revision: None,
                pleading: Some(frame),
                preview: false,
            },
        )
        .unwrap()
    }

    /// LAW-344: a signing line is a ruled paragraph carrying the provider's
    /// anchor in white 4pt text, captioned below; never literal braces.
    #[test]
    fn a_signing_line_is_a_ruled_paragraph_with_an_invisible_anchor() {
        let markdown = crate::paper::mark_signing_lines(
            "I declare the foregoing is true.\n\n{{client.signature}}\n\nDated: {{client.date}}\n",
        );
        let package = render_notation(&markdown, None, &RenderOptions::default()).unwrap();
        let document = part(&package, "word/document.xml");
        assert!(
            document.contains(
                "<w:rPr><w:color w:val=\"FFFFFF\"/><w:sz w:val=\"8\"/></w:rPr><w:t xml:space=\"preserve\">nlsig-client-signature-1</w:t>"
            ),
            "{document}"
        );
        assert!(document.contains(">Signature</w:t>"), "{document}");
        assert!(document.contains("nlsig-client-date-1"), "{document}");
        assert!(!document.contains("{{"), "{document}");
    }

    /// LAW-327: a Washington caption has no counsel block, so the railed
    /// page's first seven lines stay blank (GR 14's 3in first-page margin);
    /// counsel's office, the title, and "Page N of M" print in the footer;
    /// and a clerk's page-count rule prints the total in the top margin.
    #[test]
    fn a_washington_caption_reserves_the_top_and_puts_counsel_in_the_footer() {
        let markdown = "```caption\ncourt: SUPERIOR COURT OF WASHINGTON, COUNTY OF SAMPLE\n\
            parties: In re the Marriage of:\ncase: No. __________\nfooter: NOTICE OF APPEARANCE\n\
            office: SAMPLE LAW\noffice: Tel. (000) 555-0100\npage_count: true\n```\n\n\
            # NOTICE OF APPEARANCE\n\n## 1. Appearance\n\nCounsel appears.\n";
        let washington = PleadingFrame {
            right_margin_twips: 1440,
            bottom_margin_twips: 1520,
            line_pitch_twips: 460,
            ..RAILED
        };
        let package = render_notation(
            markdown,
            None,
            &RenderOptions {
                pleading: Some(washington),
                ..RenderOptions::default()
            },
        )
        .unwrap();
        let document = part(&package, "word/document.xml");
        let reserve = &document[..document.find("</w:tbl>").unwrap()];
        assert!(
            reserve.contains(r#"<w:trHeight w:val="3220" w:hRule="atLeast"/>"#),
            "seven 23pt lines kept blank: {reserve}"
        );
        assert!(!reserve.contains("SAMPLE LAW"));
        assert!(document.contains("Total pages: "));
        assert!(document.contains(" NUMPAGES "));
        let footer = part(&package, "word/footer1.xml");
        for text in [
            "NOTICE OF APPEARANCE",
            "Page ",
            " of ",
            "SAMPLE LAW",
            "Tel. (000) 555-0100",
        ] {
            assert!(footer.contains(text), "{text}: {footer}");
        }
        assert!(footer.contains(" NUMPAGES "), "{footer}");
    }

    /// CRC 2.111: the counsel block holds lines 1 through 7 with the right
    /// of it clear, the court's title follows on line 8, and the two-column
    /// caption after it is padded to whole grid lines.
    #[test]
    fn a_captioned_pleading_lays_out_counsel_court_title_and_caption() {
        let document = part(&render_captioned(RAILED), "word/document.xml");
        assert_eq!(document.matches("<w:tbl>").count(), 2);
        // Seven grid lines (7 x 480 twips) at least, then the court title.
        let counsel_end = document.find("</w:tbl>").unwrap();
        let counsel = &document[..counsel_end];
        assert!(counsel.contains(r#"<w:trHeight w:val="3360" w:hRule="atLeast"/>"#));
        // The right cell is the clerk's: present, wide, and empty.
        assert!(counsel.contains("<w:p/>"));
        let court = &document[counsel_end..];
        let title = court.find("SUPERIOR COURT OF CALIFORNIA").unwrap();
        let caption = court.find("<w:tbl>").unwrap();
        assert!(title < caption, "the court's title precedes the caption");
        assert!(court[..caption].contains(r#"<w:jc w:val="center"/>"#));
        // The caption is one row of two cells, its height a whole number
        // of 24pt lines, with the parties' cell ruled right and below.
        let table = &court[caption..court[caption..].find("</w:tbl>").unwrap() + caption];
        assert_eq!(table.matches("<w:tr>").count(), 1);
        assert_eq!(table.matches("<w:tc>").count(), 2);
        assert!(table.contains(r#"<w:right w:val="single""#));
        assert!(table.contains(r#"<w:bottom w:val="single""#));
        let height = table
            .split(r#"<w:trHeight w:val=""#)
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap();
        assert_eq!(height % 480, 0, "caption height {height} is off the grid");
        assert!(table.contains("Case No. 00CV000000"));
        // Caption lines are single-spaced (18.5pt exact), independent of
        // the body's 24pt pitch, and keep the body's 14.5pt size.
        assert!(table.contains(r#"w:line="370" w:lineRule="exact""#));
    }

    /// An answer's emphasis markup never prints, and markup characters in a
    /// field are escaped for XML.
    #[test]
    fn caption_fields_print_plain_and_escape_xml() {
        let document = part(&render_captioned(RAILED), "word/document.xml");
        assert!(document.contains("SAMPLE &amp; SONS &lt;LLP&gt;"));
        assert!(document.contains("100 Example * Way"));
        assert!(!document.contains("**"));
        assert!(!document.contains("```"));
    }

    /// CRC 2.109/2.110: Arabic page number at the bottom, a printed rule
    /// under it, and the paper's title at 10pt or more below the rule. The
    /// header carries the rail and no page number.
    #[test]
    fn a_pleading_footer_numbers_the_page_and_prints_the_paper_title() {
        let bytes = render_captioned(RAILED);
        let footer = part(&bytes, "word/footer1.xml");
        assert!(footer.contains(" PAGE "));
        assert!(!footer.contains("NUMPAGES"));
        assert!(footer.contains(r#"<w:top w:val="single""#));
        assert!(footer.contains("RESPONSES TO REQUESTS FOR ADMISSION"));
        // Title at 10pt (20 half-points), number at 12pt: neither below 10pt.
        assert!(footer.contains(r#"<w:sz w:val="20"/>"#));
        for size in footer.split(r#"<w:sz w:val=""#).skip(1) {
            let half: u32 = size.split('"').next().unwrap().parse().unwrap();
            assert!(half >= 20, "footer text below 10pt: {half}");
        }
        let header = part(&bytes, "word/header1.xml");
        assert!(
            !header.contains("Page "),
            "the page number is in the footer"
        );
        assert!(!header.contains(" PAGE "));
    }

    /// A pleading with no `#` title has no footer title, but still has the
    /// number and the rule.
    #[test]
    fn a_pleading_without_a_title_keeps_the_page_number_and_rule() {
        let bytes = render_notation(
            "Plain body.\n",
            None,
            &RenderOptions {
                provenance: None,
                source_revision: None,
                pleading: Some(RAILED),
                preview: false,
            },
        )
        .unwrap();
        let footer = part(&bytes, "word/footer1.xml");
        assert!(footer.contains(" PAGE ") && footer.contains(r#"<w:top w:val="single""#));
        assert!(!footer.contains("<w:t "));
    }

    /// A long paper title is abbreviated to one footer line.
    #[test]
    fn a_long_paper_title_is_abbreviated_in_the_footer() {
        let long = "WORD ".repeat(40);
        let bytes = render_notation(
            &format!("# {long}\n"),
            None,
            &RenderOptions {
                provenance: None,
                source_revision: None,
                pleading: Some(RAILED),
                preview: false,
            },
        )
        .unwrap();
        let footer = part(&bytes, "word/footer1.xml");
        assert!(footer.contains('…'));
        let text = footer.split("<w:t xml:space=\"preserve\">").nth(1).unwrap();
        let text = text.split("</w:t>").next().unwrap();
        assert!(text.chars().count() <= crate::paper::FOOTER_TITLE_MAX_CHARS);
    }

    /// A kept group's paragraphs stay together on one page: each stays with
    /// the next, the last only keeps its own lines, and a paragraph outside
    /// the group has neither.
    #[test]
    fn a_keep_group_keeps_its_paragraphs_together() {
        let document = part(&render_captioned(RAILED), "word/document.xml");
        let request = document.find("REQUEST NO. 1:").unwrap();
        let before = &document[..request];
        let paragraph_start = before.rfind("<w:p>").unwrap();
        assert!(document[paragraph_start..request].contains("<w:keepNext/><w:keepLines/>"));
        let denied = document.find("Denied.").unwrap();
        let last_start = document[..denied].rfind("<w:p>").unwrap();
        let last = &document[last_start..denied];
        assert!(last.contains("<w:keepLines/>") && !last.contains("<w:keepNext/>"));
        let after = document.find("After the group.").unwrap();
        let after_start = document[..after].rfind("<w:p>").unwrap();
        assert!(!document[after_start..after].contains("keep"));
    }

    #[test]
    fn a_bad_caption_is_refused_not_dropped() {
        let error = render_notation(
            "```caption\nnot a field line\n```\n",
            None,
            &RenderOptions {
                provenance: None,
                source_revision: None,
                pleading: Some(RAILED),
                preview: false,
            },
        )
        .unwrap_err();
        assert!(matches!(error, super::RenderError::Paper(_)));
    }

    /// Without a pleading frame a caption fence is just a code block: the
    /// generic Word output is unchanged.
    #[test]
    fn a_non_pleading_render_ignores_the_caption_convention() {
        let bytes = render_notation(CAPTIONED, None, &RenderOptions::default()).unwrap();
        let document = part(&bytes, "word/document.xml");
        assert!(!document.contains("<w:tbl>"));
        let footer = part(&bytes, "word/footer1.xml");
        assert!(footer.contains("NUMPAGES"));
    }

    /// The same wide-margin, font-floor and rail facts hold with a caption
    /// as without one: 12pt-or-larger Tinos, at least 1in left and 0.5in
    /// right margins, 28 numbers.
    #[test]
    fn a_captioned_pleading_keeps_the_court_paper_frame() {
        let bytes = render_captioned(RAILED);
        let styles = part(&bytes, "word/styles.xml");
        assert!(styles.contains(r#"w:ascii="Tinos""#) && styles.contains(r#"<w:sz w:val="29"/>"#));
        let document = part(&bytes, "word/document.xml");
        assert!(document.contains(r#"w:right="720""#) && document.contains(r#"w:left="2160""#));
        assert_eq!(rail_numbers(&part(&bytes, "word/header1.xml")).len(), 28);
        // No run sets its own size, so all of it is the body's 14.5pt.
        assert!(!document.contains("<w:sz "), "{document}");
    }

    fn render() -> Vec<u8> {
        render_notation(
            "# Demand\n\n## I. Payment\n\nPay now.",
            Some(&RenderLetterhead {
                name: "Neon Law",
                entity: "Example Firm PC",
                phone: "+1 510 800 2090",
                email: "contact@neonlaw.com",
                web: "www.neonlaw.com",
                postal_address: "",
                font_family: "",
                wide_wordmark: false,
                logo_png: b"png",
            }),
            &RenderOptions {
                provenance: None,
                source_revision: Some("abc123"),
                pleading: None,
                preview: false,
            },
        )
        .unwrap()
    }

    #[test]
    fn repeated_word_renders_are_byte_identical() {
        assert_eq!(render(), render());
    }

    #[test]
    fn a_letterhead_names_the_firm_and_an_empty_mark_draws_no_image() {
        let first_header = |bytes: Vec<u8>| {
            let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
            let has_logo = archive.by_name("word/media/letterhead-mark.png").is_ok();
            let mut header = String::new();
            archive
                .by_name("word/header2.xml")
                .unwrap()
                .read_to_string(&mut header)
                .unwrap();
            (header, has_logo)
        };
        let (header, has_logo) = first_header(render());
        assert!(header.contains("Example Firm PC") && header.contains("<w:drawing>"));
        assert!(has_logo);

        let bare = render_notation(
            "Body.",
            Some(&RenderLetterhead {
                name: "Example Brand",
                entity: "",
                phone: "",
                email: "contact@examplefirm.test",
                web: "examplefirm.test",
                postal_address: "",
                font_family: "",
                wide_wordmark: false,
                logo_png: &[],
            }),
            &RenderOptions::default(),
        )
        .unwrap();
        let (header, has_logo) = first_header(bare);
        assert!(header.contains("EXAMPLE BRAND"), "{header}");
        assert!(!header.contains("<w:drawing>"), "{header}");
        assert!(!has_logo);
    }

    #[test]
    fn a_party_voice_render_carries_no_letterhead() {
        // LAW-340: the CLI hands the Word renderer a letterhead only for
        // `output: letter`. A declaration's plain frame must arrive
        // letterhead-free end to end — no first-page header, no embedded
        // mark, no title page — the same contract an instrument gets.
        let bytes = render_notation(
            "I declare under penalty of perjury that the foregoing is true and correct.",
            None,
            &RenderOptions::default(),
        )
        .unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        assert!(archive.by_name("word/header2.xml").is_err());
        assert!(archive.by_name("word/media/letterhead-mark.png").is_err());
        let mut document = String::new();
        archive
            .by_name("word/document.xml")
            .unwrap()
            .read_to_string(&mut document)
            .unwrap();
        assert!(!document.contains("<w:titlePg/>"), "{document}");
    }

    #[test]
    fn letter_package_has_editable_outline_and_page_chrome() {
        let bytes = render();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut document = String::new();
        archive
            .by_name("word/document.xml")
            .unwrap()
            .read_to_string(&mut document)
            .unwrap();
        assert!(document.contains("w:pStyle w:val=\"Heading1\""));
        assert!(document.contains("<w:titlePg/>"));
        assert!(archive.by_name("word/media/letterhead-mark.png").is_ok());
        let mut footer = String::new();
        archive
            .by_name("word/footer1.xml")
            .unwrap()
            .read_to_string(&mut footer)
            .unwrap();
        assert!(footer.contains(" PAGE ") && footer.contains(" NUMPAGES "));
    }

    const FEE_TABLE: &str = "Before the table.\n\n\
        | Work | Fee |\n| --- | --- |\n| Base engagement | $50 per day |\n\
        | Cost & \\<scope\\> | |\n| \"Quoted\" | it's `code` |\n\nAfter the table.\n";

    /// Text of each `<w:tc>` in one `<w:tr>`, in order.
    fn cells(row: &str) -> Vec<String> {
        row.split("<w:tc>")
            .skip(1)
            .map(|cell| {
                cell.split("<w:t xml:space=\"preserve\">")
                    .skip(1)
                    .map(|run| run.split("</w:t>").next().unwrap())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_markdown_table_is_a_real_word_table() {
        let bytes = render_notation(FEE_TABLE, None, &RenderOptions::default()).unwrap();
        let document = part(&bytes, "word/document.xml");
        assert_eq!(document.matches("<w:tbl>").count(), 1);
        let start = document.find("<w:tbl>").unwrap();
        let end = document.find("</w:tbl>").unwrap();
        let table = &document[start..end];
        let rows: Vec<&str> = table.split("<w:tr>").skip(1).collect();
        assert_eq!(rows.len(), 4, "a header row and three body rows");
        assert_eq!(table.matches("<w:gridCol ").count(), 2);
        // Only the header row repeats across pages, and it is bold.
        assert_eq!(table.matches("<w:tblHeader/>").count(), 1);
        assert!(rows[0].contains("<w:tblHeader/>") && rows[0].contains("<w:b/>"));
        assert!(!rows[1].contains("<w:b/>"));
        assert_eq!(cells(rows[0]), ["Work", "Fee"]);
        assert_eq!(cells(rows[1]), ["Base engagement", "$50 per day"]);
        // An empty cell is still a cell, holding one empty paragraph.
        assert_eq!(cells(rows[2]), ["Cost &amp; &lt;scope&gt;", ""]);
        assert_eq!(rows[2].matches("<w:tc>").count(), 2);
        assert_eq!(cells(rows[3]), ["&quot;Quoted&quot;", "it&apos;s code"]);
        // The surrounding paragraphs stay paragraphs, on either side.
        assert!(document[..start].contains("Before the table."));
        assert!(document[end..].contains("After the table."));
        assert!(!document[..start].contains("Work"));
        assert!(!document[end..].contains("Fee"));
        assert!(!document.contains('\t'));
    }

    /// A `<br>` inside a cell is a Word line break, the same break an authored
    /// hard line produces. The pipes stay structure, not text.
    #[test]
    fn a_break_tag_in_a_table_cell_is_a_word_line_break() {
        let markdown = "Before.\n\n\
            | Party | Role |\n\
            | --- | --- |\n\
            | Alex Example | Claimant<br>care of agent |\n\
            | Blake Example | Respondent |\n\n\
            After.\n";
        let bytes = render_notation(markdown, None, &RenderOptions::default()).unwrap();
        let document = part(&bytes, "word/document.xml");
        assert_eq!(document.matches("<w:tbl>").count(), 1);
        let start = document.find("<w:tbl>").unwrap();
        let end = document.find("</w:tbl>").unwrap();
        let table = &document[start..end];
        assert!(table.contains("<w:br/>"), "{table}");
        assert!(table.contains("Alex Example"));
        assert!(table.contains("Claimant"));
        assert!(table.contains("care of agent"));
        assert!(table.contains("Blake Example"));
        assert!(!document.contains('|'));
        assert!(!document.contains("<br"));
    }

    #[test]
    fn table_rendering_is_deterministic_and_fits_the_pleading_column() {
        assert_eq!(
            render_notation(FEE_TABLE, None, &RenderOptions::default()).unwrap(),
            render_notation(FEE_TABLE, None, &RenderOptions::default()).unwrap()
        );
        let bytes = render_notation(
            FEE_TABLE,
            None,
            &RenderOptions {
                provenance: None,
                source_revision: None,
                pleading: Some(RAILED),
                preview: false,
            },
        )
        .unwrap();
        let document = part(&bytes, "word/document.xml");
        // 8.5in less the 1.5in and 0.5in margins leaves 9360 twips.
        assert!(document.contains(r#"<w:tblW w:w="9360" w:type="dxa"/>"#));
        assert_eq!(document.matches(r#"<w:gridCol w:w="4680"/>"#).count(), 2);
    }

    #[test]
    fn soft_wraps_join_as_spaces_not_hard_breaks() {
        let result = paragraphs(
            "If the account was opened in someone\nelse's name, tell us before\nwe pursue anything.",
        );
        assert_eq!(result.len(), 1);
        assert_eq!(
            result[0].text,
            "If the account was opened in someone else's name, tell us before we pursue anything."
        );
    }

    #[test]
    fn a_real_hard_break_still_becomes_a_break() {
        let result = paragraphs("First line.  \nSecond line.");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].text, "First line.\nSecond line.");
    }

    #[test]
    fn a_trailing_backslash_on_the_last_line_is_dropped() {
        let result = paragraphs("Date: {{client.date}} \\");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].text, "Date: {{client.date}} ");
    }

    #[test]
    fn a_mid_paragraph_trailing_backslash_still_breaks() {
        let result = paragraphs("Date: {{client.date}} \\\nSigned,");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].text, "Date: {{client.date}} \nSigned,");
    }

    #[test]
    fn rendering_a_wrapped_paragraph_has_no_br_and_one_text_run() {
        let bytes = render_notation(
            "Please confirm the account was opened in someone\nelse's name before\nwe file anything.",
            None,
            &RenderOptions::default(),
        )
        .unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut document = String::new();
        archive
            .by_name("word/document.xml")
            .unwrap()
            .read_to_string(&mut document)
            .unwrap();
        assert!(!document.contains("w:br"));
        assert_eq!(document.matches("<w:t ").count(), 1);
        assert!(document.contains("someone else&apos;s name before we file anything."));
    }

    /// LAW-141: a Signer Box the fill wrote in place of an unanswered
    /// placeholder is an empty rule in the Word document — an underlined
    /// run, with no marker text and no placeholder token left behind.
    #[test]
    fn a_signer_box_is_an_underlined_rule_in_a_paragraph_and_a_cell() {
        let markdown = format!(
            "Shares: {} of common stock.\n\n| Party | Initials |\n| --- | --- |\n| Example Co. | {} |\n",
            crate::paper::SIGNER_BOX,
            crate::paper::SIGNER_BOX
        );
        let bytes = render_notation(&markdown, None, &RenderOptions::default()).unwrap();
        let document = part(&bytes, "word/document.xml");
        assert_eq!(
            document.matches("<w:u w:val=\"single\"/>").count(),
            2,
            "{document}"
        );
        assert!(document.contains("Shares: </w:t>"), "{document}");
        assert!(document.contains("> of common stock.</w:t>"), "{document}");
        assert!(!document.contains("signer-box"), "{document}");
        assert!(!document.contains("{{"), "{document}");
        assert!(!document.contains('\u{E000}'), "{document}");
    }
    #[test]
    fn word_preserves_italic_runs_in_paragraphs_and_table_cells() {
        let bytes = render_notation(
            "Plain _/s/ Sample Counsel_ plain.\n\n| _Heading_ |\n| --- |\n| _Italic cell_ |\n",
            None,
            &RenderOptions::default(),
        )
        .unwrap();
        let doc = part(&bytes, "word/document.xml");
        assert!(doc.contains("<w:i/>"), "italic run missing: {doc}");
        assert!(
            doc.contains("<w:i/></w:rPr><w:t xml:space=\"preserve\">/s/ Sample Counsel</w:t>"),
            "{doc}"
        );
        assert!(
            doc.contains("<w:i/></w:rPr><w:t xml:space=\"preserve\">Italic cell</w:t>"),
            "{doc}"
        );
        assert!(
            doc.contains("<w:r><w:t xml:space=\"preserve\"> plain.</w:t>"),
            "emphasis leaked: {doc}"
        );
        assert!(
            doc.contains("<w:b/><w:i/></w:rPr><w:t xml:space=\"preserve\">Heading</w:t>"),
            "{doc}"
        );
        let source = super::source_blocks("Plain _italic_ text.");
        assert_eq!(source[0].text, "Plain italic text.");
    }

    #[test]
    fn ordered_lists_keep_their_start_and_nested_numbering() {
        let source = super::source_blocks(
            "3. Third\n4. Fourth\n   1. Nested\n   2. Next\n5. Fifth\n\n- Bullet\n",
        );
        let text: Vec<_> = source.iter().map(|block| block.text.as_str()).collect();
        assert_eq!(
            text,
            [
                "3. Third",
                "4. Fourth",
                "    1. Nested",
                "    2. Next",
                "5. Fifth",
                "• Bullet"
            ]
        );
    }
    #[test]
    fn unicode_emphasis_keeps_its_boundaries_across_breaks_and_quotes() {
        let bytes = render_notation(
            "> Préface _café  \nnaïve_ plain.\n",
            None,
            &RenderOptions::default(),
        )
        .unwrap();
        let doc = part(&bytes, "word/document.xml");
        assert!(
            doc.contains("<w:i/></w:rPr><w:t xml:space=\"preserve\">café</w:t>"),
            "{doc}"
        );
        assert!(
            doc.contains("<w:i/></w:rPr><w:t xml:space=\"preserve\">naïve</w:t>"),
            "{doc}"
        );
        assert!(doc.contains("<w:br/>"), "{doc}");
        assert!(
            doc.contains("<w:r><w:t xml:space=\"preserve\"> plain.</w:t>"),
            "{doc}"
        );
    }

    /// A proposed order's draft: counsel's signature, counsel's open date,
    /// and the judge's plain rules beneath.
    const PROPOSED_ORDER: &str = "# [PROPOSED] ORDER\n\nDATED: {{custom_datetime__signed_on}}\n\n\
        <!-- counsel-signature -->\n\nPat Sample, Attorney for Plaintiff\n\nIT IS SO ORDERED.\n\n\
        DISTRICT COURT JUDGE: ______________________________\n\nDated: ______________________\n";

    fn proposed_order(markdown: &str, preview: bool) -> String {
        let bytes = render_notation(
            markdown,
            None,
            &RenderOptions {
                pleading: Some(RAILED),
                preview,
                ..RenderOptions::default()
            },
        )
        .unwrap();
        part(&bytes, "word/document.xml")
    }

    /// The `<w:p>` whose text contains `needle`.
    fn paragraph_with<'a>(document: &'a str, needle: &str) -> &'a str {
        let at = document.find(needle).expect(needle);
        let start = document[..at].rfind("<w:p>").expect("paragraph start");
        let end = at + document[at..].find("</w:p>").expect("paragraph end");
        &document[start..end]
    }

    /// LAW-239: a draft's counsel signature is an italic `/s/ DRAFT` on a
    /// bottom-border rule, `DRAFT` highlighted; its open date is highlighted;
    /// the judge's lines stay plain.
    #[test]
    fn a_draft_counsel_signature_sits_on_its_rule_with_draft_highlighted() {
        let document = proposed_order(PROPOSED_ORDER, true);
        let signature = paragraph_with(&document, ">DRAFT<");
        assert!(
            signature.contains("<w:pBdr><w:bottom w:val=\"single\""),
            "{signature}"
        );
        assert!(
            signature.contains("<w:i/></w:rPr><w:t xml:space=\"preserve\">/s/ </w:t>"),
            "{signature}"
        );
        assert!(
            signature.contains(
                "<w:i/><w:highlight w:val=\"yellow\"/></w:rPr><w:t xml:space=\"preserve\">DRAFT</w:t>"
            ),
            "{signature}"
        );
        assert!(!signature.contains("____"), "{signature}");
        assert!(!signature.contains("Pat Sample"), "{signature}");

        let date = paragraph_with(&document, "{{custom_datetime__signed_on}}");
        assert!(
            date.contains(
                "<w:highlight w:val=\"yellow\"/></w:rPr><w:t xml:space=\"preserve\">{{custom_datetime__signed_on}}</w:t>"
            ),
            "{date}"
        );
        assert!(
            date.contains("<w:r><w:t xml:space=\"preserve\">DATED: </w:t>"),
            "{date}"
        );

        for line in ["DISTRICT COURT JUDGE: ____", "Dated: ____"] {
            let judge = paragraph_with(&document, line);
            assert!(!judge.contains("w:highlight"), "{judge}");
            assert!(!judge.contains("w:pBdr"), "{judge}");
            assert!(!judge.contains("<w:i/>"), "{judge}");
        }
        assert_eq!(document.matches("<w:pBdr>").count(), 1, "{document}");
    }

    /// The synthetic final signature underlines its text.
    #[test]
    fn a_signed_counsel_signature_underlines_its_text() {
        let signed = PROPOSED_ORDER
            .replace("{{custom_datetime__signed_on}}", "1 March 2027")
            .replace(
                crate::paper::COUNSEL_SIGNATURE,
                &crate::paper::signed_counsel_signature("Pat Sample"),
            );
        let document = proposed_order(&signed, false);
        let signature = paragraph_with(&document, ">/s/ Pat Sample</w:t>");
        assert!(!signature.contains("<w:pBdr>"), "{signature}");
        assert!(signature.contains(r#"<w:i/><w:u w:val="single"/></w:rPr><w:t xml:space="preserve">/s/ Pat Sample</w:t>"#), "{signature}");
        assert!(!document.contains("DRAFT"), "{document}");
        assert!(!document.contains("w:highlight"), "{document}");
        assert!(!document.contains("counsel-signature"), "{document}");
    }

    /// Without `preview`, an unanswered placeholder is not highlighted.
    #[test]
    fn only_a_preview_highlights_open_items() {
        let document = proposed_order(PROPOSED_ORDER, false);
        let date = paragraph_with(&document, "{{custom_datetime__signed_on}}");
        assert!(!date.contains("w:highlight"), "{date}");
    }

    #[test]
    fn a_stipulation_justifies_its_prose_and_breaks_before_the_proposed_order() {
        let document = proposed_order(
            "<!-- stipulation -->\n\nThe parties stipulate as follows.\n\n\
             1. First term.\n\n<!-- proposed-order -->\n\nIT IS SO ORDERED.\n",
            false,
        );
        let prose = paragraph_with(&document, "The parties stipulate");
        assert!(
            prose.contains(r#"<w:ind w:firstLine="720"/><w:jc w:val="both"/>"#),
            "{prose}"
        );
        let term = paragraph_with(&document, "First term.");
        assert!(term.contains("1.</w:t></w:r><w:r><w:tab/></w:r>"), "{term}");
        let order = document
            .find("[Proposed] Order")
            .expect("proposed order heading");
        let break_at = document[..order]
            .rfind("<w:pageBreakBefore/>")
            .expect("page break");
        assert!(document[break_at..order].matches("<w:p>").count() <= 1);
        assert!(order < document.find("IT IS SO ORDERED.").unwrap());
    }

    #[test]
    fn deep_headings_rules_and_table_cell_breaks_keep_their_word_shapes() {
        let source = "### Third\n\n#### Fourth\n\n##### Fifth\n\n###### Sixth\n\n---\n\n\
                      | Party | Address |\n| --- | --- |\n| Example Party | One<br>Two |\n";
        let bytes = render_notation(source, None, &RenderOptions::default()).unwrap();
        let document = part(&bytes, "word/document.xml");
        for (style, text) in [
            ("Heading2", "Third"),
            ("Heading3", "Fourth"),
            ("Heading4", "Fifth"),
            ("Heading5", "Sixth"),
        ] {
            let paragraph = paragraph_with(&document, text);
            assert!(
                paragraph.contains(&format!(r#"<w:pStyle w:val="{style}"/>"#)),
                "{paragraph}"
            );
        }
        assert!(document.contains("────────────────────────"), "{document}");
        let cell = paragraph_with(&document, "One");
        assert!(cell.contains("<w:br/>") && cell.contains("Two"), "{cell}");
    }

    #[test]
    fn a_wide_wordmark_letterhead_sets_the_brand_face_address_and_bronze_rule() {
        let header = |logo: &'static [u8]| {
            let bytes = render_notation(
                "Body.",
                Some(&RenderLetterhead {
                    name: "Example Brand",
                    entity: "Example Brand",
                    phone: "",
                    email: "contact@examplefirm.test",
                    web: "",
                    postal_address: "1 Example Way\n\n Example City, NV 00000 ",
                    font_family: "Example Serif",
                    wide_wordmark: true,
                    logo_png: logo,
                }),
                &RenderOptions::default(),
            )
            .unwrap();
            part(&bytes, "word/header2.xml")
        };
        let drawn = header(b"png");
        assert!(drawn.contains(r#"cx="2423160" cy="342984""#), "{drawn}");
        assert!(!drawn.contains("EXAMPLE BRAND"), "{drawn}");
        let typed = header(&[]);
        assert!(
            typed.contains("092039") && typed.contains("85714F"),
            "{typed}"
        );
        assert!(
            typed.contains(r#"<w:rFonts w:ascii="Example Serif" w:hAnsi="Example Serif"/>"#),
            "{typed}"
        );
        assert!(typed.contains(">1 Example Way<") && typed.contains(">Example City, NV 00000<"));
    }

    /// A captioned office footer may centre its page number instead of printing "Page N of M" beside the title.
    #[test]
    fn an_office_footer_can_centre_its_page_number() {
        let markdown = "```caption\ncourt: SUPERIOR COURT OF WASHINGTON, COUNTY OF SAMPLE\n\
            parties: In re the Marriage of:\ncase: No. __________\noffice: SAMPLE LAW\n\
            page_number_position: bottom_center\n```\n\n# NOTICE\n\nCounsel appears.\n";
        let package = render_notation(
            markdown,
            None,
            &RenderOptions {
                pleading: Some(RAILED),
                ..RenderOptions::default()
            },
        )
        .unwrap();
        let footer = part(&package, "word/footer1.xml");
        let centred = footer.split("<w:tbl>").next().unwrap();
        assert!(
            centred.contains(r#"<w:jc w:val="center"/>"#) && centred.contains(" PAGE "),
            "{footer}"
        );
        assert!(!footer.contains("Page "), "{footer}");
        assert!(footer.contains("SAMPLE LAW"), "{footer}");
    }
    #[test]
    fn table_cells_keep_code_and_line_breaks_and_quotes_shift_their_runs() {
        let markdown = "| Term | Note |\n| --- | --- |\n| `fee` | one<br>two |\n\n\
                        > A *quoted* claim.[^1]\n\nAn unknown[^missing] reference.\n\n[^1]: The note.\n";
        let table = tables(markdown).remove(0);
        assert_eq!(table.rows[1][0].text, "fee");
        assert_eq!(table.rows[1][1].text, "one\ntwo");
        let quoted = paragraphs(markdown)
            .into_iter()
            .find(|paragraph| paragraph.text.contains("quoted"))
            .unwrap();
        assert!(quoted.text.starts_with("    A "), "{}", quoted.text);
        let italic = quoted.italics[0].clone();
        assert_eq!(&quoted.text[italic], "quoted");
        assert!(matches!(quoted.fields[0], (offset, _) if offset == quoted.text.len()));
        let unknown = paragraphs(markdown)
            .into_iter()
            .find(|paragraph| paragraph.text.contains("unknown"))
            .unwrap();
        assert!(unknown.text.contains("missing"), "{}", unknown.text);
    }

    #[test]
    fn a_preview_highlights_open_items_in_tables_and_footnotes_keep_every_paragraph() {
        let source = "| Item | Value |\n| --- | --- |\n| Fee | {{custom_text__fee}} |\n\n\
                      Body {{ unclosed.[^1]\n\n[^1]: First note paragraph.\n\n    Second note paragraph.\n";
        let bytes = render_notation(
            source,
            None,
            &RenderOptions {
                preview: true,
                ..RenderOptions::default()
            },
        )
        .unwrap();
        let document = part(&bytes, "word/document.xml");
        assert!(
            document.contains(r#"<w:highlight w:val="yellow"/>"#),
            "{document}"
        );
        let footnotes = part(&bytes, "word/footnotes.xml");
        assert!(footnotes.contains("First note paragraph."), "{footnotes}");
        assert!(footnotes.contains("Second note paragraph."), "{footnotes}");
        assert_eq!(footnotes.matches("</w:p><w:p>").count(), 1, "{footnotes}");
    }

    /// A signature marker inside a paragraph signs that paragraph, and a
    /// `<br>` standing alone after the last paragraph is its own empty line.
    #[test]
    fn inline_signatures_and_trailing_breaks_keep_their_blocks() {
        let blocks = super::source_blocks("Respectfully submitted, <!-- counsel-signature -->\n");
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].text.starts_with("Respectfully submitted, /s/ "));
        let blocks = super::source_blocks("Intro.\n\n<br>\n");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1].text, "\n");
    }

    #[test]
    fn a_reference_whose_label_differs_in_case_from_its_note_stays_as_written() {
        let paragraphs = paragraphs("Text[^A] here.\n\n[^a]: The note.\n");
        assert!(
            paragraphs[0].text.contains("[^A]"),
            "an unmatched reference keeps its source spelling"
        );
        assert!(paragraphs[0].fields.is_empty());
    }

    #[test]
    fn empty_runs_tables_and_footer_columns_render_their_placeholders() {
        let plain = super::RunStyle {
            bold: false,
            italic: false,
            underline: false,
            highlight: false,
            anchor: false,
        };
        assert_eq!(super::runs_xml("", plain), "");
        assert_eq!(
            super::table_xml(&super::Table { rows: Vec::new() }, 9360),
            ""
        );
        let footer = super::office_footer_xml(
            None,
            &[],
            crate::paper::PageNumberPosition::BottomCenter,
            false,
        );
        assert_eq!(footer.matches("<w:p/>").count(), 2, "{footer}");
        let split = super::caption_table([4680, 4680], 480, &[String::new(), String::new()], true);
        assert!(!split.contains("w:cantSplit"));
        let kept = super::caption_table([4680, 4680], 480, &[String::new(), String::new()], false);
        assert!(kept.contains(r#"<w:trHeight w:val="480" w:hRule="atLeast"/>"#));
    }

    /// Counsel sits at half the text width without a rail, and at the center
    /// of the sheet on California paper.
    #[test]
    fn a_caption_divides_by_its_paper() {
        let body = CAPTIONED.replacen("```caption\n", "```caption\ncalifornia: true\n", 1);
        assert_ne!(body, CAPTIONED);
        let render = |markdown: &str, frame| {
            let options = RenderOptions {
                pleading: Some(frame),
                ..RenderOptions::default()
            };
            part(
                &render_notation(markdown, None, &options).unwrap(),
                "word/document.xml",
            )
        };
        let center = RAILED.to_page_center_twips();
        assert!(render(&body, RAILED).contains(&format!(r#"w:w="{center}""#)));
        let unrailed = render(CAPTIONED, UNRAILED);
        assert!(unrailed.contains("<w:tbl>"));
        assert!(!unrailed.contains(&format!(r#"w:w="{center}""#)));
    }

    /// A note holding a table keeps only its prose, an authority link with no
    /// text cites nothing, and a list inside a list item starts a new block.
    #[test]
    fn unusual_blocks_keep_their_text_and_nothing_else() {
        let markdown = "<!-- table-of-authorities -->\n\nA claim.[^1] \
                        [](https://example.com \"authority\")\n\n- - Nested\n\n\
                        [^1]: The note.\n\n    | A |\n    | --- |\n    | cell |\n";
        let bytes = render_notation(markdown, None, &RenderOptions::default()).unwrap();
        let notes = part(&bytes, "word/footnotes.xml");
        assert!(
            notes.contains("The note.") && !notes.contains("cell"),
            "{notes}"
        );
        let document = part(&bytes, "word/document.xml");
        assert!(document.contains("Nested"));
        assert!(!document.contains("example.com"), "{document}");
    }

    #[test]
    fn a_table_without_columns_draws_nothing() {
        assert_eq!(
            super::table_xml(&super::Table { rows: Vec::new() }, 9360),
            ""
        );
    }

    /// A tight list item holds no paragraph of its own, so a note after its
    /// heading opens one.
    #[test]
    fn a_footnote_with_no_open_paragraph_opens_one() {
        let found = paragraphs("- # Heading\n  [^1]\n\n[^1]: The note.\n");
        assert_eq!(
            found.len(),
            2,
            "one paragraph for the heading, one for its note"
        );
        assert!(matches!(
            found[1].fields[..],
            [(0, super::InlineField::Footnote { id: 1, first: true })]
        ));
    }

    #[test]
    fn links_loose_items_and_empty_headings_keep_only_their_text() {
        let text = |markdown: &str| {
            paragraphs(markdown)
                .into_iter()
                .map(|paragraph| paragraph.text)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            text("See [the site](https://example.com).\n"),
            ["See the site."]
        );
        assert_eq!(text("- one\n\n- two\n"), ["• one", "• two"]);
        assert_eq!(text("#\n\nBody.\n"), ["Body."]);
        let mut paragraph = super::Paragraph::default();
        super::append_text(&mut paragraph, "", true, true);
        assert!(paragraph.italics.is_empty() && paragraph.bold.is_empty());
    }
}
