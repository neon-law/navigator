//! The court-paper parts of a pleading body, read once for both renders.
//!
//! A pleading's Markdown carries three things plain Markdown cannot say:
//! who the parties are (the caption), what the paper is called (its
//! footer title), and which blocks must stay on one page (a request with
//! its response, a verification with its signature). The PDF and the Word
//! output both need the same answers, so this module is the one place
//! that reads them; `pdf` depends on `word`, so the model lives here.
//!
//! # Authoring
//!
//! The caption is one fenced block whose info string is `caption`. Each
//! line is `field: value`, and a field repeats once per printed line:
//!
//! ~~~text
//! ```caption
//! counsel: Pat Counsel, Esq.
//! counsel: SBN 000000
//! court: SUPERIOR COURT OF CALIFORNIA
//! parties: SAMPLE PLAINTIFF, Plaintiff,
//! case: Case No. 00CV000000
//! ```
//! ~~~
//!
//! - `counsel` — the attorney block, top left, from line 1.
//! - `court` — the court's title, centred from line 8.
//! - `parties` — the left cell of the two-column caption.
//! - `case` — the right cell: case number, department, judge.
//! - `footer` — the short title the footer prints.
//! - `office` — counsel's office, printed in the footer of every page
//!   instead of a counsel block at the top (Washington).
//! - `page_count: true` — print the total page count at the top left of
//!   page 1, for a clerk whose local rule asks for it.
//!
//! A filing's caption is not authored: [`crate::matter::compose`] builds
//! it from the Project's matter and the notation's frontmatter, and
//! [`Caption::to_fence`] hands it to this reader.
//!
//! The document's `#` heading supplies the footer title unless the caption
//! supplies its own title or explicitly suppresses it with `footer:`.
//!
//! A block that must stay whole is wrapped in `<!-- keep -->` and
//! `<!-- /keep -->` comments, recognised by [`keep_marker`].
//!
//! # Answers
//!
//! The CLI wraps each questionnaire answer in `**…**` (with Markdown
//! escapes) before substituting it, so a reader can find every fact
//! particular to a matter. Inside a caption line that markup would print
//! literally, so [`plain_answer`] strips exactly the markup
//! `pdf::markdown::bold_answer` adds and nothing else.

use std::fmt::Write as _;

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// A half-inch first-line indent for California pleading prose.
pub const CALIFORNIA_FIRST_LINE_TWIPS: u32 = 720;

/// A Project's choice of where the footer prints page numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageNumberPosition {
    BottomCenter,
    Left,
}

/// Optional rendering preferences from the Project's matter block.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CourtPaperStyle {
    pub page_number_position: Option<PageNumberPosition>,
    pub roman_front_matter: bool,
    pub bold_exhibit_references: bool,
}

/// Parse the document Markdown dialect used by the PDF and HTML renderers.
#[must_use]
pub fn document_events(markdown: &str) -> Parser<'_> {
    Parser::new_ext(
        markdown,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES,
    )
}

/// Parse filing Markdown with `CommonMark` footnotes enabled.
#[must_use]
pub fn filing_events(markdown: &str) -> Parser<'_> {
    Parser::new_ext(
        markdown,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_FOOTNOTES,
    )
}

/// Source ranges where adding strong emphasis preserves Markdown structure.
pub fn plain_prose_spans(markdown: &str) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    let mut excluded: usize = 0;
    filing_events(markdown)
        .into_offset_iter()
        .filter_map(move |(event, range)| match event {
            Event::Start(Tag::Strong | Tag::CodeBlock(_) | Tag::Link { .. }) => {
                excluded += 1;
                None
            }
            Event::End(TagEnd::Strong | TagEnd::CodeBlock | TagEnd::Link) => {
                excluded = excluded.saturating_sub(1);
                None
            }
            Event::Text(_) if excluded == 0 => Some(range),
            _ => None,
        })
}

/// Footnote definitions, keyed by their Markdown label and stripped of the
/// four-space indentation that belongs to the definition rather than its body.
#[must_use]
pub fn footnote_definitions(markdown: &str) -> std::collections::BTreeMap<String, String> {
    filing_events(markdown)
        .into_offset_iter()
        .filter_map(|(event, range)| {
            let Event::Start(Tag::FootnoteDefinition(label)) = event else {
                return None;
            };
            let (_, definition) = markdown[range].split_once("]:")?;
            let mut lines = definition.lines();
            let mut body = lines.next().unwrap_or_default().trim_start().to_string();
            for line in lines {
                body.push('\n');
                body.push_str(line.strip_prefix("    ").unwrap_or(line));
            }
            Some((label.into_string(), body))
        })
        .collect()
}

/// The generated tables a brief can request at a top-level Markdown comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BriefTable {
    Contents,
    Authorities,
}

impl BriefTable {
    #[must_use]
    pub fn from_comment(comment: &str) -> Option<Self> {
        match comment.trim() {
            "<!-- table-of-contents -->" => Some(Self::Contents),
            "<!-- table-of-authorities -->" => Some(Self::Authorities),
            _ => None,
        }
    }

    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Contents => "TABLE OF CONTENTS",
            Self::Authorities => "TABLE OF AUTHORITIES",
        }
    }
}

