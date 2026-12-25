//! What `packet check` reads from a PDF: each page's text lines with their
//! positions, any colour, and each placed image's resolution.

use std::collections::BTreeSet;

use anyhow::{anyhow, Context as _, Result};

/// One line of text and where it starts, in points from the page's top-left.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub x: f64,
    pub top: f64,
    pub text: String,
}

/// One page's size and text lines, top to bottom.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub width: f64,
    pub height: f64,
    pub lines: Vec<Line>,
}

impl Page {
    #[must_use]
    pub fn text(&self) -> String {
        self.lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The lines whose top is within `fraction` of the page height from the
    /// top.
    pub fn top(&self, fraction: f64) -> impl Iterator<Item = &Line> {
        let limit = self.height * fraction;
        self.lines.iter().filter(move |line| line.top <= limit)
    }

    /// The lines within `fraction` of the page height from the bottom.
    pub fn bottom(&self, fraction: f64) -> impl Iterator<Item = &Line> {
        let limit = self.height * (1.0 - fraction);
        self.lines.iter().filter(move |line| line.top >= limit)
    }
}

/// One image a page draws, and the resolution it is drawn at.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub page: usize,
    pub dpi: u32,
    pub colour: bool,
}

/// Everything `packet check` reads from one PDF.
#[derive(Debug, Clone, Default)]
pub struct Inspection {
    pub pages: Vec<Page>,
    /// The pages that set a colour other than a grey.
    pub colour_pages: BTreeSet<usize>,
    pub images: Vec<Image>,
}

