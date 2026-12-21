//! Fill a court paper's caption blanks: the case number once the Clerk
//! assigns it, and each named date (`hearing`, `presentation`), wherever a
//! label is followed by a blank — a run of underscores, a bracketed
//! placeholder, or nothing at the end of the paragraph.
//!
//! Word splits a paragraph's text across runs at will, so each paragraph's
//! `<w:t>` text is read as one string, the blank found in it, and the
//! replacement written back across the runs it spans. Formatting, headers,
//! footers, and every other package part are carried byte for byte.

use std::io::{Read as _, Write as _};

use regex::Regex;

use crate::WordError;

/// One blank to fill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stamp {
    /// `Case No.`, `Case Number`, or a caption line opening `No.`.
    CaseNumber(String),
    /// `Date of <key>` or `<key> Date`, with its value already formatted.
    Date { key: String, value: String },
}

impl Stamp {
    fn pattern(&self) -> Regex {
        // A blank is underscores, a bracketed placeholder, or the end of the
        // paragraph; whitespace and a colon may sit between label and blank.
        const BLANK: &str = r"(?:_{3,}|\[[^\]]*\]|$)";
        let label = match self {
            Self::CaseNumber(_) => r"(?:\bcase\s+(?:no\.?|number)|^\s*no\.)".to_string(),
            Self::Date { key, .. } => {
                let key = regex::escape(key);
                format!(r"(?:\bdate\s+of\s+{key}|\b{key}\s+date)")
            }
        };
        Regex::new(&format!(r"(?i){label}\s*:?\s*(?P<blank>{BLANK})")).expect("valid stamp pattern")
    }

    fn value(&self) -> &str {
        match self {
            Self::CaseNumber(value) | Self::Date { value, .. } => value,
        }
    }
}

/// The package parts a caption, header, or footer lives in.
fn is_stampable(name: &str) -> bool {
    name == "word/document.xml"
        || (name.starts_with("word/header") || name.starts_with("word/footer"))
            && std::path::Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
}

/// `docx` with every blank `stamps` name filled, and how many were filled.
///
/// # Errors
/// The package is not a Word document this crate reads.
pub fn stamp_package(
    filename: &str,
    docx: &[u8],
    stamps: &[Stamp],
) -> Result<(Vec<u8>, usize), WordError> {
    crate::preflight::validate_filename(filename)?;
    crate::preflight::validate_zip(docx)?;
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(docx)).map_err(|_| WordError::CorruptPackage)?;
    let mut output = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut filled = 0;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|_| WordError::CorruptPackage)?;
        let name = entry
            .name()
            .map_err(|_| WordError::CorruptPackage)?
            .to_string();
        output
            .start_file(name.as_str(), zip::write::SimpleFileOptions::default())
            .map_err(|_| WordError::CorruptPackage)?;
        if is_stampable(&name) {
            let mut xml = String::new();
            entry
                .read_to_string(&mut xml)
                .map_err(|_| WordError::CorruptPackage)?;
            let (stamped, count) = stamp_xml(&xml, stamps);
            filled += count;
            output
                .write_all(stamped.as_bytes())
                .map_err(|_| WordError::CorruptPackage)?;
        } else {
            std::io::copy(&mut entry, &mut output).map_err(|_| WordError::CorruptPackage)?;
        }
    }
    let bytes = output
        .finish()
        .map_err(|_| WordError::CorruptPackage)?
        .into_inner();
    Ok((bytes, filled))
}

/// One `<w:t>` element's text, and where its text sits in the part.
struct Run {
    /// Byte range of the element's opening tag.
    open: std::ops::Range<usize>,
    /// Byte range of its (escaped) text.
    text: std::ops::Range<usize>,
}

