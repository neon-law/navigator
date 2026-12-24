// PDF's own vocabulary for a transform is `[a b c d e f]` and for a
// glyph's advance is `w0`; renaming those to satisfy the naming lints
// would make this module harder to check against the specification, not
// easier.
#![allow(clippy::many_single_char_names, clippy::similar_names)]
//! Locating a quoted passage inside a stored PDF and pinning it to a
//! **normalised rectangle** — the evidence half of the citation
//! apparatus (#893).
//!
//! A citation is checkable when the reviewer can see the source page
//! with the relied-on passage marked. That takes two artifacts, and this
//! module produces both:
//!
//! 1. [`page_render`] — one page of a stored PDF lifted out as a
//!    self-contained single-page PDF, the cacheable thing a viewer
//!    displays.
//! 2. [`locate`] — the quote's position on that page as a
//!    [`NormalisedRect`]: fractions of the page box, never pixels, so
//!    one rendering serves every viewport and every zoom level.
//!
//! Splitting them is deliberate. The rendering is per page and
//! cacheable; the rect is per passage. Several passages of the same page
//! share one rendering, and the mark is composed by whatever displays it
//! rather than baked into the bytes.
//!
//! # Any stored PDF, including our own drafts
//!
//! The input is any PDF with a text layer — a vendored court filing, an
//! exhibit, or a draft this workspace rendered through
//! [`crate::render`] / [`crate::pleading`]. That both ends can be
//! located by the same pipeline is what lets a verification pin the
//! *draft passage* and the *source region* it rests on.
//!
//! Typst's PDFs are Type0/`Identity-H` with subset fonts, so their
//! text-showing operators carry glyph ids rather than Unicode — which is
//! why [`crate::page_text`] returns mojibake for them. This module reads
//! the font's `/ToUnicode` `CMap` instead, which Typst does emit, and
//! so sees real text where the naive extractor cannot.
//!
//! # Fail closed
//!
//! A highlight at the wrong coordinates asserts that someone checked
//! something they did not, so every uncertainty is an error rather than
//! a guess:
//!
//! - **Quote not found** — [`PassageError::QuoteNotFound`]. A scanned,
//!   image-only PDF has no text layer and a transcribed quote drifts
//!   from its source; both land here rather than at `0,0`.
//! - **Quote spans a page break** — the returned [`PassageLocation`]
//!   carries one rect per line per page, so a passage broken across two
//!   pages comes back as two rects with different
//!   [`PassageRect::page_index`], never one rect spanning nothing.
//! - **Quote appears more than once** — [`locate`] takes a 1-based
//!   `ordinal` and reports [`PassageLocation::occurrences`], so which
//!   occurrence was pinned is recorded rather than assumed. An ordinal
//!   past the end is [`PassageError::OrdinalOutOfRange`], not a silent
//!   clamp to the first.
//! - **Unmeasurable font** — a font declaring no glyph widths cannot
//!   yield a horizontal extent, so it is
//!   [`PassageError::UnmeasurableFont`] rather than an approximate box.
//!
//! # What it does not model
//!
//! Vertical writing mode and multi-column reading order. Runs are ordered top-to-bottom then
//! left-to-right within a line, which is right for single-column court
//! paper and wrong for a two-column brief. Only whitespace is
//! normalised when matching — a quote whose words drift from the source
//! fails loudly, which is the point.

use std::collections::BTreeMap;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

/// Everything [`locate`] and [`page_render`] refuse to guess at.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PassageError {
    /// The bytes are not a parseable PDF, or a page is malformed.
    #[error("pdf parse: {0}")]
    Pdf(String),
    /// The quote normalised to nothing — there is no passage to locate.
    #[error("the quote is empty")]
    EmptyQuote,
    /// The quote does not appear in the document's text layer. Either
    /// the PDF is image-only, or the quote has drifted from its source.
    #[error("quote not found in the document's text layer: `{quote}`")]
    QuoteNotFound { quote: String },
    /// The quote appears, but fewer times than the requested occurrence.
    #[error("quote `{quote}`: asked for occurrence {ordinal} of {occurrences}")]
    OrdinalOutOfRange {
        quote: String,
        ordinal: usize,
        occurrences: usize,
    },
    /// A page index past the end of the document.
    #[error("page {page_index} requested, document has {pages}")]
    PageOutOfRange { page_index: usize, pages: usize },
    /// A font on the page declares no glyph widths, so no horizontal
    /// extent can be measured for text set in it.
    #[error("font `{font}` declares no glyph widths, so no rect can be measured")]
    UnmeasurableFont { font: String },
}

impl From<lopdf::Error> for PassageError {
    fn from(error: lopdf::Error) -> Self {
        Self::Pdf(error.to_string())
    }
}

/// A rectangle as **fractions of the page box**, origin at the page's
/// top-left and `y` growing downward — the browser's convention, not
/// PDF user space's. Every component is in `0.0..=1.0`, so the rect
/// survives any rendering resolution.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormalisedRect {
    /// Distance from the page's left edge, as a fraction of page width.
    pub x: f64,
    /// Distance from the page's top edge, as a fraction of page height.
    pub y: f64,
    /// Width as a fraction of page width.
    pub width: f64,
    /// Height as a fraction of page height.
    pub height: f64,
}

/// One marked region: which page, and where on it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PassageRect {
    /// Zero-based page index, matching [`page_render`]'s argument.
    pub page_index: usize,
    /// The region, normalised against that page's box.
    pub rect: NormalisedRect,
}

/// Where a quote sits, and which occurrence of it was pinned.
#[derive(Debug, Clone, PartialEq)]
pub struct PassageLocation {
    /// The 1-based occurrence this location describes.
    pub ordinal: usize,
    /// How many times the quote appears in the whole document. Recorded
    /// so a citation to a repeated passage says which one it means.
    pub occurrences: usize,
    /// One rect per line the passage covers. A passage broken across a
    /// page break yields rects with differing
    /// [`PassageRect::page_index`].
    pub rects: Vec<PassageRect>,
}

impl PassageLocation {
    /// The pages this passage touches, in order, without repeats.
    #[must_use]
    pub fn pages(&self) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::new();
        for r in &self.rects {
            if out.last() != Some(&r.page_index) {
                out.push(r.page_index);
            }
        }
        out
    }

    /// Whether the passage is broken across a page break.
    #[must_use]
    pub fn spans_page_break(&self) -> bool {
        self.pages().len() > 1
    }
}

/// How many pages `pdf` has.
///
/// # Errors
/// [`PassageError::Pdf`] if the bytes are not a parseable PDF.
pub fn page_count(pdf: &[u8]) -> Result<usize, PassageError> {
    Ok(load(pdf)?.get_pages().len())
}

/// Read the decoded text layer in reading order, with normalized whitespace.
///
/// # Errors
/// Returns a PDF parse failure.
pub fn read_text(pdf: &[u8]) -> Result<String, PassageError> {
    Ok(extract(&load(pdf)?).chars.into_iter().collect())
}

/// Read the decoded text layer in the order the pages draw it, with
/// normalized whitespace.
///
/// A header stamped on a rotated page, or level with a line of body text, is
/// scattered by [`read_text`], which orders text by position. A stamp is drawn
/// in one go, so this order keeps it together.
///
/// # Errors
/// Returns a PDF parse failure.
pub fn drawn_text(pdf: &[u8]) -> Result<String, PassageError> {
    let drawn = |runs: Vec<Run>| runs.into_iter().map(|run| run.glyphs).collect();
    Ok(extract_ordered(&load(pdf)?, drawn)
        .chars
        .into_iter()
        .collect())
}

/// How many times `quote` appears in the document's text layer.
/// Whitespace is normalised on both sides; nothing else is.
///
/// This is a text-only search: a font declaring no glyph widths cannot
/// yield a horizontal extent, but it still yields text, so an
/// unmeasurable font does not refuse the count the way it refuses
/// [`locate`].
///
/// # Errors
/// [`PassageError::Pdf`] or [`PassageError::EmptyQuote`].
pub fn occurrence_count(pdf: &[u8], quote: &str) -> Result<usize, PassageError> {
    let needle = normalise(quote);
    if needle.is_empty() {
        return Err(PassageError::EmptyQuote);
    }
    let doc = extract(&load(pdf)?);
    Ok(doc.matches(&needle).len())
}

/// A rectangle in PDF points, measured from the page box's top-left
/// corner with `y` growing downward — the frame an e-signature provider
/// places an absolute tab in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// One whitespace-delimited word of the text layer that starts with a
/// searched prefix, read whole.
#[derive(Debug, Clone, PartialEq)]
pub struct TextToken {
    pub text: String,
    /// Zero-based page index of the token's first glyph.
    pub page_index: usize,
    /// The page box dimensions in points.
    pub page_width: f64,
    pub page_height: f64,
    /// Its extent in points, or `None` when a font in the document
    /// declares no glyph widths, so no extent can be honest.
    pub rect: Option<PointRect>,
}

/// Every word in the text layer that starts with `prefix`, in reading
/// order, each read to the end of its word. Reading whole words keeps a
/// token from also matching inside a longer one (`…-1` inside `…-10`),
/// which a substring count cannot tell apart.
///
/// # Errors
/// [`PassageError::Pdf`] or [`PassageError::EmptyQuote`].
pub fn tokens(pdf: &[u8], prefix: &str) -> Result<Vec<TextToken>, PassageError> {
    let needle = normalise(prefix);
    if needle.is_empty() {
        return Err(PassageError::EmptyQuote);
    }
    let doc = extract(&load(pdf)?);
    Ok(doc
        .matches(&needle)
        .into_iter()
        .filter_map(|start| {
            let end = (start..doc.chars.len())
                .find(|&i| doc.chars[i] == ' ')
                .unwrap_or(doc.chars.len());
            let glyphs: Vec<&Glyph> = doc.origin[start..end]
                .iter()
                .flatten()
                .map(|&idx| &doc.glyphs[idx])
                .collect();
            let first = glyphs.first()?;
            let b = doc.boxes[first.page];
            let rect = glyphs.iter().all(|glyph| glyph.measurable).then(|| {
                let fold = |init: f64, pick: fn(&Glyph) -> f64, f: fn(f64, f64) -> f64| {
                    glyphs.iter().map(|g| pick(g)).fold(init, f)
                };
                let x0 = fold(f64::INFINITY, |g| g.x0, f64::min);
                let x1 = fold(f64::NEG_INFINITY, |g| g.x1, f64::max);
                let top = fold(f64::NEG_INFINITY, |g| g.top, f64::max);
                let bottom = fold(f64::INFINITY, |g| g.bottom, f64::min);
                PointRect {
                    x: x0 - b.x0.min(b.x1),
                    y: b.y0.max(b.y1) - top,
                    width: x1 - x0,
                    height: top - bottom,
                }
            });
            Some(TextToken {
                text: doc.chars[start..end].iter().collect(),
                page_index: first.page,
                page_width: (b.x1 - b.x0).abs(),
                page_height: (b.y1 - b.y0).abs(),
                rect,
            })
        })
        .collect())
}