impl Inspection {
    #[must_use]
    pub fn text(&self) -> String {
        self.pages
            .iter()
            .map(Page::text)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Read `bytes`. A parser panic on a malformed object is an error, not a
/// crash.
pub fn inspect(bytes: &[u8]) -> Result<Inspection> {
    let pages = std::panic::catch_unwind(|| text_pages(bytes))
        .map_err(|_| anyhow!("the PDF text could not be read"))??;
    let document = lopdf::Document::load_mem(bytes).context("read the PDF")?;
    let mut colour_pages = BTreeSet::new();
    let mut images = Vec::new();
    for (number, page_id) in document.get_pages() {
        let page = usize::try_from(number).unwrap_or(usize::MAX);
        let content = document
            .get_and_decode_page_content(page_id)
            .context("read the PDF page")?;
        let xobjects = page_xobjects(&document, page_id);
        let mut ctm = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let mut stack = Vec::new();
        for operation in &content.operations {
            let operands: Vec<f64> = operation
                .operands
                .iter()
                .filter_map(|operand| operand.as_float().ok().map(f64::from))
                .collect();
            match operation.operator.as_str() {
                "q" => stack.push(ctm),
                "Q" => ctm = stack.pop().unwrap_or(ctm),
                "cm" if operands.len() == 6 => ctm = multiply(&operands, &ctm),
                "rg" | "RG" | "sc" | "scn" | "SC" | "SCN" | "k" | "K" if is_colour(&operands) => {
                    colour_pages.insert(page);
                }
                "Do" => {
                    let name = operation.operands.first();
                    let name = name.and_then(|operand| operand.as_name().ok());
                    if let Some(image) = name.and_then(|name| {
                        placed_image(&document, xobjects.as_ref(), name, &ctm, page)
                    }) {
                        if image.colour {
                            colour_pages.insert(page);
                        }
                        images.push(image);
                    }
                }
                _ => {}
            }
        }
    }
    Ok(Inspection {
        pages,
        colour_pages,
        images,
    })
}

/// Whether a colour operator's operands name a colour rather than a grey:
/// three unequal RGB components, or any cyan, magenta, or yellow.
fn is_colour(operands: &[f64]) -> bool {
    const EPSILON: f64 = 0.01;
    match operands {
        [r, g, b] => (r - g).abs() > EPSILON || (g - b).abs() > EPSILON,
        [c, m, y, _] => c.abs() > EPSILON || m.abs() > EPSILON || y.abs() > EPSILON,
        _ => false,
    }
}

/// `m` × `ctm`, both as `[a b c d e f]`.
fn multiply(m: &[f64], ctm: &[f64; 6]) -> [f64; 6] {
    [
        m[0] * ctm[0] + m[1] * ctm[2],
        m[0] * ctm[1] + m[1] * ctm[3],
        m[2] * ctm[0] + m[3] * ctm[2],
        m[2] * ctm[1] + m[3] * ctm[3],
        m[4] * ctm[0] + m[5] * ctm[2] + ctm[4],
        m[4] * ctm[1] + m[5] * ctm[3] + ctm[5],
    ]
}

fn page_xobjects(
    document: &lopdf::Document,
    page_id: lopdf::ObjectId,
) -> Option<lopdf::Dictionary> {
    let (direct, inherited) = document.get_page_resources(page_id).ok()?;
    let resources = direct.cloned().or_else(|| {
        inherited
            .iter()
            .find_map(|id| document.get_dictionary(*id).ok().cloned())
    })?;
    let xobjects = resources.get(b"XObject").ok()?;
    let (_, xobjects) = document.dereference(xobjects).ok()?;
    xobjects.as_dict().ok().cloned()
}

/// The image `name` draws on `page` under `ctm`, when it names an image.
fn placed_image(
    document: &lopdf::Document,
    xobjects: Option<&lopdf::Dictionary>,
    name: &[u8],
    ctm: &[f64; 6],
    page: usize,
) -> Option<Image> {
    let object = xobjects?.get(name).ok()?;
    let (_, object) = document.dereference(object).ok()?;
    let stream = object.as_stream().ok()?;
    if stream.dict.get(b"Subtype").ok()?.as_name().ok()? != b"Image" {
        return None;
    }
    let pixels = f64::from(u32::try_from(stream.dict.get(b"Width").ok()?.as_i64().ok()?).ok()?);
    let inches = ctm[0].hypot(ctm[1]) / 72.0;
    if inches <= 0.0 {
        return None;
    }
    let colour = stream
        .dict
        .get(b"ColorSpace")
        .ok()
        .and_then(|space| document.dereference(space).ok())
        .is_some_and(|(_, space)| colour_space(document, space));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let dpi = (pixels / inches).round() as u32;
    Some(Image { page, dpi, colour })
}

/// Whether an image colour space carries colour. A grey scan stored as RGB
/// counts as colour: the Clerk reads the colour space, not the pixels.
fn colour_space(document: &lopdf::Document, space: &lopdf::Object) -> bool {
    match space {
        lopdf::Object::Name(name) => {
            matches!(name.as_slice(), b"DeviceRGB" | b"DeviceCMYK" | b"CalRGB")
        }
        lopdf::Object::Array(parts) => match parts.first().and_then(|part| part.as_name().ok()) {
            Some(b"ICCBased") => parts
                .get(1)
                .and_then(|stream| document.dereference(stream).ok())
                .and_then(|(_, stream)| stream.as_stream().ok())
                .and_then(|stream| stream.dict.get(b"N").ok())
                .and_then(|n| n.as_i64().ok())
                .is_some_and(|n| n >= 3),
            Some(b"Indexed") => parts
                .get(1)
                .and_then(|base| document.dereference(base).ok())
                .is_some_and(|(_, base)| colour_space(document, base)),
            Some(b"CalRGB" | b"Lab") => true,
            _ => false,
        },
        _ => false,
    }
}

/// Each page's text lines, top to bottom, from `pdf-extract`'s positioned
/// characters.
fn text_pages(bytes: &[u8]) -> Result<Vec<Page>> {
    let mut collector = Collector::default();
    pdf_extract::Document::load_mem(bytes)
        .map_err(pdf_extract::OutputError::from)
        .and_then(|document| pdf_extract::output_doc(&document, &mut collector))
        .map_err(|error| anyhow!("read the PDF text: {error}"))?;
    Ok(collector.pages)
}

#[derive(Default)]
struct Collector {
    pages: Vec<Page>,
    /// The current page's characters: left, top, advance, size, text.
    glyphs: Vec<(f64, f64, f64, f64, String)>,
    height: f64,
}

impl pdf_extract::OutputDev for Collector {
    fn begin_page(
        &mut self,
        _page: u32,
        media_box: &pdf_extract::MediaBox,
        _art_box: Option<(f64, f64, f64, f64)>,
    ) -> Result<(), pdf_extract::OutputError> {
        self.height = media_box.ury - media_box.lly;
        self.pages.push(Page {
            width: media_box.urx - media_box.llx,
            height: self.height,
            lines: Vec::new(),
        });
        self.glyphs.clear();
        Ok(())
    }

    fn end_page(&mut self) -> Result<(), pdf_extract::OutputError> {
        let mut glyphs = std::mem::take(&mut self.glyphs);
        glyphs.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
        let mut lines: Vec<Line> = Vec::new();
        let mut last: Option<(f64, f64, f64)> = None;
        for (x, top, advance, size, text) in glyphs {
            match (lines.last_mut(), last) {
                (Some(line), Some((line_top, end, _))) if (top - line_top).abs() <= size * 0.5 => {
                    if x > end + size * 0.1 && !line.text.ends_with(' ') && text != " " {
                        line.text.push(' ');
                    }
                    line.text.push_str(&text);
                    last = Some((line_top, x + advance, size));
                }
                _ => {
                    lines.push(Line {
                        x,
                        top,
                        text: text.clone(),
                    });
                    last = Some((top, x + advance, size));
                }
            }
        }
        for line in &mut lines {
            line.text = line.text.trim().to_string();
        }
        lines.retain(|line| !line.text.is_empty());
        if let Some(page) = self.pages.last_mut() {
            page.lines = lines;
        }
        Ok(())
    }

    fn output_character(
        &mut self,
        trm: &pdf_extract::Transform,
        width: f64,
        _spacing: f64,
        font_size: f64,
        text: &str,
    ) -> Result<(), pdf_extract::OutputError> {
        // The font size carried through the text matrix, as `pdf-extract`'s
        // own plain-text output measures it.
        let scaled_x = font_size * (trm.m11 + trm.m21);
        let scaled_y = font_size * (trm.m12 + trm.m22);
        let size = (scaled_x * scaled_y).abs().sqrt();
        self.glyphs.push((
            trm.m31,
            self.height - trm.m32,
            width * size,
            size,
            text.to_string(),
        ));
        Ok(())
    }

    fn begin_word(&mut self) -> Result<(), pdf_extract::OutputError> {
        Ok(())
    }

    fn end_word(&mut self) -> Result<(), pdf_extract::OutputError> {
        Ok(())
    }

    fn end_line(&mut self) -> Result<(), pdf_extract::OutputError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Object, Stream};

    #[test]
    fn colour_spaces_read_icc_components_indexed_bases_and_named_spaces() {
        let mut document = lopdf::Document::with_version("1.5");
        let rgb_profile = document.add_object(Stream::new(dictionary! { "N" => 3 }, Vec::new()));
        let grey_profile = document.add_object(Stream::new(dictionary! { "N" => 1 }, Vec::new()));
        let name = |value: &str| Object::Name(value.as_bytes().to_vec());
        let array = |parts: Vec<Object>| Object::Array(parts);
        for (space, colour) in [
            (name("DeviceRGB"), true),
            (name("DeviceCMYK"), true),
            (name("DeviceGray"), false),
            (
                array(vec![name("ICCBased"), Object::Reference(rgb_profile)]),
                true,
            ),
            (
                array(vec![name("ICCBased"), Object::Reference(grey_profile)]),
                false,
            ),
            (array(vec![name("ICCBased")]), false),
            (array(vec![name("Indexed"), name("DeviceRGB")]), true),
            (array(vec![name("Indexed"), name("DeviceGray")]), false),
            (array(vec![name("Lab")]), true),
            (array(vec![name("Separation")]), false),
            (array(vec![Object::Integer(1)]), false),
            (Object::Integer(3), false),
        ] {
            assert_eq!(colour_space(&document, &space), colour, "{space:?}");
        }
    }

    #[test]
    fn colour_operands_and_matrices_follow_the_pdf_rules() {
        assert!(is_colour(&[1.0, 0.0, 0.0]));
        assert!(!is_colour(&[0.5, 0.5, 0.5]));
        assert!(is_colour(&[0.0, 0.2, 0.0, 0.0]));
        assert!(!is_colour(&[0.0, 0.0, 0.0, 1.0]));
        assert!(!is_colour(&[0.5]));
        let scaled = multiply(
            &[2.0, 0.0, 0.0, 2.0, 10.0, 20.0],
            &[1.0, 0.0, 0.0, 1.0, 5.0, 5.0],
        );
        let expected = [2.0, 0.0, 0.0, 2.0, 15.0, 25.0];
        assert!(scaled
            .iter()
            .zip(expected)
            .all(|(got, want)| (got - want).abs() < f64::EPSILON));
    }

    #[test]
    fn a_placed_image_reads_inherited_resources_its_scale_and_its_colour_space() {
        let mut document = lopdf::Document::with_version("1.5");
        let image = document.add_object(Stream::new(
            dictionary! { "Subtype" => "Image", "Width" => 144, "ColorSpace" => "DeviceRGB" },
            Vec::new(),
        ));
        let form =
            document.add_object(Stream::new(dictionary! { "Subtype" => "Form" }, Vec::new()));
        let resources = document.add_object(dictionary! {
            "XObject" => dictionary! { "Im0" => image, "Fm0" => form },
        });
        let pages =
            document.add_object(dictionary! { "Type" => "Pages", "Resources" => resources });
        let page = document.add_object(dictionary! { "Type" => "Page", "Parent" => pages });
        let xobjects = page_xobjects(&document, page).unwrap();
        let inch = [72.0, 0.0, 0.0, 72.0, 0.0, 0.0];
        let placed = placed_image(&document, Some(&xobjects), b"Im0", &inch, 1).unwrap();
        assert_eq!((placed.page, placed.dpi, placed.colour), (1, 144, true));
        assert!(placed_image(&document, Some(&xobjects), b"Fm0", &inch, 1).is_none());
        assert!(placed_image(&document, Some(&xobjects), b"Im0", &[0.0; 6], 1).is_none());
        assert!(placed_image(&document, None, b"Im0", &inch, 1).is_none());
    }

    #[test]
    fn an_unreadable_pdf_is_refused() {
        assert!(text_pages(b"not a pdf").is_err());
    }

    /// One page drawing `content`, whose only `XObject` is `Im0` in `DeviceRGB`.
    fn drawn(content: &[u8], subtype: &str) -> Vec<u8> {
        let mut document = lopdf::Document::with_version("1.5");
        let pages = document.new_object_id();
        let content = document.add_object(Stream::new(dictionary! {}, content.to_vec()));
        let image = document.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => subtype, "Width" => 144, "Height" => 144,
                "BitsPerComponent" => 8, "ColorSpace" => "DeviceRGB",
            },
            Vec::new(),
        ));
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => content,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => image } },
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        document.objects.insert(
            pages,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1 }),
        );
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        document.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn a_colour_image_marks_its_page_and_a_form_drawing_does_not() {
        let inspection = inspect(&drawn(b"q 72 0 0 72 0 0 cm /Im0 Do Q", "Image")).unwrap();
        assert_eq!(inspection.images.len(), 1);
        assert_eq!(
            (inspection.images[0].page, inspection.images[0].dpi),
            (1, 144)
        );
        assert!(inspection.colour_pages.contains(&1));
        let inspection = inspect(&drawn(b"q 72 0 0 72 0 0 cm /Im0 Do Q", "Form")).unwrap();
        assert!(inspection.images.is_empty() && inspection.colour_pages.is_empty());
    }

    #[test]
    fn an_unmatched_restore_and_a_colour_without_an_image_are_read() {
        let inspection = inspect(&drawn(b"Q q 2 0 0 2 0 0 cm Q 1 0 0 rg", "Image")).unwrap();
        assert_eq!(inspection.pages.len(), 1);
        assert!(inspection.images.is_empty());
        assert_eq!(inspection.text(), "");
        let spaced = crate::projects::packet::fixtures::Pdf::new()
            .page(&[(72.0, 200.0, "Case"), (300.0, 200.0, "Number")]);
        assert_eq!(inspect(&spaced.bytes()).unwrap().text(), "Case Number");
        assert!(inspection.colour_pages.contains(&1));
    }

    /// A drawing with no operands, or a page with no resources, reads as no
    /// image or as a refusal, never as a crash.
    #[test]
    fn a_malformed_drawing_is_refused_or_skipped() {
        for content in [&b"Do"[..], b"3 Do", b"/Im0 Do ]"] {
            match inspect(&drawn(content, "Image")) {
                Ok(inspection) => assert!(inspection.images.len() <= 1),
                Err(error) => assert!(error.to_string().contains("PDF"), "{error}"),
            }
        }
        let mut document = lopdf::Document::with_version("1.5");
        let page = document.add_object(dictionary! { "Type" => "Page" });
        assert!(page_xobjects(&document, page).is_none());
    }
}