/// `xml` with every blank filled, and how many were.
#[must_use]
pub fn stamp_xml(xml: &str, stamps: &[Stamp]) -> (String, usize) {
    let mut out = String::with_capacity(xml.len());
    let mut filled = 0;
    let mut cursor = 0;
    while let Some(start) = next_paragraph(xml, cursor) {
        let Some(end) = xml[start..]
            .find("</w:p>")
            .map(|end| start + end + "</w:p>".len())
        else {
            break;
        };
        out.push_str(&xml[cursor..start]);
        let (paragraph, count) = stamp_paragraph(&xml[start..end], stamps);
        out.push_str(&paragraph);
        filled += count;
        cursor = end;
    }
    out.push_str(&xml[cursor..]);
    (out, filled)
}

fn next_paragraph(xml: &str, from: usize) -> Option<usize> {
    let mut at = from;
    while let Some(found) = xml[at..].find("<w:p") {
        let start = at + found;
        if matches!(xml.as_bytes().get(start + 4), Some(b'>' | b' ')) {
            return Some(start);
        }
        at = start + 4;
    }
    None
}

fn runs(paragraph: &str) -> Vec<Run> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(offset) = paragraph[at..].find("<w:t") {
        let start = at + offset;
        let after = paragraph.as_bytes().get(start + 4).copied();
        let Some(close) = paragraph[start..].find('>').map(|close| start + close + 1) else {
            break;
        };
        if !matches!(after, Some(b'>' | b' ')) || paragraph[..close].ends_with("/>") {
            at = close;
            continue;
        }
        let Some(end) = paragraph[close..].find("</w:t>").map(|end| close + end) else {
            break;
        };
        found.push(Run {
            open: start..close,
            text: close..end,
        });
        at = end + "</w:t>".len();
    }
    found
}