/// Locate the `ordinal`-th (1-based) occurrence of `quote` and return
/// its normalised rects.
///
/// # Errors
/// [`PassageError::EmptyQuote`] for a blank quote,
/// [`PassageError::QuoteNotFound`] when the text layer does not carry
/// it, [`PassageError::OrdinalOutOfRange`] when it carries fewer
/// occurrences than asked for, and [`PassageError::UnmeasurableFont`]
/// when a font on the page has no widths to measure with.
pub fn locate(pdf: &[u8], quote: &str, ordinal: usize) -> Result<PassageLocation, PassageError> {
    let needle = normalise(quote);
    if needle.is_empty() {
        return Err(PassageError::EmptyQuote);
    }
    let doc = extract_measurable(&load(pdf)?)?;
    let hits = doc.matches(&needle);
    let occurrences = hits.len();
    if occurrences == 0 {
        return Err(PassageError::QuoteNotFound {
            quote: needle.clone(),
        });
    }
    if ordinal == 0 || ordinal > occurrences {
        return Err(PassageError::OrdinalOutOfRange {
            quote: needle,
            ordinal,
            occurrences,
        });
    }
    let start = hits[ordinal - 1];
    Ok(PassageLocation {
        ordinal,
        occurrences,
        rects: doc.rects(start, needle.chars().count()),
    })
}

/// A position that a citation to the record names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordPosition {
    /// A whole source page, one based.
    Page(u32),
    /// A range of printed pleading-paper line numbers on a source page.
    Lines { page: u32, first: u32, last: u32 },
    /// A range of numbered paragraphs in a declaration or pleading.
    Paragraphs { first: u32, last: u32 },
}

/// A page of the source PDF and the exact regions supported by its text layer.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordPassage {
    pub page: u32,
    pub rectangles: Vec<NormalisedRect>,
    pub excerpt: String,
}

/// Resolve page, line or paragraph coordinates against the cited PDF revision.
/// An absent number, ambiguous marker or unsupported page geometry is unresolved.
pub fn record_passage(
    pdf: &[u8],
    position: RecordPosition,
) -> Result<Option<RecordPassage>, PassageError> {
    let document = load(pdf)?;
    let pages = document.get_pages();
    let located = match position {
        RecordPosition::Page(page) => {
            return Ok(pages.contains_key(&page).then(|| RecordPassage {
                page,
                rectangles: vec![NormalisedRect {
                    x: 0.0,
                    y: 0.0,
                    width: 1.0,
                    height: 1.0,
                }],
                excerpt: String::new(),
            }))
        }
        RecordPosition::Lines { page, first, last } => {
            let extracted = extract_measurable(&document)?;
            let Some(index) = page
                .checked_sub(1)
                .and_then(|index| usize::try_from(index).ok())
            else {
                return Ok(None);
            };
            rail_passage(&extracted, index, first, last)
        }
        RecordPosition::Paragraphs { first, last } => {
            paragraphs(&extract_measurable(&document)?, first, last)
        }
    };
    Ok(located.filter(|passage| {
        pages
            .get(&passage.page)
            .is_some_and(|id| standard_overlay_box(&document, *id))
    }))
}

/// Rectangles use the unrotated `MediaBox`. Decline geometry PDF.js could display in a different frame.
fn standard_overlay_box(document: &Document, id: ObjectId) -> bool {
    let media = media_box(document, id);
    let mut crop = None;
    let mut rotate = None;
    let page = document.get_dictionary(id).ok();
    for dictionary in page.into_iter().flat_map(|page| lineage(document, page)) {
        crop = crop.or_else(|| {
            dictionary
                .get(b"CropBox")
                .ok()
                .and_then(|value| numbers(document, value))
        });
        rotate = rotate.or_else(|| dictionary.get(b"Rotate").ok().and_then(integer));
    }
    crop.is_none_or(|array| array == [media.x0, media.y0, media.x1, media.y1])
        && rotate.is_none_or(|rotation| rotation % 360 == 0)
}

fn visual_lines(text: &ExtractedText) -> Vec<&[Glyph]> {
    text.glyphs
        .chunk_by(|left, right| left.page == right.page && left.line == right.line)
        .collect()
}

fn positioned_text(glyphs: &[Glyph]) -> String {
    let mut text = String::new();
    for (index, glyph) in glyphs.iter().enumerate() {
        if index > 0 && glyph.x0 - glyphs[index - 1].x1 > (glyph.top - glyph.bottom) * 0.2 {
            text.push(' ');
        }
        text.push_str(&glyph.text);
    }
    text
}

fn rail_passage(text: &ExtractedText, page: usize, first: u32, last: u32) -> Option<RecordPassage> {
    if first == 0 || first > last || last > 32 {
        return None;
    }
    let page_box = text.boxes.get(page)?;
    let lines: Vec<_> = visual_lines(text)
        .into_iter()
        .filter(|glyphs| glyphs[0].page == page)
        .filter_map(|glyphs| rail_marker(glyphs, *page_box))
        .collect();
    // A rail needs several consistent labels. One leftmost number in prose is not a rail.
    let (first_marker, second_marker) = (
        lines.iter().find(|(n, _, _)| *n == 1)?,
        lines.iter().find(|(n, _, _)| *n == 2)?,
    );
    if (first_marker.1 - second_marker.1).abs() > page_box.width() * 0.04 {
        return None;
    }
    let mut picked = Vec::new();
    for target in first..=last {
        let mut hits = lines.iter().filter(|(number, offset, _)| {
            *number == target && (*offset - first_marker.1).abs() <= page_box.width() * 0.04
        });
        let (_, _, glyphs) = hits.next()?;
        if hits.next().is_some() {
            return None;
        }
        picked.push(*glyphs);
    }
    passage_from_lines(text, &picked)
}

fn rail_marker(glyphs: &[Glyph], frame: PageBox) -> Option<(u32, f64, &[Glyph])> {
    let first = glyphs.first()?;
    if first.x0 - frame.x0 > frame.width() * 0.19 {
        return None;
    }
    let prefix_end = glyphs.iter().enumerate().position(|(index, glyph)| {
        !glyph.text.chars().all(|c| c.is_ascii_digit())
            || (index > 0 && glyph.x0 - glyphs[index - 1].x1 > frame.width() * 0.035)
    })?;
    let prefix = &glyphs[..prefix_end];
    let last_digit = prefix.last()?;
    let first_word = glyphs[prefix_end..]
        .iter()
        .position(|glyph| !glyph.text.trim().is_empty())?
        + prefix_end;
    if glyphs[first_word].x0 - last_digit.x1 <= frame.width() * 0.035 {
        return None;
    }
    let number = positioned_text(prefix).parse().ok()?;
    Some((number, first.x0, &glyphs[first_word..]))
}

fn paragraph_marker(line: &str) -> Option<u32> {
    let line = line.trim_start();
    if let Some(number) = line.strip_prefix('¶') {
        return number
            .trim_start()
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .ok();
    }
    let index = line.find(|character: char| !character.is_ascii_digit())?;
    let (number, suffix) = line.split_at(index);
    let punctuation = suffix.strip_prefix(['.', ')'])?;
    if punctuation.starts_with(char::is_whitespace) {
        number.parse().ok()
    } else {
        None
    }
}

fn paragraphs(text: &ExtractedText, first: u32, last: u32) -> Option<RecordPassage> {
    if first == 0 || first > last || last - first > 30 {
        return None;
    }
    let lines = visual_lines(text);
    let markers = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            paragraph_marker(&positioned_text(line)).map(|number| (index, number))
        })
        .collect::<Vec<_>>();
    let mut picked = Vec::new();
    for target in first..=last {
        let mut hits = markers
            .iter()
            .enumerate()
            .filter(|(_, (_, number))| *number == target);
        let (marker_index, (start, _)) = hits.next()?;
        if hits.next().is_some() {
            return None;
        }
        let page = lines[*start][0].page;
        let end = markers
            .get(marker_index + 1)
            .map_or(lines.len(), |(next, _)| *next);
        picked.extend(
            lines[*start..end]
                .iter()
                .copied()
                .take_while(|line| line[0].page == page)
                .filter(|line| {
                    line[0].bottom >= text.boxes[page].y0 + text.boxes[page].height() * 0.05
                }),
        );
    }
    passage_from_lines(text, &picked)
}

fn passage_from_lines(text: &ExtractedText, lines: &[&[Glyph]]) -> Option<RecordPassage> {
    let page = lines.first()?.first()?.page;
    let mut excerpt = Vec::new();
    let mut rectangles = Vec::new();
    for line in lines {
        let first = line.first()?;
        if first.page != page {
            return None;
        }
        let last = line.last()?;
        let bottom = line
            .iter()
            .map(|glyph| glyph.bottom)
            .fold(f64::INFINITY, f64::min);
        let top = line
            .iter()
            .map(|glyph| glyph.top)
            .fold(f64::NEG_INFINITY, f64::max);
        let rect = text
            .normalise_rect(page, first.x0, bottom, last.x1, top)
            .rect;
        if rect.width <= 0.0 || rect.height <= 0.0 {
            return None;
        }
        rectangles.push(rect);
        excerpt.push(positioned_text(line));
    }
    Some(RecordPassage {
        page: u32::try_from(page + 1).ok()?,
        rectangles,
        excerpt: excerpt.join("\n"),
    })
}

/// Lift page `page_index` (zero-based) out of `pdf` as a self-contained
/// single-page PDF, carrying only the objects that page reaches.
///
/// This is the "page render" the reviewer looks at. It stays a PDF
/// rather than a raster: the page keeps its text layer, prints at any
/// resolution, and the [`NormalisedRect`] overlays it exactly, with no
/// native rasteriser in the dependency tree.
///
/// # Errors
/// [`PassageError::PageOutOfRange`] past the end, [`PassageError::Pdf`]
/// on a malformed document.
pub fn page_render(pdf: &[u8], page_index: usize) -> Result<Vec<u8>, PassageError> {
    let doc = load(pdf)?;
    let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
    let page_id = *pages.get(page_index).ok_or(PassageError::PageOutOfRange {
        page_index,
        pages: pages.len(),
    })?;
    extract_single_page(&doc, page_id)
}

/// The text layer, when every font in it declares its widths.
///
/// Positions downstream of an unmeasurable font are approximations, and a
/// highlight asserting one is a lie. Text-only search ([`occurrence_count`])
/// can still count matches; a located passage cannot.
fn extract_measurable(document: &Document) -> Result<ExtractedText, PassageError> {
    let extracted = extract(document);
    match extracted.unmeasurable_fonts.first() {
        Some(font) => Err(PassageError::UnmeasurableFont { font: font.clone() }),
        None => Ok(extracted),
    }
}

fn load(pdf: &[u8]) -> Result<Document, PassageError> {
    Ok(Document::load_mem(pdf)?)
}

// ---------------------------------------------------------------------
// Extracted text
// ---------------------------------------------------------------------

/// One glyph's box in PDF user space (y grows upward), tagged with the
/// page and visual line it belongs to.
#[derive(Debug, Clone)]
struct Glyph {
    text: String,
    page: usize,
    line: usize,
    x0: f64,
    x1: f64,
    top: f64,
    bottom: f64,
    measurable: bool,
}