/// A Markdown link with this title contributes its displayed text to the
/// table of authorities. The destination stays the link to the source.
pub const AUTHORITY_LINK_TITLE: &str = "authority";

/// Referenced notes in first-use order. Unused definitions do not print.
#[must_use]
pub fn referenced_footnotes(markdown: &str) -> Vec<(String, String)> {
    let mut definitions = footnote_definitions(markdown);
    let mut in_definition = false;
    filing_events(markdown)
        .filter_map(|event| match event {
            Event::Start(Tag::FootnoteDefinition(_)) => {
                in_definition = true;
                None
            }
            Event::End(TagEnd::FootnoteDefinition) => {
                in_definition = false;
                None
            }
            Event::FootnoteReference(label) if !in_definition => definitions
                .remove(label.as_ref())
                .map(|body| (label.into_string(), body)),
            _ => None,
        })
        .collect()
}

/// The longest title, in characters, the footer carries on its one line:
/// at 10pt, about what fits the 6.5in text column.
pub const FOOTER_TITLE_MAX_CHARS: usize = 90;

/// The info string that marks the caption block.
pub const CAPTION_FENCE: &str = "caption";

/// Why a pleading body's court-paper parts could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PaperError {
    /// A caption line is not `field: value`.
    #[error("caption line {line} is not `field: value`")]
    MalformedLine { line: usize },
    /// A caption line names a field the caption does not have.
    #[error(
        "caption line {line} names no caption field (counsel, court, parties, case, footer, \
         office, page_count)"
    )]
    UnknownField { line: usize },
    /// A body has one caption; a second block is ambiguous.
    #[error("a pleading carries one caption block")]
    SecondCaption,
}

/// The first-page caption, one entry per printed line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Caption {
    pub counsel: Vec<String>,
    pub court: Vec<String>,
    pub parties: Vec<String>,
    /// A cross-complaint's block, printed under a rule beneath `parties`
    /// in the same cell, which widens to hold both.
    pub cross_parties: Vec<String>,
    pub case: Vec<String>,
    /// The short title the footer prints. An explicit empty value suppresses
    /// it, while a missing field uses the paper's `#` heading.
    pub footer: Option<String>,
    /// Counsel's office, one line each, printed in every page's footer
    /// beside the title and "Page N of M" — where a Washington paper puts
    /// counsel instead of the top-left block.
    pub office: Vec<String>,
    /// Print the paper's total page count at the top left of page 1.
    pub page_count: bool,
    /// Divide the caption at the physical center of a California sheet.
    pub california: bool,
    pub court_paper_style: CourtPaperStyle,
}

impl Caption {
    /// This caption as the fenced block [`parse`] reads, so a caption
    /// composed from a matter reaches both renders through the one reader.
    #[must_use]
    pub fn to_fence(&self) -> String {
        let mut out = format!("```{CAPTION_FENCE}\n");
        let fields = [
            ("counsel", &self.counsel),
            ("court", &self.court),
            ("parties", &self.parties),
            ("cross_parties", &self.cross_parties),
            ("case", &self.case),
        ];
        for (field, lines) in fields {
            for line in lines {
                let _ = writeln!(out, "{field}: {line}");
            }
        }
        if let Some(footer) = &self.footer {
            let _ = writeln!(out, "footer: {footer}");
        }
        for line in &self.office {
            let _ = writeln!(out, "office: {line}");
        }
        if self.page_count {
            out.push_str("page_count: true\n");
        }
        if self.california {
            out.push_str("california: true\n");
        }
        if let Some(position) = self.court_paper_style.page_number_position {
            let position = match position {
                PageNumberPosition::BottomCenter => "bottom_center",
                PageNumberPosition::Left => "left",
            };
            let _ = writeln!(out, "page_number_position: {position}");
        }
        if self.court_paper_style.roman_front_matter {
            out.push_str("roman_front_matter: true\n");
        }
        if self.court_paper_style.bold_exhibit_references {
            out.push_str("bold_exhibit_references: true\n");
        }
        out.push_str("```\n\n");
        out
    }
}

impl Paper {
    /// The caption's footer title, or the heading if the caption leaves
    /// the choice to the renderer. An explicit empty value prints no title.
    #[must_use]
    pub fn footer(&self) -> Option<&str> {
        self.caption
            .as_ref()
            .and_then(|caption| caption.footer.as_deref())
            .or(self.title.as_deref())
            .filter(|title| !title.is_empty())
    }

    /// The declared footer position, or the court frame's existing position.
    #[must_use]
    pub fn page_number_position(&self) -> PageNumberPosition {
        self.caption
            .as_ref()
            .map_or(PageNumberPosition::BottomCenter, |caption| {
                caption.court_paper_style.page_number_position.unwrap_or(
                    if caption.office.is_empty() {
                        PageNumberPosition::BottomCenter
                    } else {
                        PageNumberPosition::Left
                    },
                )
            })
    }