fn stamp_paragraph(paragraph: &str, stamps: &[Stamp]) -> (String, usize) {
    let runs = runs(paragraph);
    if runs.is_empty() {
        return (paragraph.to_string(), 0);
    }
    let mut texts: Vec<String> = runs
        .iter()
        .map(|run| paragraph[run.text.clone()].to_string())
        .collect();
    let mut filled = 0;
    for stamp in stamps {
        let joined = texts.concat();
        let Some(blank) = stamp
            .pattern()
            .captures(&joined)
            .and_then(|captures| captures.name("blank"))
        else {
            continue;
        };
        let value = escape(stamp.value());
        let prefix = if blank.start() > 0 && !joined[..blank.start()].ends_with([' ', '\t']) {
            " "
        } else {
            ""
        };
        replace_span(
            &mut texts,
            blank.start(),
            blank.end(),
            &format!("{prefix}{value}"),
        );
        filled += 1;
    }
    if filled == 0 {
        return (paragraph.to_string(), 0);
    }
    let mut out = String::with_capacity(paragraph.len() + 32);
    let mut cursor = 0;
    for (run, text) in runs.iter().zip(&texts) {
        out.push_str(&paragraph[cursor..run.open.start]);
        let open = &paragraph[run.open.clone()];
        if open.contains("xml:space") {
            out.push_str(open);
        } else {
            out.push_str(r#"<w:t xml:space="preserve">"#);
        }
        out.push_str(text);
        cursor = run.text.end;
    }
    out.push_str(&paragraph[cursor..]);
    (out, filled)
}

/// Replace `start..end` of the runs' joined text with `value`: the first run
/// the span touches takes the value, and the span leaves the rest.
fn replace_span(texts: &mut [String], start: usize, end: usize, value: &str) {
    let count = texts.len();
    let mut offset = 0;
    let mut placed = false;
    for (index, text) in texts.iter_mut().enumerate() {
        let (from, to) = (offset, offset + text.len());
        offset = to;
        let touches = if start == end {
            start >= from && (start < to || index + 1 == count)
        } else {
            from < end && to > start
        };
        if !touches {
            continue;
        }
        let local =
            start.saturating_sub(from).min(text.len())..end.saturating_sub(from).min(text.len());
        if placed {
            text.replace_range(local, "");
        } else {
            text.replace_range(local, value);
            placed = true;
            if start == end {
                break;
            }
        }
    }
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(xml: &str) -> String {
        runs(xml)
            .iter()
            .map(|run| xml[run.text.clone()].to_string())
            .collect()
    }

    fn case(value: &str) -> Stamp {
        Stamp::CaseNumber(value.into())
    }

    #[test]
    fn a_case_number_blank_split_across_runs_is_filled() {
        let xml = r"<w:p><w:r><w:t>Case No.: </w:t></w:r><w:r><w:t>____</w:t></w:r><w:r><w:t>______</w:t></w:r></w:p>";
        let (stamped, filled) = stamp_xml(xml, &[case("00-0-00000-00")]);
        assert_eq!(filled, 1);
        assert_eq!(text_of(&stamped), "Case No.: 00-0-00000-00");
    }

    #[test]
    fn an_empty_label_and_a_bracket_are_blanks_too() {
        let xml = r"<w:p><w:r><w:t>NO.</w:t></w:r></w:p><w:p><w:r><w:t>Date of Hearing: [DATE]</w:t></w:r></w:p>";
        let (stamped, filled) = stamp_xml(
            xml,
            &[
                case("00-0-00000-00"),
                Stamp::Date {
                    key: "hearing".into(),
                    value: "January 15, 2027".into(),
                },
            ],
        );
        assert_eq!(filled, 2);
        assert!(stamped.contains("NO. 00-0-00000-00"), "{stamped}");
        assert!(
            stamped.contains("Date of Hearing: January 15, 2027"),
            "{stamped}"
        );
    }

    #[test]
    fn a_filled_caption_and_unrelated_text_are_left_alone() {
        let xml = r"<w:p><w:r><w:t>Case No. 26-3-01234-06</w:t></w:r></w:p><w:p><w:r><w:t>Notice is given.</w:t></w:r></w:p>";
        assert_eq!(
            stamp_xml(xml, &[case("00-0-00000-00")]),
            (xml.to_string(), 0)
        );
    }

    #[test]
    fn a_whole_package_is_stamped_with_every_other_part_carried() {
        let document = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Case No. ______</w:t></w:r></w:p></w:body></w:document>"#;
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut bytes);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(b"<Types/>").unwrap();
        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(document.as_bytes()).unwrap();
        zip.finish().unwrap();
        let (stamped, filled) =
            stamp_package("motion.docx", &bytes.into_inner(), &[case("00-0-00000-00")]).unwrap();
        assert_eq!(filled, 1);
        let text = crate::package_text("motion.docx", &stamped).unwrap();
        assert!(text.contains("Case No. 00-0-00000-00"), "{text}");
    }
    #[test]
    fn properties_empty_runs_and_unterminated_xml_pass_through() {
        assert!(is_stampable("word/header2.xml"));
        assert!(!is_stampable("word/header2.rels"));
        assert!(!is_stampable("word/styles.xml"));
        let xml = concat!(
            "<w:pPr/><w:p><w:pPr/><w:r><w:t/></w:r></w:p>",
            "<w:p><w:r><w:tab/><w:t xml:space=\"preserve\">Case No.: </w:t><w:t>____</w:t></w:r></w:p>",
            "<w:p><w:r><w:t>Case No.: ____"
        );
        let (stamped, filled) = stamp_xml(xml, &[case("00-0-00000-00")]);
        assert_eq!(filled, 1, "{stamped}");
        assert!(
            stamped.starts_with("<w:pPr/><w:p><w:pPr/><w:r><w:t/>"),
            "{stamped}"
        );
        assert!(stamped.contains(">00-0-00000-00</w:t>"), "{stamped}");
        assert!(
            stamped.ends_with("<w:p><w:r><w:t>Case No.: ____"),
            "{stamped}"
        );
        assert_eq!(text_of("<w:p><w:r><w:t>open"), "");
        assert_eq!(text_of("<w:p><w:r><w:t"), "");
    }
}