/// A page's box, for normalising against.
#[derive(Debug, Clone, Copy)]
struct PageBox {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

impl PageBox {
    fn width(self) -> f64 {
        (self.x1 - self.x0).abs().max(f64::EPSILON)
    }
    fn height(self) -> f64 {
        (self.y1 - self.y0).abs().max(f64::EPSILON)
    }
}

/// The whole document's text layer: the whitespace-normalised string,
/// and for each of its chars the glyph it came from (`None` for a
/// separator this module inserted).
struct ExtractedText {
    chars: Vec<char>,
    origin: Vec<Option<usize>>,
    glyphs: Vec<Glyph>,
    boxes: Vec<PageBox>,
    /// Fonts the document shows text with but declares no widths for,
    /// in first-appearance order. Their glyphs' extents — and every
    /// extent after them on the line — are unmeasurable, so only
    /// text-only searches may read this document; [`locate`] refuses
    /// it before any approximate box can escape.
    unmeasurable_fonts: Vec<String>,
}

impl ExtractedText {
    /// Every start index at which `needle` occurs.
    fn matches(&self, needle: &str) -> Vec<usize> {
        let needle: Vec<char> = needle.chars().collect();
        if needle.is_empty() || needle.len() > self.chars.len() {
            return Vec::new();
        }
        (0..=self.chars.len() - needle.len())
            .filter(|&i| self.chars[i..i + needle.len()] == needle[..])
            .collect()
    }

    /// The rects covering `len` chars from `start`: one per (page, line)
    /// the matched glyphs fall on, in reading order.
    fn rects(&self, start: usize, len: usize) -> Vec<PassageRect> {
        let mut out: Vec<PassageRect> = Vec::new();
        let mut current: Option<(usize, usize, f64, f64, f64, f64)> = None;
        for idx in self.origin[start..(start + len).min(self.origin.len())]
            .iter()
            .flatten()
        {
            let g = &self.glyphs[*idx];
            match &mut current {
                Some((page, line, x0, y0, x1, y1)) if *page == g.page && *line == g.line => {
                    *x0 = x0.min(g.x0);
                    *x1 = x1.max(g.x1);
                    *y0 = y0.min(g.bottom);
                    *y1 = y1.max(g.top);
                }
                slot => {
                    if let Some((page, _, x0, y0, x1, y1)) = *slot {
                        out.push(self.normalise_rect(page, x0, y0, x1, y1));
                    }
                    *slot = Some((g.page, g.line, g.x0, g.bottom, g.x1, g.top));
                }
            }
        }
        if let Some((page, _, x0, y0, x1, y1)) = current {
            out.push(self.normalise_rect(page, x0, y0, x1, y1));
        }
        out
    }

    fn normalise_rect(&self, page: usize, x0: f64, y0: f64, x1: f64, y1: f64) -> PassageRect {
        let b = self.boxes[page];
        let clamp = |v: f64| v.clamp(0.0, 1.0);
        let nx = clamp((x0 - b.x0.min(b.x1)) / b.width());
        let ny = clamp((b.y0.max(b.y1) - y1) / b.height());
        PassageRect {
            page_index: page,
            rect: NormalisedRect {
                x: nx,
                y: ny,
                width: clamp((x1 - x0) / b.width()).min(1.0 - nx),
                height: clamp((y1 - y0) / b.height()).min(1.0 - ny),
            },
        }
    }
}

/// Collapse every whitespace run to a single space and trim. The only
/// normalisation applied to either side of a match: a quote whose
/// *words* drift from the source must fail, not be fuzzily matched.
fn normalise(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract(doc: &Document) -> ExtractedText {
    extract_ordered(doc, into_lines)
}

/// Extract the text layer with each page's runs arranged by `order`.
fn extract_ordered(doc: &Document, order: impl Fn(Vec<Run>) -> Vec<Vec<Glyph>>) -> ExtractedText {
    let mut glyphs: Vec<Glyph> = Vec::new();
    let mut boxes: Vec<PageBox> = Vec::new();
    let mut unmeasurable_fonts: Vec<String> = Vec::new();
    let mut line_counter = 0usize;

    for (page_index, page_id) in doc.get_pages().into_values().enumerate() {
        boxes.push(media_box(doc, page_id));
        let runs = walk_page(doc, page_id);
        for run in &runs {
            if let Some(font) = &run.unmeasurable_font {
                if !unmeasurable_fonts.contains(font) {
                    unmeasurable_fonts.push(font.clone());
                }
            }
        }
        for line in order(runs) {
            line_counter += 1;
            for mut g in line {
                g.page = page_index;
                g.line = line_counter;
                glyphs.push(g);
            }
        }
    }

    // Build the flat string, inserting a separator where the geometry
    // says one belongs: always between lines, and inside a line wherever
    // the horizontal gap is wide enough to read as a space.
    let mut chars: Vec<char> = Vec::new();
    let mut origin: Vec<Option<usize>> = Vec::new();
    let mut prev: Option<&Glyph> = None;
    for (idx, g) in glyphs.iter().enumerate() {
        let separate = match prev {
            None => false,
            Some(p) => {
                p.line != g.line || g.x0 - p.x1 > 0.2 * (p.top - p.bottom).max(g.top - g.bottom)
            }
        };
        if separate {
            chars.push(' ');
            origin.push(None);
        }
        for c in g.text.chars() {
            chars.push(c);
            origin.push(Some(idx));
        }
        prev = Some(g);
    }

    // Normalise the assembled string the same way the quote is, keeping
    // the origin map aligned char for char.
    let mut norm_chars: Vec<char> = Vec::new();
    let mut norm_origin: Vec<Option<usize>> = Vec::new();
    let mut pending_space = false;
    for (c, o) in chars.into_iter().zip(origin) {
        if c.is_whitespace() {
            pending_space = !norm_chars.is_empty();
            continue;
        }
        if pending_space {
            norm_chars.push(' ');
            norm_origin.push(None);
            pending_space = false;
        }
        norm_chars.push(c);
        norm_origin.push(o);
    }

    ExtractedText {
        chars: norm_chars,
        origin: norm_origin,
        glyphs,
        boxes,
        unmeasurable_fonts,
    }
}

/// Group a page's runs into visual lines: top to bottom by baseline,
/// left to right within a line.
fn into_lines(mut runs: Vec<Run>) -> Vec<Vec<Glyph>> {
    runs.sort_by(|a, b| {
        b.baseline
            .partial_cmp(&a.baseline)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut lines: Vec<Vec<Run>> = Vec::new();
    for run in runs {
        match lines.last_mut() {
            Some(line) if (line[0].baseline - run.baseline).abs() <= run.tolerance => {
                line.push(run);
            }
            _ => lines.push(vec![run]),
        }
    }
    lines
        .into_iter()
        .map(|mut line| {
            line.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));
            line.into_iter().flat_map(|r| r.glyphs).collect()
        })
        .collect()
}

/// A page and its ancestors, nearest first. A malformed tree can name a
/// node as its own ancestor, so the walk visits each parent once.
fn lineage<'a>(
    doc: &'a Document,
    page: &'a Dictionary,
) -> impl Iterator<Item = &'a Dictionary> + 'a {
    let mut visited = std::collections::HashSet::new();
    std::iter::successors(Some(page), move |node| {
        node.get(b"Parent")
            .and_then(Object::as_reference)
            .ok()
            .filter(|parent| visited.insert(*parent))
            .and_then(|parent| doc.get_dictionary(parent).ok())
    })
}

fn media_box(doc: &Document, page_id: ObjectId) -> PageBox {
    let page = doc.get_dictionary(page_id).ok();
    for dict in page.into_iter().flat_map(|page| lineage(doc, page)) {
        if let Some(vals) = dict.get(b"MediaBox").ok().and_then(|o| numbers(doc, o)) {
            if vals.len() >= 4 {
                return PageBox {
                    x0: vals[0],
                    y0: vals[1],
                    x1: vals[2],
                    y1: vals[3],
                };
            }
        }
    }
    // US Letter, the paper this workspace's own renderer cuts to.
    PageBox {
        x0: 0.0,
        y0: 0.0,
        x1: 612.0,
        y1: 792.0,
    }
}

fn numbers(doc: &Document, obj: &Object) -> Option<Vec<f64>> {
    let obj = match obj {
        Object::Reference(id) => doc.get_object(*id).ok()?,
        other => other,
    };
    Some(obj.as_array().ok()?.iter().filter_map(number).collect())
}

fn number(obj: &Object) -> Option<f64> {
    match obj {
        // Page coordinates and glyph widths sit far inside the range an
        // `i32` holds exactly, so the narrowing conversion is lossless
        // for every value a real PDF carries here.
        Object::Integer(i) => i32::try_from(*i).ok().map(f64::from),
        Object::Real(r) => Some(*r),
        _ => None,
    }
}

/// A PDF integer — character codes, `/FirstChar`, CID range bounds. The
/// specification makes each of these an integer, so a real operand is
/// never read through a float here.
fn integer(obj: &Object) -> Option<i64> {
    match obj {
        Object::Integer(i) => Some(*i),
        _ => None,
    }
}

// ---------------------------------------------------------------------
// Content-stream walk
// ---------------------------------------------------------------------

/// A 2-D affine transform, PDF's `[a b c d e f]` row order.
#[derive(Debug, Clone, Copy)]
struct Matrix([f64; 6]);

impl Matrix {
    const IDENTITY: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    /// `self` applied first, then `other`.
    fn then(self, other: Self) -> Self {
        let [a1, b1, c1, d1, e1, f1] = self.0;
        let [a2, b2, c2, d2, e2, f2] = other.0;
        Self([
            a1 * a2 + b1 * c2,
            a1 * b2 + b1 * d2,
            c1 * a2 + d1 * c2,
            c1 * b2 + d1 * d2,
            e1 * a2 + f1 * c2 + e2,
            e1 * b2 + f1 * d2 + f2,
        ])
    }

    fn apply(self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    fn translate(tx: f64, ty: f64) -> Self {
        Self([1.0, 0.0, 0.0, 1.0, tx, ty])
    }
}

/// One text-showing operation's glyphs, kept together so lines can be
/// assembled from whole runs rather than loose glyphs.
struct Run {
    baseline: f64,
    x0: f64,
    tolerance: f64,
    glyphs: Vec<Glyph>,
    /// The first font in this run that declared no glyph widths, if
    /// any. That text matrix cannot locate later glyphs until it is reset.
    /// Ordinary passage location still refuses the entire document.
    unmeasurable_font: Option<String>,
}

#[derive(Clone)]
struct TextState {
    font: Option<String>,
    size: f64,
    char_spacing: f64,
    word_spacing: f64,
    h_scale: f64,
    leading: f64,
    rise: f64,
}

impl Default for TextState {
    fn default() -> Self {
        Self {
            font: None,
            size: 0.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            h_scale: 1.0,
            leading: 0.0,
            rise: 0.0,
        }
    }
}

/// How deep one form `XObject` may draw another, and how many a page may draw
/// in all. A court's stamp is one form; a file past either bound is hostile.
const MAX_FORM_DEPTH: usize = 8;
const MAX_FORMS_PER_PAGE: usize = 1_000;

/// What the names in a content stream refer to.
struct Resources<'a> {
    fonts: BTreeMap<String, Font>,
    forms: BTreeMap<Vec<u8>, &'a Stream>,
}

impl<'a> Resources<'a> {
    fn of_page(doc: &'a Document, page_id: ObjectId) -> Self {
        let mut forms = BTreeMap::new();
        if let Ok((direct, inherited)) = doc.get_page_resources(page_id) {
            let inherited = inherited
                .into_iter()
                .filter_map(|id| doc.get_dictionary(id).ok());
            for dict in direct.into_iter().chain(inherited) {
                for (name, form) in forms_in(doc, dict) {
                    forms.entry(name).or_insert(form);
                }
            }
        }
        Self {
            fonts: page_fonts(doc, page_id),
            forms,
        }
    }