    /// Byte boundary after the last generated front-matter table.
    #[must_use]
    pub fn roman_front_matter_end(&self) -> Option<usize> {
        let caption = self.caption.as_ref()?;
        // CRC 2.109 requires consecutive Arabic page numbers for California trial filings.
        if caption.california || !caption.court_paper_style.roman_front_matter {
            return None;
        }
        let mut container_depth: usize = 0;
        filing_events(&self.body)
            .into_offset_iter()
            .filter_map(|(event, range)| match event {
                Event::Start(
                    Tag::BlockQuote(_) | Tag::List(_) | Tag::Table(_) | Tag::FootnoteDefinition(_),
                ) => {
                    container_depth += 1;
                    None
                }
                Event::End(
                    TagEnd::BlockQuote(_)
                    | TagEnd::List(_)
                    | TagEnd::Table
                    | TagEnd::FootnoteDefinition,
                ) => {
                    container_depth = container_depth.saturating_sub(1);
                    None
                }
                Event::Html(html)
                    if container_depth == 0 && BriefTable::from_comment(&html).is_some() =>
                {
                    Some(range.end)
                }
                _ => None,
            })
            .last()
    }
}

/// Marks the body of a Nevada stipulation after the caption has been composed.
pub const STIPULATION: &str = "<!-- stipulation -->";
/// Starts the proposed order on its own page with the court heading.
pub const PROPOSED_ORDER: &str = "<!-- proposed-order -->";

/// A pleading body split into the parts both renders treat specially.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paper {
    pub caption: Option<Caption>,
    /// The first `#` heading's text, before any footer abbreviation.
    pub title: Option<String>,
    /// The Markdown with the caption block removed.
    pub body: String,
}

/// An open or close marker for a block that must stay on one page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    Open,
    Close,
}

/// Read a raw HTML token as a [`Keep`] marker: `<!-- keep -->` opens a
/// group and `<!-- /keep -->` closes it. Case and inner spacing are free.
#[must_use]
pub fn keep_marker(html: &str) -> Option<Keep> {
    let inner = html
        .trim()
        .strip_prefix("<!--")?
        .strip_suffix("-->")?
        .trim()
        .to_ascii_lowercase();
    match inner.as_str() {
        "keep" => Some(Keep::Open),
        "/keep" => Some(Keep::Close),
        _ => None,
    }
}

/// The text a declared Signer Box prints when no answer fills it: an HTML
/// comment the fill writes in place of the placeholder, which each render
/// draws as an empty rule for the signer to complete by hand. A comment, so
/// a final-document scan — which never reads a comment — passes it, while
/// the renders that know it draw the rule. `forms::notation::SIGNER_BOX` and
/// `rules::final_document::SIGNER_BOX` carry the same bytes; `views` pins
/// the three together.
pub const SIGNER_BOX: &str = "<!-- signer-box -->";

/// Whether `html` is the Signer Box marker, in any case or inner spacing.
#[must_use]
pub fn is_signer_box(html: &str) -> bool {
    html.trim()
        .strip_prefix("<!--")
        .and_then(|value| value.strip_suffix("-->"))
        .is_some_and(|inner| inner.trim().eq_ignore_ascii_case("signer-box"))
}

/// The fields a signer's anchor can name: `{{client.signature}}`,
/// `{{client.initials}}`, `{{client.date}}`.
pub const SIGNING_FIELDS: [&str; 3] = ["signature", "initials", "date"];

/// The text an e-signature provider keys a field off: unique per occurrence
/// of a `(signer, field)` pair, so it places exactly one tab per anchor. The
/// portal's retainer render and the offline render share it, so a manifest
/// built from either finds its anchors in both.
#[must_use]
pub fn signature_anchor(signer: &str, field: &str, n: usize) -> String {
    format!("{SIGNATURE_ANCHOR_PREFIX}{signer}-{field}-{n}")
}

/// The prefix every [`signature_anchor`] starts with: a text-layer word that
/// begins with it is a provider anchor.
pub const SIGNATURE_ANCHOR_PREFIX: &str = "nlsig-";

/// One place a signer signs, initials, or dates: a rule the renders draw
/// with [`SigningLine::anchor`] printed invisibly on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigningLine {
    pub signer: String,
    pub field: String,
    pub anchor: String,
}

impl SigningLine {
    /// The caption printed under the rule.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self.field.as_str() {
            "initials" => "Initials",
            "date" => "Date signed",
            _ => "Signature",
        }
    }

    /// How long the rule runs, in inches.
    #[must_use]
    pub fn width_inches(&self) -> f64 {
        match self.field.as_str() {
            "initials" => 1.0,
            "date" => 2.0,
            _ => 3.0,
        }
    }
}

