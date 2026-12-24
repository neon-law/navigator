//! The searchable text a document already carries, page by page.

use std::process::Command;

use anyhow::{anyhow, Context, Result};

/// One page of text. `number` is `None` for a format with no pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub number: Option<u32>,
    pub text: String,
}

impl Page {
    fn whole(text: String) -> Vec<Self> {
        vec![Self { number: None, text }]
    }
}

/// How a document's text can be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Pdf,
    Image,
    Word,
    Email,
    Text,
    Other,
}

impl Format {
    /// The format from the media type, else from the filename's extension.
    #[must_use]
    pub fn of(content_type: &str, filename: &str) -> Self {
        let mime = content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let extension = filename
            .rsplit_once('.')
            .map(|(_, extension)| extension.to_ascii_lowercase())
            .unwrap_or_default();
        match (mime.as_str(), extension.as_str()) {
            ("application/pdf", _) | (_, "pdf") => Self::Pdf,
            ("message/rfc822", _) | (_, "eml") => Self::Email,
            (_, "docx") => Self::Word,
            (mime, _) if mime.ends_with("wordprocessingml.document") => Self::Word,
            (mime, _) if mime.starts_with("image/") && mime != "image/svg+xml" => Self::Image,
            (_, "png" | "jpg" | "jpeg" | "gif" | "tif" | "tiff" | "bmp" | "webp") => Self::Image,
            (mime, _) if mime.starts_with("text/") => Self::Text,
            (_, "txt" | "md" | "csv" | "yaml" | "yml" | "json" | "xml" | "html" | "ics") => {
                Self::Text
            }
            _ => Self::Other,
        }
    }
}

/// The document's own text. An image and an unsupported format have none; a
/// PDF answers one entry per page, blank where that page has no text layer.
///
/// # Errors
/// When the bytes cannot be read as `format`.
pub fn read(format: Format, filename: &str, bytes: &[u8]) -> Result<Vec<Page>> {
    match format {
        Format::Pdf => pdf(bytes),
        Format::Word => Ok(Page::whole(
            word::package_text(filename, bytes).map_err(|error| anyhow!("{error}"))?,
        )),
        Format::Email => {
            let message = mail_parser::MessageParser::default()
                .parse(bytes)
                .context("the file is not an email message")?;
            let body = message.body_text(0).unwrap_or_default();
            Ok(Page::whole(own_words(&body)))
        }
        Format::Text => Ok(Page::whole(String::from_utf8_lossy(bytes).into_owned())),
        Format::Image | Format::Other => Ok(Vec::new()),
    }
}

/// A message without the history it quotes, or whole when it says nothing of
/// its own.
#[must_use]
pub fn own_words(body: &str) -> String {
    let own = model::correspondence::strip_quoted(body);
    if own.trim().is_empty() {
        body.to_owned()
    } else {
        own
    }
}

/// Whether any page has text worth indexing.
#[must_use]
pub fn has_text(pages: &[Page]) -> bool {
    pages
        .iter()
        .any(|page| page.text.chars().any(char::is_alphanumeric))
}