    /// A form's own resources, or `None` when it borrows its caller's.
    fn of_form(doc: &'a Document, form: &'a Stream) -> Option<Self> {
        let dict = dictionary(doc, form.dict.get(b"Resources").ok()?)?;
        let fonts = dict
            .get(b"Font")
            .ok()
            .and_then(|fonts| dictionary(doc, fonts))
            .into_iter()
            .flat_map(Dictionary::iter)
            .filter_map(|(name, font)| {
                let key = String::from_utf8_lossy(name).into_owned();
                let font = read_font(doc, &key, dictionary(doc, font)?);
                Some((key, font))
            })
            .collect();
        Some(Self {
            fonts,
            forms: forms_in(doc, dict),
        })
    }
}

fn dictionary<'a>(doc: &'a Document, object: &'a Object) -> Option<&'a Dictionary> {
    resolve(doc, object)?.as_dict().ok()
}

fn forms_in<'a>(doc: &'a Document, resources: &'a Dictionary) -> BTreeMap<Vec<u8>, &'a Stream> {
    resources
        .get(b"XObject")
        .ok()
        .and_then(|objects| dictionary(doc, objects))
        .into_iter()
        .flat_map(Dictionary::iter)
        .filter_map(|(name, object)| {
            let stream = resolve(doc, object)?.as_stream().ok()?;
            let is_form = matches!(
                stream.dict.get(b"Subtype").and_then(Object::as_name),
                Ok(b"Form")
            );
            is_form.then(|| (name.clone(), stream))
        })
        .collect()
}

fn walk_page(doc: &Document, page_id: ObjectId) -> Vec<Run> {
    let mut walk = Walk {
        doc,
        runs: Vec::new(),
        forms_left: MAX_FORMS_PER_PAGE,
    };
    walk.content(
        &doc.get_page_content(page_id),
        &Resources::of_page(doc, page_id),
        Matrix::IDENTITY,
        TextState::default(),
        0,
    );
    walk.runs
}

/// One page's text-showing operations, gathered through the forms it draws.
struct Walk<'a> {
    doc: &'a Document,
    runs: Vec<Run>,
    forms_left: usize,
}

impl Walk<'_> {
    /// Draw one form in the caller's graphics state.
    fn form(
        &mut self,
        form: &Stream,
        caller: &Resources<'_>,
        ctm: Matrix,
        ts: TextState,
        depth: usize,
    ) {
        if depth >= MAX_FORM_DEPTH || self.forms_left == 0 {
            return;
        }
        self.forms_left -= 1;
        let Ok(data) = form.decompressed_content() else {
            return;
        };
        let matrix = form
            .dict
            .get(b"Matrix")
            .ok()
            .and_then(|matrix| numbers(self.doc, matrix))
            .and_then(|matrix| matrix.try_into().ok())
            .map_or(Matrix::IDENTITY, Matrix);
        let own = Resources::of_form(self.doc, form);
        let resources = own.as_ref().unwrap_or(caller);
        self.content(&data, resources, matrix.then(ctm), ts, depth + 1);
    }

    #[allow(clippy::too_many_lines)]
    fn content(
        &mut self,
        data: &[u8],
        resources: &Resources<'_>,
        mut ctm: Matrix,
        mut ts: TextState,
        depth: usize,
    ) {
        let fonts = &resources.fonts;

        let mut stack: Vec<(Matrix, TextState)> = Vec::new();
        let mut position = TextPosition {
            matrix: Matrix::IDENTITY,
            measurable: true,
        };
        let mut tlm = Matrix::IDENTITY;

        for op in crate::operations(data) {
            let nums: Vec<f64> = op.operands.iter().filter_map(number).collect();
            match op.operator.as_str() {
                "q" => stack.push((ctm, ts.clone())),
                "Q" => {
                    if let Some((matrix, state)) = stack.pop() {
                        ctm = matrix;
                        ts = state;
                    }
                }
                "cm" if nums.len() >= 6 => {
                    ctm = Matrix([nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]]).then(ctm);
                }
                "BT" => {
                    position.reset(Matrix::IDENTITY);
                    tlm = Matrix::IDENTITY;
                }
                "Tf" => {
                    if let Some(Object::Name(name)) = op.operands.first() {
                        ts.font = Some(String::from_utf8_lossy(name).into_owned());
                    }
                    ts.size = nums.last().copied().unwrap_or(ts.size);
                }
                "Tc" if !nums.is_empty() => ts.char_spacing = nums[0],
                "Tw" if !nums.is_empty() => ts.word_spacing = nums[0],
                "Tz" if !nums.is_empty() => ts.h_scale = nums[0] / 100.0,
                "TL" if !nums.is_empty() => ts.leading = nums[0],
                "Ts" if !nums.is_empty() => ts.rise = nums[0],
                "Td" if nums.len() >= 2 => {
                    tlm = Matrix::translate(nums[0], nums[1]).then(tlm);
                    position.reset(tlm);
                }
                "TD" if nums.len() >= 2 => {
                    ts.leading = -nums[1];
                    tlm = Matrix::translate(nums[0], nums[1]).then(tlm);
                    position.reset(tlm);
                }
                "Tm" if nums.len() >= 6 => {
                    tlm = Matrix([nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]]);
                    position.reset(tlm);
                }
                "T*" => {
                    tlm = Matrix::translate(0.0, -ts.leading).then(tlm);
                    position.reset(tlm);
                }
                "Tj" | "'" | "\"" => {
                    if op.operator != "Tj" {
                        if op.operator == "\"" && nums.len() >= 2 {
                            ts.word_spacing = nums[0];
                            ts.char_spacing = nums[1];
                        }
                        tlm = Matrix::translate(0.0, -ts.leading).then(tlm);
                        position.reset(tlm);
                    }
                    if let Some(Object::String(bytes, _)) =
                        op.operands.iter().find(|o| matches!(o, Object::String(..)))
                    {
                        let run = show(bytes, &ts, fonts, &mut position, ctm);
                        push_run(&mut self.runs, run);
                    }
                }
                "TJ" => {
                    let Some(Object::Array(items)) = op.operands.first() else {
                        continue;
                    };
                    let mut glyphs: Vec<Glyph> = Vec::new();
                    let mut unmeasurable: Option<String> = None;
                    let mut start: Option<(f64, f64, f64)> = None;
                    for item in items {
                        match item {
                            Object::String(bytes, _) => {
                                let run = show(bytes, &ts, fonts, &mut position, ctm);
                                if start.is_none() {
                                    start = Some((run.baseline, run.x0, run.tolerance));
                                }
                                unmeasurable = unmeasurable.or(run.unmeasurable_font);
                                glyphs.extend(run.glyphs);
                            }
                            other => {
                                if let Some(adj) = number(other) {
                                    let tx = -adj / 1000.0 * ts.size * ts.h_scale;
                                    position.matrix =
                                        Matrix::translate(tx, 0.0).then(position.matrix);
                                }
                            }
                        }
                    }
                    if let Some((baseline, x0, tolerance)) = start {
                        push_run(
                            &mut self.runs,
                            Run {
                                baseline,
                                x0,
                                tolerance,
                                glyphs,
                                unmeasurable_font: unmeasurable,
                            },
                        );
                    }
                }
                "Do" => {
                    let form = op
                        .operands
                        .first()
                        .and_then(|name| name.as_name().ok())
                        .and_then(|name| resources.forms.get(name));
                    if let Some(form) = form {
                        self.form(form, resources, ctm, ts.clone(), depth);
                    }
                }
                _ => {}
            }
        }
    }
}

fn push_run(runs: &mut Vec<Run>, run: Run) {
    if !run.glyphs.is_empty() {
        runs.push(run);
    }
}

struct TextPosition {
    matrix: Matrix,
    measurable: bool,
}

impl TextPosition {
    fn reset(&mut self, matrix: Matrix) {
        self.matrix = matrix;
        self.measurable = true;
    }
}

/// Lay out one shown string, advancing the text matrix as it goes.
/// Never fails: a font that cannot be measured still yields text, and
/// the refusal is recorded on the run for `locate` to raise later.
fn show(
    bytes: &[u8],
    ts: &TextState,
    fonts: &BTreeMap<String, Font>,
    position: &mut TextPosition,
    ctm: Matrix,
) -> Run {
    let font = ts.font.as_ref().and_then(|n| fonts.get(n));
    let (origin_x, origin_y) = position.matrix.then(ctm).apply(0.0, 0.0);
    let mut run = Run {
        baseline: origin_y,
        x0: origin_x,
        tolerance: (ts.size * 0.5).max(1.0),
        glyphs: Vec::new(),
        unmeasurable_font: None,
    };
    let Some(font) = font else {
        position.measurable &= bytes.is_empty();
        return run;
    };

    for (code, text, is_single_space) in font.decode(bytes) {
        // A font declaring no widths still decodes to text — the
        // advance and extent are what need measuring. Record the
        // refusal on the run instead of aborting the page: the text
        // layer stays searchable, and `locate` (which returns rects)
        // refuses the document before any approximate box escapes.
        let (w0, unmeasurable) = if let Ok(width) = font.width(code) {
            (width, None)
        } else {
            position.measurable = false;
            (0.0, Some(font.name.clone()))
        };
        run.unmeasurable_font = run.unmeasurable_font.or(unmeasurable);
        let advance = (w0 * ts.size
            + ts.char_spacing
            + if is_single_space {
                ts.word_spacing
            } else {
                0.0
            })
            * ts.h_scale;
        let trm = position.matrix.then(ctm);
        let (x0, _) = trm.apply(0.0, ts.rise);
        let (x1, _) = trm.apply(w0 * ts.size * ts.h_scale, ts.rise);
        let (_, top) = trm.apply(0.0, ts.rise + font.ascent * ts.size);
        let (_, bottom) = trm.apply(0.0, ts.rise + font.descent * ts.size);
        if !text.is_empty() {
            run.glyphs.push(Glyph {
                text,
                page: 0,
                line: 0,
                x0: x0.min(x1),
                x1: x0.max(x1),
                top: top.max(bottom),
                bottom: top.min(bottom),
                measurable: position.measurable,
            });
        }
        position.matrix = Matrix::translate(advance, 0.0).then(position.matrix);
    }
    run
}