/// `body` with each signature anchor — `{{<signer>.signature}}`,
/// `{{<signer>.initials}}`, `{{<signer>.date}}` — replaced by a signing-line
/// marker carrying its [`signature_anchor`], numbered per `(signer, field)`
/// in document order, so a render never prints the braces (LAW-344). Any
/// other `{{…}}` is left as it is.
#[must_use]
pub fn mark_signing_lines(body: &str) -> String {
    let mut counts: std::collections::BTreeMap<(String, String), usize> =
        std::collections::BTreeMap::new();
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(start) = rest.find("{{") {
        let Some(length) = rest[start..].find("}}").map(|end| end + 2) else {
            break;
        };
        let inner = rest[start + 2..start + length - 2].trim();
        out.push_str(&rest[..start]);
        match inner.split_once('.') {
            Some((signer, field))
                if SIGNING_FIELDS.contains(&field)
                    && !signer.is_empty()
                    && signer.chars().all(|c| c.is_ascii_lowercase() || c == '_') =>
            {
                let n = counts
                    .entry((signer.to_string(), field.to_string()))
                    .or_insert(0);
                *n += 1;
                let _ = write!(
                    out,
                    "<!-- signing-line: {} -->",
                    signature_anchor(signer, field, *n)
                );
            }
            _ => out.push_str(&rest[start..start + length]),
        }
        rest = &rest[start + length..];
    }
    out.push_str(rest);
    out
}

/// Read a raw HTML token as a [`mark_signing_lines`] marker.
#[must_use]
pub fn signing_line(html: &str) -> Option<SigningLine> {
    let anchor = html
        .trim()
        .strip_prefix("<!--")?
        .strip_suffix("-->")?
        .trim()
        .strip_prefix("signing-line:")?
        .trim();
    let mut parts = anchor.strip_prefix("nlsig-")?.rsplitn(3, '-');
    let _n: usize = parts.next()?.parse().ok()?;
    let field = parts.next()?;
    let signer = parts.next()?;
    SIGNING_FIELDS.contains(&field).then(|| SigningLine {
        signer: signer.to_string(),
        field: field.to_string(),
        anchor: anchor.to_string(),
    })
}

/// Where counsel signs a court filing: the author writes this marker in its
/// own paragraph. Both renders draw it as italic `/s/ DRAFT` on a signature
/// rule (the paragraph's bottom border), with `DRAFT` highlighted, until a
/// final render names counsel through [`signed_counsel_signature`].
pub const COUNSEL_SIGNATURE: &str = "<!-- counsel-signature -->";

/// What a counsel signature line prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CounselSignature {
    /// A draft: `/s/ DRAFT`, with `DRAFT` highlighted.
    Draft,
    /// A final render: `/s/` and counsel's name.
    Signed(String),
}

impl CounselSignature {
    /// The text the line prints after `/s/ `.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Draft => "DRAFT",
            Self::Signed(name) => name,
        }
    }
}

/// The marker a final render writes in place of [`COUNSEL_SIGNATURE`]: the
/// same line, signed `/s/ <name>`. A `--` cannot sit inside an HTML comment,
/// so the name is written with single hyphens.
#[must_use]
pub fn signed_counsel_signature(name: &str) -> String {
    let mut name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    while name.contains("--") {
        name = name.replace("--", "-");
    }
    format!("<!-- counsel-signature: {name} -->")
}

/// `body` with every draft counsel signature signed `/s/ <name>`.
#[must_use]
pub fn sign_counsel_signatures(body: &str, name: &str) -> String {
    let signed = signed_counsel_signature(name);
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(start) = rest.find("<!--") {
        let Some(length) = rest[start..].find("-->").map(|end| end + "-->".len()) else {
            break;
        };
        let comment = &rest[start..start + length];
        out.push_str(&rest[..start]);
        if counsel_signature(comment) == Some(CounselSignature::Draft) {
            out.push_str(&signed);
        } else {
            out.push_str(comment);
        }
        rest = &rest[start + length..];
    }
    out.push_str(rest);
    out
}

/// `body` with `line` inserted as its own paragraph above each counsel
/// signature block. The marker is authored alone on its line, so the line
/// start — not the comment itself — is where the date goes.
#[must_use]
pub fn insert_before_counsel_signatures(body: &str, line: &str) -> String {
    let mut out = String::with_capacity(body.len() + line.len() + 2);
    let mut rest = body;
    while let Some(start) = rest.find("<!--") {
        let Some(length) = rest[start..].find("-->").map(|end| end + "-->".len()) else {
            break;
        };
        if counsel_signature(&rest[start..start + length]).is_some() {
            let line_start = rest[..start].rfind('\n').map_or(0, |at| at + 1);
            out.push_str(&rest[..line_start]);
            out.push_str(line);
            out.push_str("\n\n");
            out.push_str(&rest[line_start..start + length]);
        } else {
            out.push_str(&rest[..start + length]);
        }
        rest = &rest[start + length..];
    }
    out.push_str(rest);
    out
}

/// Whether `body` still carries a draft counsel signature.
#[must_use]
pub fn has_draft_counsel_signature(body: &str) -> bool {
    body.split("<!--").skip(1).any(|after| {
        after.find("-->").is_some_and(|end| {
            counsel_signature(&format!("<!--{}-->", &after[..end])) == Some(CounselSignature::Draft)
        })
    })
}