fn pdf(bytes: &[u8]) -> Result<Vec<Page>> {
    let scratch = tempfile::tempdir().context("create a private scratch directory")?;
    let input = scratch.path().join("source.pdf");
    std::fs::write(&input, bytes).context("write the PDF to the scratch directory")?;
    let output = crate::process::output(Command::new("pdftotext").arg(&input).arg("-"))
        .context("read the PDF text layer (install Poppler's pdftotext)")?;
    if !output.status.success() {
        return Err(anyhow!("Poppler could not read the PDF"));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    // Poppler ends every page with a form feed.
    let text = text.strip_suffix('\u{c}').unwrap_or(&text);
    Ok(number(text.split('\u{c}').map(str::to_owned)))
}

fn number(pages: impl Iterator<Item = String>) -> Vec<Page> {
    (1..)
        .zip(pages)
        .map(|(number, text)| Page {
            number: Some(number),
            text,
        })
        .collect()
}

/// The heading [`crate::ocr`] writes above each page of a transcript.
#[must_use]
pub fn heading(number: usize) -> String {
    format!("## Page {number}")
}

/// Split a transcript back into its pages. A transcript with no page
/// heading, such as a recording's, is one unnumbered page.
#[must_use]
pub fn transcript(markdown: &str) -> Vec<Page> {
    let mut pages = Vec::new();
    for line in markdown.lines() {
        let number = line
            .strip_prefix("## Page ")
            .and_then(|number| number.trim().parse().ok());
        if number.is_some() {
            pages.push(Page {
                number,
                text: String::new(),
            });
        } else if line == crate::ocr::NO_TEXT {
        } else {
            if pages.is_empty() {
                pages.push(Page {
                    number: None,
                    text: String::new(),
                });
            }
            if let Some(page) = pages.last_mut() {
                page.text.push_str(line);
                page.text.push('\n');
            }
        }
    }
    pages.retain(|page| page.number.is_some() || !page.text.trim().is_empty());
    pages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_media_type_decides_the_format_and_the_extension_fills_in() {
        for (mime, name, expected) in [
            ("application/pdf; charset=binary", "x", Format::Pdf),
            ("application/octet-stream", "scan.PDF", Format::Pdf),
            ("image/jpeg", "photo", Format::Image),
            ("application/octet-stream", "photo.tiff", Format::Image),
            ("message/rfc822", "x", Format::Email),
            ("", "letter.docx", Format::Word),
            (
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "x",
                Format::Word,
            ),
            ("text/markdown", "x", Format::Text),
            ("", "notes.md", Format::Text),
            ("application/zip", "x.zip", Format::Other),
        ] {
            assert_eq!(Format::of(mime, name), expected, "{mime} {name}");
        }
    }

    #[test]
    fn text_formats_read_whole_and_mail_drops_quoted_history() {
        let text = read(Format::Text, "a.txt", b"plain words").unwrap();
        assert_eq!(text[0].number, None);
        assert!(has_text(&text));
        let mail = b"From: a@example.test\r\nContent-Type: text/plain\r\n\r\n\
New words.\r\n\r\nOn Mon, Jan 5, 2026 at 9:00 AM B <b@example.test> wrote:\r\n> old words\r\n";
        let mail = read(Format::Email, "a.eml", mail).unwrap();
        assert!(mail[0].text.contains("New words") && !mail[0].text.contains("old words"));
        assert!(read(Format::Image, "a.png", b"x").unwrap().is_empty());
        assert!(read(Format::Word, "a.docx", b"not a package").is_err());
        let letter =
            word::render_notation("Synthetic letter.\n", None, &word::RenderOptions::default())
                .unwrap();
        let letter = read(Format::Word, "a.docx", &letter).unwrap();
        assert!(letter[0].text.contains("Synthetic letter."));
        assert!(!has_text(&Page::whole(" \n--".into())));
        let quoted = "> only the earlier message\n";
        assert_eq!(own_words(quoted), quoted);
    }

    #[test]
    fn a_pdf_text_layer_keeps_its_page_numbers() {
        let pdf = include_bytes!("../../cli/testdata/synthetic-initial-case-assessment.pdf");
        let pages = read(Format::Pdf, "a.pdf", pdf).unwrap();
        assert_eq!(pages[0].number, Some(1));
        assert!(has_text(&pages));
        assert!(read(Format::Pdf, "a.pdf", b"not a pdf").is_err());
    }

    #[test]
    fn a_transcript_splits_back_into_the_pages_it_was_read_from() {
        let text = format!(
            "{}\n\nOne\n\n{}\n\n{}\n\n",
            heading(1),
            heading(2),
            crate::ocr::NO_TEXT
        );
        let pages = transcript(&text);
        assert_eq!(pages.len(), 2);
        assert!(pages[0].text.contains("One"));
        assert_eq!(pages[1].number, Some(2));
        assert!(!has_text(&pages[1..]));
        let recording = transcript("[00:01] Hello\n");
        assert_eq!(recording[0].number, None);
        assert!(transcript("\n\n").is_empty());
    }
}