// ---------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------

/// How many bytes one character code takes in a shown string.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CodeWidth {
    /// Simple fonts (`Type1`, `TrueType`, `Type3`): one byte per code.
    Single,
    /// Composite fonts through `Identity-H`: two bytes, big-endian.
    Double,
}

/// Where a code's advance width comes from.
enum Widths {
    /// A simple font's `/FirstChar` + `/Widths`, in 1/1000 em.
    Simple { first_char: u32, widths: Vec<f64> },
    /// A CID font's `/W` map with its `/DW` default, in 1/1000 em.
    Cid {
        default: f64,
        widths: BTreeMap<u32, f64>,
    },
    /// No width source at all — every lookup fails loudly.
    None,
}

struct Font {
    name: String,
    codes: CodeWidth,
    widths: Widths,
    to_unicode: BTreeMap<u32, String>,
    /// Em-relative, from `/FontDescriptor`.
    ascent: f64,
    descent: f64,
}

impl Font {
    /// Split a shown string into `(code, text, is_single_byte_space)`.
    fn decode(&self, bytes: &[u8]) -> Vec<(u32, String, bool)> {
        match self.codes {
            CodeWidth::Single => bytes
                .iter()
                .map(|&b| {
                    let code = u32::from(b);
                    (code, self.text_for(code, char::from(b)), b == b' ')
                })
                .collect(),
            CodeWidth::Double => bytes
                .chunks(2)
                .filter(|c| c.len() == 2)
                .map(|c| {
                    let code = u32::from(u16::from_be_bytes([c[0], c[1]]));
                    (code, self.text_for(code, '\u{FFFD}'), false)
                })
                .collect(),
        }
    }

    /// The Unicode a code stands for: `/ToUnicode` when the font carries
    /// one, else the fallback the caller derived from the raw byte. A
    /// code with neither becomes U+FFFD, which never matches a quote —
    /// unlocatable rather than located wrongly.
    fn text_for(&self, code: u32, fallback: char) -> String {
        self.to_unicode
            .get(&code)
            .cloned()
            .unwrap_or_else(|| fallback.to_string())
    }

    /// Advance width in em units.
    fn width(&self, code: u32) -> Result<f64, PassageError> {
        match &self.widths {
            Widths::Simple { first_char, widths } => code
                .checked_sub(*first_char)
                .and_then(|i| usize::try_from(i).ok())
                .and_then(|i| widths.get(i))
                .map(|w| w / 1000.0)
                .ok_or_else(|| PassageError::UnmeasurableFont {
                    font: self.name.clone(),
                }),
            Widths::Cid { default, widths } => {
                Ok(widths.get(&code).copied().unwrap_or(*default) / 1000.0)
            }
            Widths::None => Err(PassageError::UnmeasurableFont {
                font: self.name.clone(),
            }),
        }
    }
}

/// Every font the page's resource tree reaches, keyed by the resource
/// name `Tf` names it by. A page whose resources cannot be read yields
/// none, which makes its text unlocatable rather than mis-measured.
fn page_fonts(doc: &Document, page_id: ObjectId) -> BTreeMap<String, Font> {
    let mut out = BTreeMap::new();
    let Ok(fonts) = doc.get_page_fonts(page_id) else {
        return out;
    };
    for (name, dict) in fonts {
        let key = String::from_utf8_lossy(&name).into_owned();
        out.insert(key.clone(), read_font(doc, &key, dict));
    }
    out
}

fn read_font(doc: &Document, resource_name: &str, dict: &Dictionary) -> Font {
    let base = dict.get(b"BaseFont").and_then(Object::as_name).map_or_else(
        |_| resource_name.to_string(),
        |n| String::from_utf8_lossy(n).into_owned(),
    );
    let to_unicode = dict
        .get(b"ToUnicode")
        .and_then(Object::as_reference)
        .ok()
        .and_then(|id| doc.get_object(id).and_then(Object::as_stream).ok())
        .map(|s| {
            let data = s
                .decompressed_content()
                .unwrap_or_else(|_| s.content.clone());
            parse_to_unicode(&data)
        })
        .unwrap_or_default();

    let is_type0 = matches!(
        dict.get(b"Subtype").and_then(Object::as_name),
        Ok(n) if n == b"Type0"
    );
    if is_type0 {
        let descendant = dict
            .get(b"DescendantFonts")
            .ok()
            .and_then(|o| resolve(doc, o).cloned())
            .and_then(|o| o.as_array().ok().and_then(|a| a.first()).cloned())
            .and_then(|o| resolve_owned(doc, &o))
            .and_then(|o| o.as_dict().ok().cloned());
        let (widths, ascent, descent) = descendant.as_ref().map_or_else(
            || (Widths::None, 0.75, -0.25),
            |d| {
                let default = d.get(b"DW").ok().and_then(number).unwrap_or(1000.0);
                let widths = d
                    .get(b"W")
                    .ok()
                    .and_then(|o| resolve(doc, o).cloned())
                    .and_then(|o| o.as_array().ok().cloned())
                    .map(|a| parse_cid_widths(doc, &a))
                    .unwrap_or_default();
                let (a, dsc) = vertical_metrics(doc, d);
                (Widths::Cid { default, widths }, a, dsc)
            },
        );
        return Font {
            name: base,
            codes: CodeWidth::Double,
            widths,
            to_unicode,
            ascent,
            descent,
        };
    }

    let first_char = dict
        .get(b"FirstChar")
        .ok()
        .and_then(integer)
        .and_then(|i| u32::try_from(i).ok())
        .unwrap_or(0);
    let widths = dict
        .get(b"Widths")
        .ok()
        .and_then(|o| resolve(doc, o).cloned())
        .and_then(|o| o.as_array().ok().cloned())
        .map(|a| {
            a.iter()
                .filter_map(|o| resolve(doc, o).and_then(number))
                .collect::<Vec<_>>()
        });
    let (ascent, descent) = vertical_metrics(doc, dict);
    Font {
        name: base,
        codes: CodeWidth::Single,
        widths: widths.map_or(Widths::None, |widths| Widths::Simple { first_char, widths }),
        to_unicode,
        ascent,
        descent,
    }
}

/// `/Ascent` and `/Descent` off the font descriptor, em-relative. A font
/// with no descriptor falls back to a conventional 0.75 / -0.25 line
/// box: vertical slack widens the mark slightly, where a wrong
/// *horizontal* extent would point at the wrong words.
fn vertical_metrics(doc: &Document, dict: &Dictionary) -> (f64, f64) {
    let descriptor = dict
        .get(b"FontDescriptor")
        .ok()
        .and_then(|o| resolve(doc, o).cloned())
        .and_then(|o| o.as_dict().ok().cloned());
    let Some(d) = descriptor else {
        return (0.75, -0.25);
    };
    let ascent = d.get(b"Ascent").ok().and_then(number).unwrap_or(750.0) / 1000.0;
    let descent = d.get(b"Descent").ok().and_then(number).unwrap_or(-250.0) / 1000.0;
    (ascent, descent.min(0.0))
}

fn resolve<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Object> {
    match obj {
        Object::Reference(id) => doc.get_object(*id).ok(),
        other => Some(other),
    }
}

fn resolve_owned(doc: &Document, obj: &Object) -> Option<Object> {
    resolve(doc, obj).cloned()
}

/// Parse a CID font's `/W` array: alternating `c [w …]` runs and
/// `c_first c_last w` ranges.
fn parse_cid_widths(doc: &Document, arr: &[Object]) -> BTreeMap<u32, f64> {
    let mut out = BTreeMap::new();
    let mut i = 0;
    while i < arr.len() {
        let Some(first) = resolve(doc, &arr[i]).and_then(integer) else {
            i += 1;
            continue;
        };
        let Some(next) = arr.get(i + 1).and_then(|o| resolve(doc, o)) else {
            break;
        };
        if let Ok(list) = next.as_array() {
            for (n, w) in list
                .iter()
                .filter_map(|o| resolve(doc, o))
                .filter_map(number)
                .enumerate()
            {
                if let Some(code) = i64::try_from(n)
                    .ok()
                    .and_then(|n| first.checked_add(n))
                    .and_then(|c| u32::try_from(c).ok())
                {
                    out.insert(code, w);
                }
            }
            i += 2;
        } else if let (Some(last), Some(w)) = (
            integer(next),
            arr.get(i + 2)
                .and_then(|o| resolve(doc, o))
                .and_then(number),
        ) {
            for code in first..=last.min(first + 65_535) {
                if let Ok(code) = u32::try_from(code) {
                    out.insert(code, w);
                }
            }
            i += 3;
        } else {
            i += 2;
        }
    }
    out
}

/// Parse the `bfchar` / `bfrange` sections of a `/ToUnicode` `CMap`.
/// The `CMap` is `PostScript`, but only these two section shapes carry
/// the code → Unicode mapping, so the parser reads hex tokens rather
/// than interpreting the language.
fn parse_to_unicode(data: &[u8]) -> BTreeMap<u32, String> {
    let text = String::from_utf8_lossy(data);
    let mut out = BTreeMap::new();
    for (open, close, is_range) in [
        ("beginbfchar", "endbfchar", false),
        ("beginbfrange", "endbfrange", true),
    ] {
        let mut rest = text.as_ref();
        while let Some(start) = rest.find(open) {
            let body_start = start + open.len();
            let Some(end) = rest[body_start..].find(close) else {
                break;
            };
            let body = &rest[body_start..body_start + end];
            if is_range {
                parse_bfrange(body, &mut out);
            } else {
                parse_bfchar(body, &mut out);
            }
            rest = &rest[body_start + end + close.len()..];
        }
    }
    out
}

/// The tokens of a `CMap` section: `<hex>` strings and `[` / `]`.
fn cmap_tokens(body: &str) -> Vec<CmapToken> {
    let mut out = Vec::new();
    let mut chars = body.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '<' => {
                let mut hex = String::new();
                for (_, c) in chars.by_ref() {
                    if c == '>' {
                        break;
                    }
                    if c.is_ascii_hexdigit() {
                        hex.push(c);
                    }
                }
                out.push(CmapToken::Hex(hex));
            }
            '[' => out.push(CmapToken::Open),
            ']' => out.push(CmapToken::Close),
            _ => {
                let _ = i;
            }
        }
    }
    out
}

enum CmapToken {
    Hex(String),
    Open,
    Close,
}

fn hex_code(hex: &str) -> Option<u32> {
    u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() <= 8)
}

/// A destination hex string is UTF-16BE, and may hold several code
/// units — a ligature maps one code to `"ff"`.
fn hex_text(hex: &str) -> String {
    let units: Vec<u16> = hex
        .as_bytes()
        .chunks(4)
        .filter(|c| c.len() == 4)
        .filter_map(|c| u16::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok())
        .collect();
    String::from_utf16_lossy(&units)
}