/// Whether `body` carries a counsel signature block at all, draft or
/// signed. A pleading's date line belongs above every one of them, and the
/// final-export gate asks after them together with `matter.signed_on`.
#[must_use]
pub fn has_counsel_signature(body: &str) -> bool {
    body.split("<!--").skip(1).any(|after| {
        after
            .find("-->")
            .is_some_and(|end| counsel_signature(&format!("<!--{}-->", &after[..end])).is_some())
    })
}

/// Read a raw HTML token as a counsel signature marker, in any case or inner
/// spacing: bare is a draft, `counsel-signature: <name>` is signed.
#[must_use]
pub fn counsel_signature(html: &str) -> Option<CounselSignature> {
    let inner = html
        .trim()
        .strip_prefix("<!--")?
        .strip_suffix("-->")?
        .trim();
    let lower = inner.to_ascii_lowercase();
    let rest = lower.strip_prefix("counsel-signature")?;
    if rest.trim().is_empty() {
        return Some(CounselSignature::Draft);
    }
    let name = inner["counsel-signature".len()..]
        .trim_start()
        .strip_prefix(':')?
        .trim();
    if name.is_empty() {
        Some(CounselSignature::Draft)
    } else {
        Some(CounselSignature::Signed(name.to_string()))
    }
}

/// Whether `html` is a `<br>` tag. Spacing and a trailing slash are free
/// (`<br>`, `<br/>`, `<br />`), and the name is case-insensitive. A cell
/// uses this where a Markdown hard break cannot sit inside a table.
#[must_use]
pub fn is_html_line_break(html: &str) -> bool {
    let inner = html
        .trim()
        .strip_prefix('<')
        .and_then(|value| value.strip_suffix('>'))
        .map(str::trim);
    let Some(inner) = inner else {
        return false;
    };
    inner
        .split_whitespace()
        .next()
        .unwrap_or(inner)
        .trim_end_matches('/')
        .eq_ignore_ascii_case("br")
}

/// Split a pleading body into its caption, title, and remaining Markdown.
///
/// # Errors
///
/// Returns [`PaperError`] when the caption block is malformed or repeated.
pub fn parse(markdown: &str) -> Result<Paper, PaperError> {
    let mut caption: Option<Caption> = None;
    let mut removed: Option<std::ops::Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut in_title = false;
    let mut title_done = false;
    let mut fence: Option<String> = None;
    let mut fence_start = 0;

    for (event, range) in Parser::new_ext(markdown, Options::empty()).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info)))
                if info.split_whitespace().next() == Some(CAPTION_FENCE) =>
            {
                if caption.is_some() {
                    return Err(PaperError::SecondCaption);
                }
                fence = Some(String::new());
                fence_start = range.start;
            }
            Event::Text(text) if fence.is_some() => {
                if let Some(buffer) = fence.as_mut() {
                    buffer.push_str(&text);
                }
            }
            Event::End(TagEnd::CodeBlock) if fence.is_some() => {
                let text = fence.take().unwrap_or_default();
                caption = Some(parse_caption(&text)?);
                removed = Some(fence_start..range.end);
            }
            Event::Start(Tag::Heading {
                level: HeadingLevel::H1,
                ..
            }) if !title_done => {
                in_title = true;
                title = Some(String::new());
            }
            Event::Text(text) | Event::Code(text) if in_title => {
                if let Some(buffer) = title.as_mut() {
                    buffer.push_str(&text);
                }
            }
            Event::End(TagEnd::Heading(HeadingLevel::H1)) if in_title => {
                in_title = false;
                title_done = true;
            }
            _ => {}
        }
    }

    let body = removed.map_or_else(
        || markdown.to_string(),
        |range| format!("{}{}", &markdown[..range.start], &markdown[range.end..]),
    );
    Ok(Paper {
        caption,
        title: title
            .map(|t| collapse_whitespace(&t))
            .filter(|t| !t.is_empty()),
        body,
    })
}

fn parse_caption(block: &str) -> Result<Caption, PaperError> {
    let mut caption = Caption::default();
    for (index, line) in block.lines().enumerate() {
        let line_number = index + 1;
        if line.trim().is_empty() {
            continue;
        }
        let (field, value) = line
            .split_once(':')
            .ok_or(PaperError::MalformedLine { line: line_number })?;
        let target = match field.trim() {
            "counsel" => &mut caption.counsel,
            "court" => &mut caption.court,
            "parties" => &mut caption.parties,
            "cross_parties" => &mut caption.cross_parties,
            "case" => &mut caption.case,
            "office" => &mut caption.office,
            "footer" => {
                caption.footer = Some(plain_answer(value.trim()));
                continue;
            }
            "page_count" => {
                caption.page_count = value.trim().eq_ignore_ascii_case("true");
                continue;
            }
            "california" => {
                caption.california = value.trim().eq_ignore_ascii_case("true");
                continue;
            }
            "page_number_position" => {
                caption.court_paper_style.page_number_position = Some(match value.trim() {
                    "bottom_center" => PageNumberPosition::BottomCenter,
                    "left" => PageNumberPosition::Left,
                    _ => return Err(PaperError::MalformedLine { line: line_number }),
                });
                continue;
            }
            "roman_front_matter" => {
                caption.court_paper_style.roman_front_matter =
                    value.trim().eq_ignore_ascii_case("true");
                continue;
            }
            "bold_exhibit_references" => {
                caption.court_paper_style.bold_exhibit_references =
                    value.trim().eq_ignore_ascii_case("true");
                continue;
            }
            _ => return Err(PaperError::UnknownField { line: line_number }),
        };
        target.push(plain_answer(value.trim()));
    }
    Ok(caption)
}

/// Undo the emphasis markup `pdf::markdown::bold_answer` wraps around a
/// substituted answer: unescaped `**` pairs vanish and a backslash before
/// one of the characters it escapes (`* _ [ ] \` and the backtick) yields
/// that character. Every other character, including a lone backslash and
/// a single `*`, is preserved.
#[must_use]
pub fn plain_answer(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek().is_some_and(|n| "*_[]`\\".contains(*n)) => {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
            }
            other => out.push(other),
        }
    }
    out
}

/// The title as the footer prints it: whitespace collapsed, and cut at a
/// word boundary with an ellipsis when longer than
/// [`FOOTER_TITLE_MAX_CHARS`], so the one-line footer never wraps into the
/// page's text column. CRC 2.110 allows "some clear and concise
/// abbreviation".
#[must_use]
pub fn footer_title(title: &str) -> String {
    let title = collapse_whitespace(title);
    if title.chars().count() <= FOOTER_TITLE_MAX_CHARS {
        return title;
    }
    let budget: String = title.chars().take(FOOTER_TITLE_MAX_CHARS - 1).collect();
    let cut = budget.rfind(' ').unwrap_or(budget.len());
    format!("{}…", budget[..cut].trim_end())
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = "```caption\ncounsel: Pat Counsel\ncounsel: Sample Firm\ncourt: SUPERIOR COURT\nparties: A, Plaintiff,\nparties: v.\ncase: Case No. 1\n```\n\n# DEMAND, SET ONE\n\n## 1. Body\n";

    #[test]
    fn the_caption_title_and_remaining_body_are_split_out() {
        let paper = parse(BODY).unwrap();
        let caption = paper.caption.unwrap();
        assert_eq!(caption.counsel, ["Pat Counsel", "Sample Firm"]);
        assert_eq!(caption.court, ["SUPERIOR COURT"]);
        assert_eq!(caption.parties, ["A, Plaintiff,", "v."]);
        assert_eq!(caption.case, ["Case No. 1"]);
        assert_eq!(paper.title.as_deref(), Some("DEMAND, SET ONE"));
        assert!(!paper.body.contains("caption"));
        assert!(paper.body.contains("# DEMAND, SET ONE"));
    }

    /// LAW-344: each signature anchor becomes a marker carrying a unique
    /// provider anchor, numbered per signer and field; data placeholders and
    /// the Firm's render bindings are left for the fill.
    #[test]
    fn signature_anchors_become_signing_line_markers() {
        let body = "{{client.signature}} {{client.date}} {{client.signature}} \
                    {{firm.legal_name}} {{person__client}} {{client.fax}}";
        let marked = mark_signing_lines(body);
        assert_eq!(
            marked,
            "<!-- signing-line: nlsig-client-signature-1 --> \
             <!-- signing-line: nlsig-client-date-1 --> \
             <!-- signing-line: nlsig-client-signature-2 --> \
             {{firm.legal_name}} {{person__client}} {{client.fax}}"
        );
        let line = signing_line("<!-- signing-line: nlsig-client_dri-date-3 -->").unwrap();
        assert_eq!(
            line,
            SigningLine {
                signer: "client_dri".into(),
                field: "date".into(),
                anchor: "nlsig-client_dri-date-3".into(),
            }
        );
        assert_eq!(line.label(), "Date signed");
        assert_eq!(
            signing_line("<!-- signing-line: nlsig-client-fax-1 -->"),
            None
        );
        assert_eq!(signing_line("<!-- signer-box -->"), None);
    }

    /// A composed caption reaches both renders through its fence, so every
    /// field — the footer office block and the page-count flag included —
    /// must survive the trip.
    #[test]
    fn a_caption_round_trips_through_its_fence() {
        let caption = Caption {
            counsel: Vec::new(),
            court: vec!["SUPERIOR COURT OF WASHINGTON, COUNTY OF SAMPLE".into()],
            parties: vec!["In re the Marriage of:".into(), "Petitioner:".into()],
            cross_parties: vec!["D CORP,".into(), "Cross-Complainant.".into()],
            case: vec!["No. __________".into()],
            footer: Some("NOTICE OF APPEARANCE".into()),
            office: vec!["SAMPLE LAW".into(), "1 Example Way".into()],
            page_count: true,
            california: true,
            court_paper_style: CourtPaperStyle::default(),
        };
        let paper = parse(&format!("{}# Notice\n", caption.to_fence())).unwrap();
        assert_eq!(paper.caption, Some(caption));
    }

    #[test]
    fn california_court_paper_keeps_consecutive_arabic_numbering() {
        let paper = parse(concat!(
            "```caption\ncalifornia: true\nroman_front_matter: true\n```\n\n",
            "# Motion\n\n<!-- table-of-contents -->\n\n## Argument\n\nExample text.\n"
        ))
        .unwrap();
        assert!(paper.roman_front_matter_end().is_none());
    }

    #[test]
    fn a_body_without_a_caption_is_returned_untouched() {
        let paper = parse("# Title\n\ntext\n").unwrap();
        assert_eq!(paper.caption, None);
        assert_eq!(paper.body, "# Title\n\ntext\n");
    }

    #[test]
    fn only_the_first_h1_is_the_title() {
        let paper = parse("# First\n\n# Second\n").unwrap();
        assert_eq!(paper.title.as_deref(), Some("First"));
    }

    #[test]
    fn malformed_unknown_and_repeated_captions_are_refused() {
        assert_eq!(
            parse("```caption\nno colon here\n```\n"),
            Err(PaperError::MalformedLine { line: 1 })
        );
        assert_eq!(
            parse("```caption\ncounsel: A\njudge: B\n```\n"),
            Err(PaperError::UnknownField { line: 2 })
        );
        assert_eq!(
            parse("```caption\ncounsel: A\n```\n\n```caption\ncounsel: B\n```\n"),
            Err(PaperError::SecondCaption)
        );
    }

    /// The CLI wraps every answer in `**…**` with Markdown escapes; a
    /// caption line must print the answer, not the wrapper.
    #[test]
    fn plain_answer_strips_exactly_the_markup_an_answer_is_given() {
        assert_eq!(plain_answer("**Pat Counsel**"), "Pat Counsel");
        assert_eq!(plain_answer("**A \\* B \\_ C \\[x\\]**"), "A * B _ C [x]");
        assert_eq!(plain_answer("Case **No.** 7, a * b"), "Case No. 7, a * b");
        assert_eq!(plain_answer("back\\\\slash and \\q"), "back\\slash and \\q");
    }

    #[test]
    fn a_substituted_answer_prints_plain_in_the_caption() {
        let paper = parse("```caption\nparties: **A \\* B**, Plaintiff,\n```\n").unwrap();
        assert_eq!(paper.caption.unwrap().parties, ["A * B, Plaintiff,"]);
    }

    #[test]
    fn a_long_title_is_cut_at_a_word_with_an_ellipsis() {
        let long = "PLAINTIFF'S RESPONSES TO DEFENDANT'S REQUESTS FOR ADMISSION AND SPECIAL INTERROGATORIES, SET ONE, WITH VERIFICATION AND EXHIBITS";
        let footer = footer_title(long);
        assert!(footer.chars().count() <= FOOTER_TITLE_MAX_CHARS);
        assert!(footer.ends_with('…'));
        assert!(long.starts_with(footer.trim_end_matches('…')));
        assert_eq!(footer_title("  Short   title "), "Short title");
    }

    #[test]
    fn keep_markers_open_and_close_in_any_case() {
        assert_eq!(keep_marker("<!-- keep -->\n"), Some(Keep::Open));
        assert_eq!(keep_marker("<!--/KEEP-->"), Some(Keep::Close));
        assert_eq!(keep_marker("<!-- pagebreak -->"), None);
        assert_eq!(keep_marker("<b>keep</b>"), None);
    }

    #[test]
    fn the_signer_box_marker_is_read_in_any_case_and_nothing_else_is() {
        assert!(is_signer_box(SIGNER_BOX));
        assert!(is_signer_box("<!--SIGNER-BOX-->\n"));
        assert!(!is_signer_box("<!-- keep -->"));
        assert!(!is_signer_box("<!-- signer box -->"));
        assert!(!is_signer_box("signer-box"));
    }

    #[test]
    fn a_counsel_signature_is_a_draft_until_a_name_signs_it() {
        assert_eq!(
            counsel_signature(COUNSEL_SIGNATURE),
            Some(CounselSignature::Draft)
        );
        assert_eq!(
            counsel_signature("<!--COUNSEL-SIGNATURE-->\n"),
            Some(CounselSignature::Draft)
        );
        let signed = signed_counsel_signature(" Pat  Sample--Jones "); // pii-scan: allow — synthetic signer name
        assert_eq!(
            counsel_signature(&signed),
            Some(CounselSignature::Signed("Pat Sample-Jones".into())) // pii-scan: allow — synthetic signer name
        );
        assert_eq!(counsel_signature("<!-- counsel-signatures -->"), None);
        assert_eq!(counsel_signature(SIGNER_BOX), None);

        let body = format!("<!-- keep -->\nSubmitted,\n\n{COUNSEL_SIGNATURE}\n\n{SIGNER_BOX}\n");
        assert!(has_draft_counsel_signature(&body));
        assert!(has_counsel_signature(&body));
        let final_body = sign_counsel_signatures(&body, "Pat Sample");
        assert!(!has_draft_counsel_signature(&final_body));
        assert!(
            has_counsel_signature(&final_body),
            "a signed block still is one"
        );
        assert!(!has_counsel_signature(&format!(
            "<!-- keep -->\nText\n\n{SIGNER_BOX}\n"
        )));
        assert_eq!(
            final_body,
            format!(
                "<!-- keep -->\nSubmitted,\n\n{}\n\n{SIGNER_BOX}\n",
                signed_counsel_signature("Pat Sample")
            )
        );
    }

    #[test]
    fn a_break_tag_is_a_line_break_in_any_spacing() {
        assert!(is_html_line_break("<br>"));
        assert!(is_html_line_break("<br/>"));
        assert!(is_html_line_break("<br />"));
        assert!(is_html_line_break("<BR>"));
        assert!(!is_html_line_break("<b>"));
        assert!(!is_html_line_break("<!-- pagebreak -->"));
    }

    #[test]
    fn court_paper_style_fields_round_trip_and_refuse_unknown_values() {
        let fence = "```caption\ncourt: DISTRICT COURT\n\npage_number_position: bottom_center\nroman_front_matter: true\nbold_exhibit_references: TRUE\n```\n";
        let caption = parse(fence).unwrap().caption.unwrap();
        assert_eq!(
            caption.court_paper_style.page_number_position,
            Some(PageNumberPosition::BottomCenter)
        );
        assert!(
            caption.court_paper_style.roman_front_matter
                && caption.court_paper_style.bold_exhibit_references
        );
        let written = caption.to_fence();
        assert!(written.contains("page_number_position: bottom_center\nroman_front_matter: true\nbold_exhibit_references: true\n"), "{written}");
        assert_eq!(parse(&written).unwrap().caption.unwrap(), caption);
        let left = parse(&fence.replace("bottom_center", "left"))
            .unwrap()
            .caption
            .unwrap();
        assert!(left.to_fence().contains("page_number_position: left\n"));
        for (bad, error) in [
            (
                fence.replace("bottom_center", "top"),
                "caption line 3 is not `field: value`",
            ),
            (
                fence.replace("court: DISTRICT COURT", "no separator"),
                "caption line 1 is not `field: value`",
            ),
            (
                format!("{fence}\n{fence}"),
                "a pleading carries one caption block",
            ),
        ] {
            assert_eq!(parse(&bad).unwrap_err().to_string(), error);
        }
        assert!(parse(&fence.replace("court:", "judge:"))
            .unwrap_err()
            .to_string()
            .starts_with("caption line 1 names no caption field"));
    }

    #[test]
    fn roman_front_matter_ends_after_the_last_top_level_generated_table() {
        let fence = "```caption\ncourt: DISTRICT COURT\nroman_front_matter: true\n```\n\n";
        let body = "<!-- table-of-contents -->\n\n> quoted\n\n- item\n\n<!-- table-of-authorities -->\n\n# ARGUMENT\n";
        let paper = parse(&format!("{fence}{body}")).unwrap();
        let marker = "<!-- table-of-authorities -->\n";
        let end = paper.body.find(marker).unwrap() + marker.len();
        assert_eq!(paper.roman_front_matter_end(), Some(end));
        let california = parse(&format!(
            "{}{body}",
            fence.replace("```\n\n", "california: true\n```\n\n")
        ))
        .unwrap();
        assert_eq!(california.roman_front_matter_end(), None);
        assert_eq!(parse(body).unwrap().roman_front_matter_end(), None);
        assert_eq!(
            parse(&format!("{fence}# ARGUMENT\n"))
                .unwrap()
                .roman_front_matter_end(),
            None
        );
    }

    #[test]
    fn a_date_line_goes_above_each_counsel_signature_and_unterminated_markers_are_left() {
        let body = "Respectfully submitted.\n\n<!-- counsel-signature -->\n\n<!-- pagebreak -->\n\n<!-- counsel-signature: Pat Counsel -->\n\nEnd <!-- open";
        let dated = insert_before_counsel_signatures(body, "Dated: June 1, 2026");
        assert_eq!(
            dated,
            "Respectfully submitted.\n\nDated: June 1, 2026\n\n<!-- counsel-signature -->\n\n<!-- pagebreak -->\n\nDated: June 1, 2026\n\n<!-- counsel-signature: Pat Counsel -->\n\nEnd <!-- open"
        );
        let signed = sign_counsel_signatures(body, "Sam  Example--Jr");
        assert!(
            signed.contains("<!-- counsel-signature: Sam Example-Jr -->\n\n<!-- pagebreak -->"),
        );
        assert!(signed.ends_with("<!-- counsel-signature: Pat Counsel -->\n\nEnd <!-- open"));
        assert_eq!(
            counsel_signature("<!-- counsel-signature: Pat Counsel -->"),
            Some(CounselSignature::Signed("Pat Counsel".into()))
        );
        assert_eq!(
            counsel_signature("<!-- counsel-signature : -->"),
            Some(CounselSignature::Draft)
        );
        assert_eq!(counsel_signature("<!-- counsel-signatures -->"), None);
        assert_eq!(
            mark_signing_lines("{{client.signature}} and {{client.date"),
            "<!-- signing-line: nlsig-client-signature-1 --> and {{client.date"
        );
        assert!(!is_html_line_break("br") && is_html_line_break("<BR />"));
    }
}