fn parse_bfchar(body: &str, out: &mut BTreeMap<u32, String>) {
    let tokens = cmap_tokens(body);
    let mut i = 0;
    while i + 1 < tokens.len() {
        if let (CmapToken::Hex(src), CmapToken::Hex(dst)) = (&tokens[i], &tokens[i + 1]) {
            if let Some(code) = hex_code(src) {
                out.insert(code, hex_text(dst));
            }
            i += 2;
        } else {
            i += 1;
        }
    }
}

fn parse_bfrange(body: &str, out: &mut BTreeMap<u32, String>) {
    let tokens = cmap_tokens(body);
    let mut i = 0;
    while i + 2 < tokens.len() {
        let (CmapToken::Hex(lo), CmapToken::Hex(hi)) = (&tokens[i], &tokens[i + 1]) else {
            i += 1;
            continue;
        };
        let (Some(lo), Some(hi)) = (hex_code(lo), hex_code(hi)) else {
            i += 2;
            continue;
        };
        match &tokens[i + 2] {
            CmapToken::Hex(dst) => {
                // `<lo> <hi> <dst>` — consecutive codes map to
                // consecutive scalars from `dst`.
                let text = hex_text(dst);
                let mut chars: Vec<char> = text.chars().collect();
                for (n, code) in (lo..=hi.min(lo + 65_535)).enumerate() {
                    if let Some(last) = chars.last_mut() {
                        *last = char::from_u32(u32::from(*last) + u32::try_from(n).unwrap_or(0))
                            .unwrap_or(*last);
                    }
                    out.insert(code, chars.iter().collect());
                    if let Some(last) = chars.last_mut() {
                        *last = char::from_u32(u32::from(*last) - u32::try_from(n).unwrap_or(0))
                            .unwrap_or(*last);
                    }
                }
                i += 3;
            }
            CmapToken::Open => {
                // `<lo> <hi> [ <d0> <d1> … ]` — one destination each.
                let mut code = lo;
                let mut j = i + 3;
                while j < tokens.len() {
                    match &tokens[j] {
                        CmapToken::Hex(dst) => {
                            if code <= hi {
                                out.insert(code, hex_text(dst));
                            }
                            code += 1;
                            j += 1;
                        }
                        CmapToken::Close => {
                            j += 1;
                            break;
                        }
                        CmapToken::Open => j += 1,
                    }
                }
                i = j;
            }
            CmapToken::Close => i += 3,
        }
    }
}

// ---------------------------------------------------------------------
// Single-page extraction
// ---------------------------------------------------------------------

/// Copy `page_id` and everything it reaches into a fresh document with
/// its own catalog and one-page tree. `/Parent` is not followed, so the
/// original page tree — and every other page — stays behind.
fn extract_single_page(doc: &Document, page_id: ObjectId) -> Result<Vec<u8>, PassageError> {
    let mut out = Document::with_version(doc.version.clone());
    let pages_id = out.new_object_id();
    let mut mapping: BTreeMap<ObjectId, ObjectId> = BTreeMap::new();

    let page = doc.get_dictionary(page_id)?;
    let new_page_id = crate::merge::copy_page(doc, page, &mut out, pages_id, &mut mapping);
    let mut pages = Dictionary::new();
    pages.set("Type", Object::Name(b"Pages".to_vec()));
    pages.set("Kids", vec![Object::Reference(new_page_id)]);
    pages.set("Count", 1);
    out.objects.insert(pages_id, Object::Dictionary(pages));

    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog.set("Pages", Object::Reference(pages_id));
    let catalog_id = out.add_object(Object::Dictionary(catalog));
    out.trailer.set("Root", Object::Reference(catalog_id));

    Ok(crate::saved(&mut out)?)
}

/// A page attribute, taken from the page or inherited from its
/// ancestors in the original tree.
pub(crate) fn inherited(doc: &Document, page: &Dictionary, key: &[u8]) -> Option<Object> {
    lineage(doc, page).find_map(|node| node.get(key).ok().cloned())
}

/// Deep-copy an object into `out`, remapping every reference it reaches
/// and reusing an already-copied object rather than duplicating it.
pub(crate) fn copy_object(
    doc: &Document,
    out: &mut Document,
    obj: &Object,
    mapping: &mut BTreeMap<ObjectId, ObjectId>,
) -> Object {
    match obj {
        Object::Reference(id) => {
            if let Some(existing) = mapping.get(id) {
                return Object::Reference(*existing);
            }
            let new_id = out.new_object_id();
            mapping.insert(*id, new_id);
            let copied = doc
                .get_object(*id)
                .map_or(Object::Null, |o| copy_object(doc, out, o, mapping));
            out.objects.insert(new_id, copied);
            Object::Reference(new_id)
        }
        Object::Array(items) => Object::Array(
            items
                .iter()
                .map(|o| copy_object(doc, out, o, mapping))
                .collect(),
        ),
        Object::Dictionary(dict) => {
            let mut copy = Dictionary::new();
            for (key, value) in dict {
                copy.set(key.clone(), copy_object(doc, out, value, mapping));
            }
            Object::Dictionary(copy)
        }
        Object::Stream(stream) => {
            let mut copy = stream.clone();
            let mut dict = Dictionary::new();
            for (key, value) in &stream.dict {
                dict.set(key.clone(), copy_object(doc, out, value, mapping));
            }
            copy.dict = dict;
            Object::Stream(copy)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        drawn_text, hex_text, normalise, occurrence_count, page_count, page_render,
        parse_cid_widths, parse_to_unicode, read_text, record_passage, tokens, Matrix,
        PassageError, RecordPosition,
    };
    use lopdf::{dictionary, Dictionary, Document, Object, Stream};

    /// A one-page PDF whose page tree takes `tree` on top of the minimum, with
    /// `font` as resource `F1` on the tree and nothing but contents on the page.
    fn fixture(content: &str, font: Dictionary, tree: &Dictionary) -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let font_id = doc.add_object(font);
        let contents = doc.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
        let tree_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => tree_id,
            "Contents" => contents,
        });
        let mut tree_dict = dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        };
        tree_dict.extend(tree);
        doc.objects.insert(tree_id, Object::Dictionary(tree_dict));
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree_id });
        doc.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        bytes
    }

    fn measured_font() -> Dictionary {
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "ExampleFixture",
            "Encoding" => "WinAnsiEncoding",
            "FirstChar" => 32,
            "LastChar" => 126,
            "Widths" => (32..=126).map(|_| Object::Integer(500)).collect::<Vec<_>>(),
        }
    }

    #[test]
    fn every_text_showing_operator_reaches_the_text_layer() {
        let content = "BT /F1 12 Tf 14 TL 72 700 Td (Alpha) Tj T* (Beta) Tj 0 -14 TD (Gamma) Tj \
                       (Delta) ' 1 0 (Echo) \" 5 TJ /F9 12 Tf (Ghost) Tj ET";
        let bytes = fixture(
            content,
            measured_font(),
            &dictionary! {
                "MediaBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
                "Rotate" => 90,
            },
        );
        let text = read_text(&bytes).unwrap();
        for word in ["Alpha", "Beta", "Gamma", "Delta", "Echo"] {
            assert!(text.contains(word), "{word} in {text}");
        }
        assert_eq!(page_count(&bytes).unwrap(), 1);
        // The lifted page carries the box, resources and rotation it inherited.
        let lifted = page_render(&bytes, 0).unwrap();
        let doc = Document::load_mem(&lifted).unwrap();
        let (_, page_id) = doc.get_pages().into_iter().next().unwrap();
        let page = doc.get_dictionary(page_id).unwrap();
        assert_eq!(page.get(b"Rotate").unwrap().as_i64().unwrap(), 90);
        assert!(page.has(b"MediaBox") && page.has(b"Resources"));
        assert!(read_text(&lifted).unwrap().contains("Alpha"));
        // Text in a font the page never declared is not in the text layer.
        assert!(!text.contains("Ghost"), "{text}");
    }

    const STAMP: &str = "Case 9:26-cv-00042 Doc 17 Filed 03/04/26 Page 1 of 3";

    const BODY: &str = "BT /F1 12 Tf 72 700 Td (UNITED STATES DISTRICT COURT) Tj ET";

    fn helvetica() -> Dictionary {
        dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" }
    }

    /// A page whose `contents` are drawn in order over `resources`.
    fn stamped_page(contents: &[&str], rotate: i64, form: Option<(&str, Dictionary)>) -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let font = doc.add_object(helvetica());
        let mut resources = dictionary! { "Font" => dictionary! { "F1" => font } };
        if let Some((content, extra)) = form {
            let mut dict = dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            };
            dict.extend(&extra);
            if !dict.has(b"Resources") {
                dict.set(
                    "Resources",
                    dictionary! { "Font" => dictionary! { "S1" => font } },
                );
            }
            let form = doc.add_object(Stream::new(dict, content.as_bytes().to_vec()));
            resources.set("XObject", dictionary! { "Fm0" => form });
        }
        let streams: Vec<Object> = contents
            .iter()
            .map(|content| {
                doc.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()))
                    .into()
            })
            .collect();
        let tree_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => tree_id, "Contents" => streams, "Rotate" => rotate,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => resources,
        });
        doc.objects.insert(
            tree_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1,
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree_id });
        doc.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn text_in_a_form_xobject_is_in_the_text_layer_where_the_page_draws_it() {
        let form = format!("BT /S1 10 Tf 0 0 Td ({STAMP}) Tj ET");
        let shifted = dictionary! {
            "Matrix" => vec![1.into(), 0.into(), 0.into(), 1.into(), 60.into(), 780.into()],
        };
        let bytes = stamped_page(&[BODY, "q /Fm0 Do Q"], 0, Some((&form, shifted)));
        assert_eq!(
            read_text(&bytes).unwrap(),
            format!("{STAMP} UNITED STATES DISTRICT COURT")
        );
        // A form with no resources of its own borrows the page's.
        let form = format!("BT /F1 10 Tf 60 780 Td ({STAMP}) Tj ET");
        let bare = dictionary! { "Resources" => Object::Null };
        let bytes = stamped_page(&["/Fm0 Do"], 0, Some((&form, bare)));
        assert_eq!(read_text(&bytes).unwrap(), STAMP);
    }

    /// A form that draws itself ends at the nesting limit.
    #[test]
    fn a_form_that_draws_itself_terminates() {
        let form = "BT /F1 10 Tf 60 780 Td (Again) Tj ET /Fm0 Do /Fm0 Do";
        let bare = dictionary! { "Resources" => Object::Null };
        let bytes = stamped_page(&["/Fm0 Do"], 0, Some((form, bare)));
        assert!(occurrence_count(&bytes, "Again").unwrap() <= super::MAX_FORMS_PER_PAGE);
    }

    /// Positions cannot restore the reading order of a stamp drawn in pieces
    /// up the side of a page, or level with body text. The order it was drawn
    /// in still does.
    #[test]
    fn drawn_text_keeps_a_stamp_whole_where_reading_order_cannot() {
        let pieces = |matrices: [&str; 3]| {
            let [case, number, filed] = matrices;
            format!(
                "q BT /F1 10 Tf {case} Tm (Case 9:26-cv-00042) Tj {number} Tm (Doc 17) Tj \
                 {filed} Tm (Filed 03/04/26) Tj ET Q"
            )
        };
        let upward = pieces(["0 1 -1 0 20 60", "0 1 -1 0 20 200", "0 1 -1 0 20 280"]);
        let inverted = pieces(["-1 0 0 -1 550 12", "-1 0 0 -1 400 12", "-1 0 0 -1 300 12"]);
        let level = pieces(["1 0 0 1 60 780", "1 0 0 1 200 780", "1 0 0 1 280 780"]);
        let heading = "BT /F1 12 Tf 150 779 Td (Counsel for a party) Tj ET";
        // One unit is 0.24 points, so the body line sits 12 points below.
        let scaled = "q 0.24 0 0 0.24 0 0 cm BT /F1 42 Tf 1 0 0 1 250 3215 Tm \
                      (Case 9:26-cv-00042) Tj 1 0 0 1 830 3215 Tm (Doc 17) Tj 1 0 0 1 1160 3215 Tm \
                      (Filed 03/04/26) Tj ET BT /F1 42 Tf 300 3200 Td (Counsel for a party) Tj ET Q";
        let stamp = "Case 9:26-cv-00042 Doc 17 Filed 03/04/26";
        for (name, bytes) in [
            ("upward", stamped_page(&[BODY, &upward], 90, None)),
            ("inverted", stamped_page(&[BODY, &inverted], 180, None)),
            ("level", stamped_page(&[heading, &level], 0, None)),
            ("scaled", stamped_page(&[scaled], 0, None)),
        ] {
            assert!(!read_text(&bytes).unwrap().contains(stamp), "{name}");
            let drawn = drawn_text(&bytes).unwrap();
            assert!(drawn.contains(stamp), "{name}: {drawn}");
        }
    }

    #[test]
    fn a_page_without_any_box_is_measured_on_letter_paper() {
        let bytes = fixture(
            "BT /F1 12 Tf 72 720 Td (Example) Tj ET",
            measured_font(),
            &dictionary! {},
        );
        let found = super::locate(&bytes, "Example", 1).unwrap();
        let rect = found.rects[0].rect;
        assert!((rect.x - 72.0 / 612.0).abs() < 1e-6, "{rect:?}");
        assert!((rect.width - 42.0 / 612.0).abs() < 1e-6, "{rect:?}");
    }

    #[test]
    fn a_page_box_by_reference_is_followed() {
        let mut doc = Document::with_version("1.7");
        let font_id = doc.add_object(measured_font());
        let media = doc.add_object(vec![0.into(), 0.into(), 300.into(), 400.into()]);
        let contents = doc.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 10 Tf 30 300 Td (Boxed) Tj ET".to_vec(),
        ));
        let tree_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => tree_id,
            "Contents" => contents,
            "MediaBox" => media,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        });
        doc.objects.insert(
            tree_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1,
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree_id });
        doc.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let rect = super::locate(&bytes, "Boxed", 1).unwrap().rects[0].rect;
        assert!((rect.x - 0.1).abs() < 1e-6, "{rect:?}");
    }

    #[test]
    fn a_code_outside_the_declared_widths_is_unmeasurable_under_its_resource_name() {
        let font = dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "FirstChar" => 65,
            "LastChar" => 90,
            "Widths" => (65..=90).map(|_| Object::Integer(600)).collect::<Vec<_>>(),
        };
        let bytes = fixture("BT /F1 12 Tf 72 700 Td (A B) Tj ET", font, &dictionary! {});
        assert_eq!(occurrence_count(&bytes, "A B").unwrap(), 1);
        assert_eq!(
            super::locate(&bytes, "A B", 1).unwrap_err(),
            PassageError::UnmeasurableFont { font: "F1".into() }
        );
        assert!(matches!(
            record_passage(
                &bytes,
                RecordPosition::Lines {
                    page: 1,
                    first: 1,
                    last: 1
                }
            ),
            Err(PassageError::UnmeasurableFont { .. })
        ));
    }

    #[test]
    fn a_composite_font_without_descendants_has_no_widths() {
        let font = dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => "ExampleComposite",
            "Encoding" => "Identity-H",
        };
        let bytes = fixture(
            "BT /F1 12 Tf 72 700 Td <00410042> Tj ET",
            font,
            &dictionary! {},
        );
        assert!(matches!(
            super::locate(&bytes, "\u{FFFD}", 1),
            Err(PassageError::UnmeasurableFont { font }) if font == "ExampleComposite"
        ));
    }

    #[test]
    fn an_undecodable_content_stream_has_no_text() {
        let bytes = fixture("BT ((( /F1", measured_font(), &dictionary! {});
        assert!(read_text(&bytes).unwrap().trim().is_empty());
    }

    #[test]
    fn an_empty_needle_is_refused_by_every_search() {
        let bytes = crate::render("Example text.").unwrap();
        assert_eq!(
            occurrence_count(&bytes, "  "),
            Err(PassageError::EmptyQuote)
        );
        assert_eq!(tokens(&bytes, "\n").unwrap_err(), PassageError::EmptyQuote);
        assert!(read_text(&bytes).unwrap().contains("Example text."));
    }

    #[test]
    fn cid_widths_read_both_array_and_range_forms() {
        let doc = Document::with_version("1.7");
        let widths = parse_cid_widths(
            &doc,
            &[
                Object::Name(b"skip".to_vec()),
                1.into(),
                vec![500.into(), Object::Real(250.0)].into(),
                10.into(),
                12.into(),
                700.into(),
                20.into(),
                Object::Name(b"bad".to_vec()),
                30.into(),
            ],
        );
        assert_eq!(widths.get(&1), Some(&500.0));
        assert_eq!(widths.get(&2), Some(&250.0));
        assert_eq!(widths.get(&10), Some(&700.0));
        assert_eq!(widths.get(&12), Some(&700.0));
        assert!(!widths.contains_key(&20) && !widths.contains_key(&30));
    }

    #[test]
    fn malformed_cmap_sections_are_skipped_not_misread() {
        let cmap = b"beginbfrange
[ <0001> <0002> <0041>
<> <0005> <0041>
<0006> <0007> ]
<0008> <0009> [ [ <0061> <0062> <0063> ]
endbfrange
beginbfchar
<0010>
endbfchar
beginbfchar <0011> <0058>";
        let map = parse_to_unicode(cmap);
        assert_eq!(map.get(&1).map(String::as_str), Some("A"));
        assert_eq!(map.get(&2).map(String::as_str), Some("B"));
        assert!(!map.contains_key(&5) && !map.contains_key(&6));
        assert_eq!(map.get(&8).map(String::as_str), Some("a"));
        assert_eq!(map.get(&9).map(String::as_str), Some("b"));
        assert!(!map.contains_key(&10) && !map.contains_key(&0x11));
    }

    /// An array where a single destination belongs is skipped, and the pairs
    /// around it keep their own codes.
    #[test]
    fn a_stray_array_in_a_cmap_does_not_shift_the_pairs_around_it() {
        let cmap = b"beginbfchar
[ <0010> <0041> ] <0011> <0042>
endbfchar
beginbfrange
<0020> <0021> ] <0022> <0023> <0061>
endbfrange";
        let map = parse_to_unicode(cmap);
        assert_eq!(map.get(&0x10).map(String::as_str), Some("A"));
        assert_eq!(map.get(&0x11).map(String::as_str), Some("B"));
        assert_eq!(map.get(&0x22).map(String::as_str), Some("a"));
        assert_eq!(map.get(&0x23).map(String::as_str), Some("b"));
        assert_eq!(map.len(), 4);
    }

    /// A cropped or rotated page is drawn in another frame, so its lines are
    /// declined; a crop equal to the page box changes nothing.
    #[test]
    fn a_line_is_declined_on_a_page_shown_in_another_frame() {
        let frame = |crop: [i64; 4], rotate: i64| {
            fixture(
                "BT /F1 6 Tf 20 700 Td (1) Tj 60 0 Td (First) Tj -60 -20 Td (2) Tj 60 0 Td (Second) Tj ET",
                measured_font(),
                &dictionary! {
                    "MediaBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
                    "CropBox" => crop.map(Object::Integer).to_vec(),
                    "Rotate" => rotate,
                },
            )
        };
        let located = |bytes: &[u8]| record_passage(bytes, lines(1, 1, 1)).unwrap();
        let shown = located(&frame([0, 0, 600, 800], 360)).unwrap();
        assert_eq!(shown.excerpt, "First");
        assert!(located(&frame([10, 10, 590, 790], 0)).is_none());
        assert!(located(&frame([0, 0, 600, 800], 90)).is_none());
    }

    /// A page's own resources and rotation win over its tree's.
    #[test]
    fn a_lifted_page_keeps_its_own_resources_and_rotation() {
        let bytes = fixture(
            "BT /F1 12 Tf 72 700 Td (Alpha) Tj ET",
            measured_font(),
            &dictionary! { "Rotate" => 90 },
        );
        let mut doc = Document::load_mem(&bytes).unwrap();
        let page = doc.get_pages()[&1];
        let font = doc.add_object(measured_font());
        let page = doc.get_dictionary_mut(page).unwrap();
        page.set("Rotate", 180);
        page.set(
            "Resources",
            dictionary! { "Font" => dictionary! { "Own" => font } },
        );
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let lifted = Document::load_mem(&page_render(&bytes, 0).unwrap()).unwrap();
        let page = lifted.get_dictionary(lifted.get_pages()[&1]).unwrap();
        assert_eq!(page.get(b"Rotate").unwrap().as_i64().unwrap(), 180);
        let own = super::dictionary(&lifted, page.get(b"Resources").unwrap()).unwrap();
        let fonts = super::dictionary(&lifted, own.get(b"Font").unwrap()).unwrap();
        assert!(fonts.has(b"Own") && !fonts.has(b"F1"));
    }

    #[test]
    fn a_cited_page_is_the_whole_page_when_it_exists() {
        let bytes = crate::render("Example page.").unwrap();
        let whole = record_passage(&bytes, RecordPosition::Page(1))
            .unwrap()
            .unwrap();
        assert_eq!(whole.page, 1);
        assert_eq!(whole.rectangles.len(), 1);
        assert!((whole.rectangles[0].width - 1.0).abs() < f64::EPSILON);
        assert!(record_passage(&bytes, RecordPosition::Page(2))
            .unwrap()
            .is_none());
        assert!(matches!(
            record_passage(b"not a pdf", RecordPosition::Page(1)),
            Err(PassageError::Pdf(_))
        ));
    }

    fn lines(page: u32, first: u32, last: u32) -> RecordPosition {
        RecordPosition::Lines { page, first, last }
    }

    #[test]
    fn a_line_rail_must_be_aligned_unique_and_spaced_from_its_text() {
        let rail = |marks: &str| {
            crate::render(&format!(
                "#set page(paper: \"us-letter\", margin: 0pt)\n{marks}\n\
                 #place(top + left, dx: 300pt, dy: 200pt)[4 Prose far from the margin.]\n\
                 #place(top + left, dx: 28pt, dy: 230pt)[5 Too close to its text.]\n"
            ))
            .unwrap()
        };
        let aligned = rail(
            "#place(top + left, dx: 28pt, dy: 60pt)[1]\n\
             #place(top + left, dx: 90pt, dy: 60pt)[First example line.]\n\
             #place(top + left, dx: 28pt, dy: 82pt)[2]\n\
             #place(top + left, dx: 90pt, dy: 82pt)[Second example line.]",
        );
        let both = record_passage(&aligned, lines(1, 1, 2)).unwrap().unwrap();
        assert_eq!(both.excerpt, "First example line.\nSecond example line.");
        for unresolved in [
            lines(0, 1, 1),
            lines(1, 0, 1),
            lines(1, 2, 1),
            lines(1, 1, 33),
            lines(9, 1, 1),
            lines(1, 4, 4),
            lines(1, 5, 5),
        ] {
            assert!(
                record_passage(&aligned, unresolved).unwrap().is_none(),
                "{unresolved:?}"
            );
        }
        let skewed = rail(
            "#place(top + left, dx: 10pt, dy: 60pt)[1]\n\
             #place(top + left, dx: 90pt, dy: 60pt)[First example line.]\n\
             #place(top + left, dx: 60pt, dy: 82pt)[2]\n\
             #place(top + left, dx: 110pt, dy: 82pt)[Second example line.]",
        );
        assert!(record_passage(&skewed, lines(1, 1, 1)).unwrap().is_none());
        let repeated = rail(
            "#place(top + left, dx: 28pt, dy: 60pt)[1]\n\
             #place(top + left, dx: 90pt, dy: 60pt)[First example line.]\n\
             #place(top + left, dx: 28pt, dy: 82pt)[2]\n\
             #place(top + left, dx: 90pt, dy: 82pt)[Second example line.]\n\
             #place(top + left, dx: 28pt, dy: 104pt)[2]\n\
             #place(top + left, dx: 90pt, dy: 104pt)[Repeated example line.]",
        );
        assert!(record_passage(&repeated, lines(1, 2, 2)).unwrap().is_none());
    }

    #[test]
    fn numbered_paragraphs_resolve_through_either_marker_style() {
        let bytes = crate::render(
            "#place(top + left, dy: 50pt)[1. First example paragraph.]\n\
             #place(top + left, dy: 72pt)[¶ 2 Second example paragraph.]\n\
             #place(top + left, dy: 94pt)[3.Not a marker.]\n\
             #place(top + left, dy: 116pt)[4) Fourth example paragraph.]\n\
             #place(top + left, dy: 138pt)[5. Fifth example paragraph.]\n\
             #place(top + left, dy: 160pt)[5. Another fifth paragraph.]\n",
        )
        .unwrap();
        let passage = record_passage(&bytes, RecordPosition::Paragraphs { first: 1, last: 2 })
            .unwrap()
            .unwrap();
        assert_eq!(passage.page, 1);
        assert!(
            passage.excerpt.contains("First example paragraph."),
            "{passage:?}"
        );
        assert!(
            passage.excerpt.contains("Second example paragraph."),
            "{passage:?}"
        );
        assert!(passage.excerpt.contains("Not a marker."), "{passage:?}");
        assert!(!passage.excerpt.contains("Fourth"), "{passage:?}");
        let fourth = record_passage(&bytes, RecordPosition::Paragraphs { first: 4, last: 4 })
            .unwrap()
            .unwrap();
        assert!(fourth.excerpt.contains("Fourth example paragraph."));
        // Two paragraphs numbered 5 name neither.
        for (first, last) in [(0, 1), (2, 1), (1, 40), (3, 3), (5, 5)] {
            assert!(
                record_passage(&bytes, RecordPosition::Paragraphs { first, last })
                    .unwrap()
                    .is_none(),
                "{first}..{last}"
            );
        }
    }

    #[test]
    fn normalise_collapses_whitespace_but_nothing_else() {
        assert_eq!(
            normalise("  the\nplaintiff   alleges\t"),
            "the plaintiff alleges"
        );
        assert_eq!(normalise("Plaintiff's"), "Plaintiff's");
        assert_eq!(normalise("   "), "");
    }

    #[test]
    fn matrix_then_composes_in_pdf_order() {
        let scale = Matrix([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
        let shift = Matrix::translate(10.0, 5.0);
        // Scale first, then translate: (1,1) -> (2,2) -> (12,7).
        let (x, y) = scale.then(shift).apply(1.0, 1.0);
        assert!((x - 12.0).abs() < 1e-9, "x = {x}");
        assert!((y - 7.0).abs() < 1e-9, "y = {y}");
    }

    #[test]
    fn hex_text_decodes_utf16be_including_ligatures() {
        assert_eq!(hex_text("0041"), "A");
        assert_eq!(hex_text("00660066"), "ff");
    }

    #[test]
    fn to_unicode_reads_bfchar_and_bfrange_sections() {
        let cmap = b"begincmap
2 beginbfchar
<0001> <0054>
<0015> <00660066>
endbfchar
1 beginbfrange
<0020> <0022> <0041>
<0030> <0031> [<0061> <0062>]
endbfrange
endcmap";
        let map = parse_to_unicode(cmap);
        assert_eq!(map.get(&0x0001).map(String::as_str), Some("T"));
        assert_eq!(map.get(&0x0015).map(String::as_str), Some("ff"));
        assert_eq!(map.get(&0x0020).map(String::as_str), Some("A"));
        assert_eq!(map.get(&0x0021).map(String::as_str), Some("B"));
        assert_eq!(map.get(&0x0022).map(String::as_str), Some("C"));
        assert_eq!(map.get(&0x0030).map(String::as_str), Some("a"));
        assert_eq!(map.get(&0x0031).map(String::as_str), Some("b"));
    }

    /// A page tree with a missing ancestor yields no fonts, and a page box
    /// with too few numbers falls back to letter paper.
    #[test]
    fn a_broken_page_tree_reads_as_a_page_without_text() {
        let bytes = fixture(
            "BT /F1 12 Tf 72 720 Td (Example) Tj ET",
            measured_font(),
            &dictionary! {
                "Parent" => Object::Reference((900, 0)),
                "MediaBox" => vec![0.into(), 0.into()],
            },
        );
        assert_eq!(read_text(&bytes).unwrap(), "");
        let bytes = fixture(
            "BT /F1 12 Tf 72 720 Td (Example) Tj ET",
            measured_font(),
            &dictionary! { "MediaBox" => vec![0.into(), 0.into()] },
        );
        let rect = super::locate(&bytes, "Example", 1).unwrap().rects[0].rect;
        assert!((rect.x - 72.0 / 612.0).abs() < 1e-6, "{rect:?}");
    }

    #[test]
    fn a_form_with_an_unknown_filter_adds_no_text() {
        let coded = dictionary! { "Filter" => "UnknownDecode" };
        let form = format!("BT /S1 10 Tf 0 0 Td ({STAMP}) Tj ET");
        let bytes = stamped_page(&[BODY, "/Fm0 Do"], 0, Some((&form, coded)));
        assert_eq!(read_text(&bytes).unwrap(), "UNITED STATES DISTRICT COURT");
    }

    /// A character map behind a filter this reader lacks is read as written.
    #[test]
    fn a_character_map_with_an_unknown_filter_is_read_as_written() {
        let mut doc = Document::load_mem(&fixture(
            "BT /F1 12 Tf 72 720 Td (A) Tj ET",
            measured_font(),
            &dictionary! {},
        ))
        .unwrap();
        let map = doc.add_object(Stream::new(
            dictionary! { "Filter" => "UnknownDecode" },
            b"1 beginbfchar <41> <005A> endbfchar".to_vec(),
        ));
        for object in doc.objects.values_mut() {
            if let Ok(font) = object.as_dict_mut() {
                if font.has(b"BaseFont") {
                    font.set("ToUnicode", map);
                }
            }
        }
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        assert_eq!(read_text(&bytes).unwrap(), "Z");
    }

    /// A page that draws one stream twice lifts out with one copy of it.
    #[test]
    fn a_lifted_page_shares_an_object_it_uses_twice() {
        let mut doc = Document::load_mem(&fixture(BODY, measured_font(), &dictionary! {})).unwrap();
        let page = doc.get_pages()[&1];
        let contents = doc
            .get_dictionary(page)
            .and_then(|page| page.get(b"Contents"))
            .unwrap()
            .clone();
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Contents", vec![contents.clone(), contents]);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        let lifted = Document::load_mem(&page_render(&bytes, 0).unwrap()).unwrap();
        let contents = lifted.get_page_contents(lifted.get_pages()[&1]);
        assert_eq!(contents.len(), 2);
        assert_eq!(contents[0], contents[1]);
    }

    /// A paragraph range that crosses a page, and text with no width, have no
    /// single box to draw.
    #[test]
    fn a_passage_across_pages_or_without_width_is_unresolved() {
        let across = crate::render(
            "#place(top + left, dy: 50pt)[1. First example paragraph.]\n#pagebreak()\n\
             #place(top + left, dy: 50pt)[2. Second example paragraph.]\n",
        )
        .unwrap();
        let cited = |first, last| {
            record_passage(&across, RecordPosition::Paragraphs { first, last }).unwrap()
        };
        assert!(cited(1, 1).is_some() && cited(2, 2).is_some());
        assert!(cited(1, 2).is_none());

        let mut flat = measured_font();
        flat.set("Widths", vec![Object::Integer(0); 95]);
        let bytes = fixture(
            "BT /F1 12 Tf 72 700 Td (1. Example paragraph.) Tj ET",
            flat,
            &dictionary! {},
        );
        let cited = RecordPosition::Paragraphs { first: 1, last: 1 };
        assert!(record_passage(&bytes, cited).unwrap().is_none());
    }

    /// A line that is only a number has no text to cite beside it.
    #[test]
    fn a_rail_number_alone_on_its_line_marks_nothing() {
        let bytes = fixture(
            "BT /F1 12 Tf 30 700 Td (12) Tj ET",
            measured_font(),
            &dictionary! {},
        );
        assert!(record_passage(&bytes, lines(1, 12, 12)).unwrap().is_none());
    }

    /// A page whose `/Parent` chain loops back on itself states no inherited
    /// attribute. The walk ends, on a thread so a hang fails instead of
    /// stopping the suite.
    #[test]
    fn a_page_tree_that_loops_ends_the_walk_to_its_ancestors() {
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut doc = lopdf::Document::with_version("1.5");
            let (page, parent) = (doc.new_object_id(), doc.new_object_id());
            let node = |kind: &str, parent: lopdf::ObjectId| {
                lopdf::dictionary! { "Type" => kind, "Parent" => parent }
            };
            doc.objects.insert(page, node("Page", parent).into());
            doc.objects.insert(parent, node("Pages", page).into());
            let media = super::media_box(&doc, page);
            let resources = super::inherited(&doc, doc.get_dictionary(page).unwrap(), b"Resources");
            sent.send(((media.x1, media.y1), resources)).unwrap();
        });
        let (size, resources) = received
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the walk to a page's ancestors must end");
        assert_eq!(size, (612.0, 792.0));
        assert_eq!(resources, None);
    }
}
