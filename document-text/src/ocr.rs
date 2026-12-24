//! Local, per-page OCR for a Project's scans and photos.
//!
//! Source bytes remain in memory/temp storage and are sent to no OCR provider.
//! Poppler renders page images; Tesseract's OSD selects page orientation, and a
//! local projection-profile pass deskews each page before recognition.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use anyhow::{anyhow, Context, Result};
use image::{GrayImage, Luma};

/// What a transcript says of a page the reader found no words on.
pub const NO_TEXT: &str = "[No text recognized on this page.]";

#[derive(Debug, Clone, PartialEq, Eq)]
struct OcrText {
    text: String,
    recognized_words: usize,
    confidence: u64,
}

/// The most pixels one page is read at. Tabloid at 300 dots per inch fits, and
/// a plat or a phone photo is scaled down to it: several copies of the page are
/// in memory at once.
const MAX_PIXELS: f64 = 20_000_000.0;

/// OCR a PDF one rendered page at a time, correcting each page's orientation.
///
/// # Errors
/// When Poppler or Tesseract is missing, or the PDF cannot be rendered.
pub fn transcribe_pdf(bytes: &[u8]) -> Result<String> {
    transcribe_pdf_with(bytes, OsStr::new("pdftoppm"), OsStr::new("tesseract"))
}

/// OCR one photo or scanned image as a single page.
///
/// # Errors
/// When Tesseract is missing or cannot read the image.
pub fn transcribe_image(bytes: &[u8]) -> Result<String> {
    transcribe_image_with(bytes, OsStr::new("tesseract"))
}

fn transcribe_image_with(bytes: &[u8], tesseract: &OsStr) -> Result<String> {
    let scratch = tempfile::tempdir().context("create private OCR scratch directory")?;
    let input = scratch.path().join("source");
    std::fs::write(&input, bytes).context("write source image to private OCR scratch directory")?;
    let best = if let Ok(image) = image::load_from_memory(bytes) {
        let image = within_limit(image);
        let input = scratch.path().join("page.png");
        image.save(&input).context("write the page image")?;
        read_page(&image, &input, scratch.path(), tesseract)?
    } else {
        // Tesseract reads formats this crate does not decode, such as TIFF.
        // Mode 1 finds the orientation itself.
        recognize(&input, "1", tesseract)?
    };
    let mut transcript = String::new();
    push_page(&mut transcript, 1, &best);
    Ok(transcript)
}

/// The slug a scan's transcript is filed under.
///
/// # Errors
/// When the slug has no filename stem.
pub fn transcript_slug(source_slug: &str) -> Result<String> {
    let stem = Path::new(source_slug)
        .file_stem()
        .and_then(OsStr::to_str)
        .context("source document has no filename stem")?;
    Ok(format!("transcripts/{stem}.transcript.md"))
}

/// How many pages a PDF has, without rendering one.
///
/// # Errors
/// When the bytes are not a readable PDF.
pub fn pdf_pages(bytes: &[u8]) -> Result<usize> {
    Ok(lopdf::Document::load_mem(bytes)
        .context("read source PDF page count")?
        .get_pages()
        .len())
}

fn transcribe_pdf_with(bytes: &[u8], pdftoppm: &OsStr, tesseract: &OsStr) -> Result<String> {
    let pages = pdf_pages(bytes)?;
    if pages == 0 {
        return Err(anyhow!("source PDF has no pages"));
    }
    let scratch = tempfile::tempdir().context("create private OCR scratch directory")?;
    let input = scratch.path().join("source.pdf");
    std::fs::write(&input, bytes).context("write source PDF to private OCR scratch directory")?;

    let mut transcript = String::new();
    for page_number in 1..=pages {
        let page = scratch.path().join(format!("page-{page_number}"));
        run_command(
            Command::new(pdftoppm)
                .args([
                    "-f",
                    &page_number.to_string(),
                    "-l",
                    &page_number.to_string(),
                ])
                .args(["-singlefile", "-png", "-r"])
                .arg(resolution(&input, page_number).to_string())
                .arg(&input)
                .arg(&page),
            "render PDF page (install Poppler's pdftoppm)",
        )?;
        let image_path = page.with_extension("png");
        let image = image::open(&image_path)
            .with_context(|| format!("open rendered page {page_number}"))?;
        let best = read_page(&image, &image_path, scratch.path(), tesseract)?;
        if best.recognized_words < 3 {
            eprintln!(
                "Page {page_number} has fewer than three high-confidence words. Ask for a full-resolution original before relying on the transcript."
            );
        }
        push_page(&mut transcript, page_number, &best);
        let _ = std::fs::remove_file(&image_path);
    }
    Ok(transcript)
}

/// Dots per inch for one page: 300, or less when the page is too large for it.
fn resolution(pdf: &Path, page: usize) -> u32 {
    let page = page.to_string();
    let report = crate::process::output(
        Command::new("pdfinfo")
            .args(["-f", &page, "-l", &page])
            .arg(pdf),
    )
    .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
    .unwrap_or_default();
    resolution_from_report(&report)
}

fn resolution_from_report(report: &str) -> u32 {
    let points = report
        .lines()
        .find(|line| line.starts_with("Page") && line.contains(" size:"))
        .map(|line| {
            line.split_whitespace()
                .filter_map(|word| word.parse::<f64>().ok())
                .collect::<Vec<_>>()
        });
    let Some([.., width, height]) = points.as_deref() else {
        return 300;
    };
    let most = (MAX_PIXELS * 72.0 * 72.0 / (width * height).max(1.0)).sqrt();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let most = most as u32;
    most.clamp(1, 300)
}

/// The image, scaled down when it holds more than [`MAX_PIXELS`].
fn within_limit(image: image::DynamicImage) -> image::DynamicImage {
    let (width, height) = (f64::from(image.width()), f64::from(image.height()));
    let scale = (MAX_PIXELS / (width * height)).sqrt();
    if scale >= 1.0 {
        return image;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let side = |length: f64| (length * scale) as u32;
    image.resize(
        side(width),
        side(height),
        image::imageops::FilterType::Triangle,
    )
}

/// Read one page at the orientation Tesseract suggests, and at every
/// orientation when that finds almost nothing.
fn read_page(
    image: &image::DynamicImage,
    path: &Path,
    scratch: &Path,
    tesseract: &OsStr,
) -> Result<OcrText> {
    let suggested = orientation_with(path, tesseract).unwrap_or(0);
    let rotations = [suggested, (suggested + 180) % 360];
    let best = best_orientation_with(image, &rotations, scratch, tesseract)?;
    if best.recognized_words >= 3 {
        return Ok(best);
    }
    best_orientation_with(image, &[0, 90, 180, 270], scratch, tesseract)
}

fn push_page(transcript: &mut String, number: usize, page: &OcrText) {
    let text = match page.text.trim() {
        "" => NO_TEXT,
        text => text,
    };
    let _ = write!(
        transcript,
        "{}\n\n{text}\n\n",
        crate::pages::heading(number)
    );
}

fn recognize(image: &Path, mode: &str, tesseract: &OsStr) -> Result<OcrText> {
    let output = crate::process::output(
        Command::new(tesseract)
            .arg(image)
            .arg("stdout")
            .args(["--psm", mode, "tsv"]),
    )
    .context("OCR page (install Tesseract with the eng language data)")?;
    if !output.status.success() {
        return Err(anyhow!("Tesseract failed while recognizing a page"));
    }
    Ok(parse_tsv(&String::from_utf8_lossy(&output.stdout)))
}

fn orientation_with(image: &Path, tesseract: &OsStr) -> Result<u32> {
    let output = crate::process::output(
        Command::new(tesseract)
            .arg(image)
            .arg("stdout")
            .args(["--psm", "0"]),
    )
    .context("detect page orientation (install Tesseract with the eng and osd language data)")?;
    if !output.status.success() {
        return Err(anyhow!("Tesseract could not detect page orientation"));
    }
    orientation_from_report(&String::from_utf8_lossy(&output.stdout))
}

fn orientation_from_report(report: &str) -> Result<u32> {
    let rotation = report
        .lines()
        .find_map(|line| line.trim().strip_prefix("Rotate:"))
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|degrees| matches!(degrees, 0 | 90 | 180 | 270))
        .ok_or_else(|| anyhow!("Tesseract returned no usable page orientation"))?;
    Ok(rotation)
}

fn best_orientation_with(
    original: &image::DynamicImage,
    rotations: &[u32],
    scratch: &Path,
    tesseract: &OsStr,
) -> Result<OcrText> {
    let mut best = OcrText {
        text: String::new(),
        recognized_words: 0,
        confidence: 0,
    };
    for (index, rotation) in rotations.iter().copied().enumerate() {
        let rotated = match rotation {
            0 => original.clone(),
            90 => image::DynamicImage::ImageRgba8(image::imageops::rotate90(original)),
            180 => image::DynamicImage::ImageRgba8(image::imageops::rotate180(original)),
            270 => image::DynamicImage::ImageRgba8(image::imageops::rotate270(original)),
            _ => continue,
        };
        let candidate = scratch.join(format!("orientation-{index}.png"));
        deskew(&rotated)
            .save(&candidate)
            .with_context(|| format!("write deskewed page image for orientation {rotation}"))?;
        let recognized = recognize(&candidate, "3", tesseract)?;
        if (recognized.recognized_words, recognized.confidence)
            > (best.recognized_words, best.confidence)
        {
            best = recognized;
        }
    }
    Ok(best)
}

fn deskew(image: &image::DynamicImage) -> GrayImage {
    let grayscale = image.to_luma8();
    let correction = estimate_skew(&grayscale);
    if correction.abs() < 0.2 {
        return grayscale;
    }
    rotate_grayscale(&grayscale, correction)
}

/// Estimate the correction angle by maximizing horizontal ink projection.
/// Downsampling bounds the work for phone-camera scans without changing the
/// source image used by OCR.
fn estimate_skew(image: &GrayImage) -> f32 {
    let sample = if image.width() > 500 {
        let height = u32::try_from(u64::from(image.height()) * 500 / u64::from(image.width()))
            .unwrap_or(u32::MAX);
        image::imageops::resize(
            image,
            500,
            height.max(1),
            image::imageops::FilterType::Triangle,
        )
    } else {
        image.clone()
    };
    let baseline = projection_score(&sample, 0.0);
    let mut best = (baseline, 0.0f32);
    for half_degrees in -10_i16..=10 {
        let degrees = f32::from(half_degrees) * 0.5;
        if degrees == 0.0 {
            continue;
        }
        let score = projection_score(&sample, degrees.to_radians());
        if score > best.0 || (score == best.0 && degrees.abs() < best.1.abs()) {
            best = (score, degrees);
        }
    }
    if best.0 <= baseline.saturating_add(baseline / 100) {
        0.0
    } else {
        best.1
    }
}

fn projection_score(image: &GrayImage, radians: f32) -> u64 {
    let width = image.width();
    let height = image.height();
    let center_x = (f64::from(width) - 1.0) / 2.0;
    let center_y = (f64::from(height) - 1.0) / 2.0;
    let (sin, cos) = f64::from(radians).sin_cos();
    let mut rows = vec![0u32; height as usize];
    for (x, y, pixel) in image.enumerate_pixels() {
        if pixel[0] >= 180 {
            continue;
        }
        let dx = f64::from(x) - center_x;
        let dy = f64::from(y) - center_y;
        let rotated_row = rounded_image_coordinate(dx * sin + dy * cos + center_y, height)
            .and_then(|rotated_y| usize::try_from(rotated_y).ok())
            .and_then(|row_index| rows.get_mut(row_index));
        if let Some(row) = rotated_row {
            *row += 1;
        }
    }
    rows.into_iter()
        .map(|count| u64::from(count) * u64::from(count))
        .sum()
}

fn rotate_grayscale(image: &GrayImage, degrees: f32) -> GrayImage {
    let (width, height) = image.dimensions();
    let center_x = (f64::from(width) - 1.0) / 2.0;
    let center_y = (f64::from(height) - 1.0) / 2.0;
    let radians = f64::from(degrees).to_radians();
    let (sin, cos) = radians.sin_cos();
    GrayImage::from_fn(width, height, |x, y| {
        let dx = f64::from(x) - center_x;
        let dy = f64::from(y) - center_y;
        if let (Some(source_x), Some(source_y)) = (
            rounded_image_coordinate(dx * cos + dy * sin + center_x, width),
            rounded_image_coordinate(-dx * sin + dy * cos + center_y, height),
        ) {
            image
                .get_pixel_checked(source_x, source_y)
                .copied()
                .unwrap_or(Luma([255]))
        } else {
            Luma([255])
        }
    })
}

fn rounded_image_coordinate(value: f64, extent: u32) -> Option<u32> {
    let rounded = value.round();
    if !rounded.is_finite() || rounded < 0.0 || rounded >= f64::from(extent) {
        return None;
    }
    // The bounds check proves this rounded value fits the positive u32 range.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "value is finite, integral, nonnegative, and below the u32 image extent"
    )]
    Some(rounded as u32)
}

fn parse_tsv(tsv: &str) -> OcrText {
    let mut lines: BTreeMap<(u32, u32, u32), Vec<(u32, String)>> = BTreeMap::new();
    let mut recognized_words = 0;
    let mut confidence = 0;
    for row in tsv.lines().skip(1) {
        let fields: Vec<_> = row.splitn(12, '\t').collect();
        if fields.len() != 12 || fields[0] != "5" {
            continue;
        }
        let Ok(score) = fields[10].parse::<f32>() else {
            continue;
        };
        if !score.is_finite() || score < 0.0 || fields[11].trim().is_empty() {
            continue;
        }
        let key = (
            fields[2].parse().unwrap_or(0),
            fields[3].parse().unwrap_or(0),
            fields[4].parse().unwrap_or(0),
        );
        let word = fields[11].trim().to_string();
        lines
            .entry(key)
            .or_default()
            .push((fields[5].parse().unwrap_or(0), word));
        recognized_words += usize::from(score >= 40.0);
        confidence += confidence_points(score);
    }
    let text = lines
        .into_values()
        .map(|mut words| {
            words.sort_by_key(|(index, _)| *index);
            words
                .into_iter()
                .map(|(_, word)| word)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n");
    OcrText {
        text,
        recognized_words,
        confidence,
    }
}

fn confidence_points(score: f32) -> u64 {
    let bounded = score.clamp(0.0, 100.0).round();
    // Tesseract confidence is bounded to 0–100 before this conversion.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "bounded Tesseract confidence fits in u64"
    )]
    {
        bounded as u64
    }
}

fn run_command(command: &mut Command, context: &str) -> Result<()> {
    let output = crate::process::output(command).with_context(|| context.to_string())?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr)
            .lines()
            .next()
            .unwrap_or("command failed")
            .to_string();
        return Err(anyhow!("{context}: {detail}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        best_orientation_with, confidence_points, deskew, estimate_skew, orientation_from_report,
        orientation_with, parse_tsv, projection_score, read_page, rotate_grayscale,
        rounded_image_coordinate, run_command, transcribe_image_with, transcribe_pdf,
        transcribe_pdf_with,
    };
    use super::{resolution_from_report, within_limit};
    use image::{DynamicImage, GrayImage, Luma};
    use std::process::Command;

    #[test]
    fn tesseract_tsv_keeps_page_lines_and_uses_confident_words_for_scoring() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
            5\t1\t1\t1\t1\t2\t10\t10\t20\t10\t91.5\tsecond\n\
            5\t1\t1\t1\t1\t1\t1\t10\t20\t10\t88.0\tFirst\n\
            5\t1\t1\t1\t2\t1\t1\t30\t20\t10\t20.0\tuncertain\n";
        let result = parse_tsv(tsv);
        assert_eq!(result.text, "First second\nuncertain");
        assert_eq!(result.recognized_words, 2);
    }

    #[test]
    fn deskew_estimates_the_inverse_of_slanted_text_lines() {
        let mut image = GrayImage::from_pixel(800, 500, Luma([255]));
        for baseline in [100, 150, 200, 250, 300] {
            for x in 40..760 {
                let y = baseline + (x + 10) / 20;
                for thickness in 0..3 {
                    image.put_pixel(x, y + thickness, Luma([0]));
                }
            }
        }
        let correction = estimate_skew(&image);
        assert!((-4.0..-2.0).contains(&correction), "{correction}");
    }

    #[test]
    fn blank_and_already_level_pages_need_no_rotation() {
        let blank = GrayImage::from_pixel(40, 30, Luma([255]));
        assert!(estimate_skew(&blank).abs() < 0.01);
        assert_eq!(deskew(&DynamicImage::ImageLuma8(blank.clone())), blank);
        assert_eq!(projection_score(&blank, 0.0), 0);
    }

    #[test]
    fn rotated_grayscale_fills_outside_pixels_with_white() {
        let image = GrayImage::from_pixel(9, 7, Luma([0]));
        let rotated = rotate_grayscale(&image, 30.0);
        assert_eq!(rotated.dimensions(), image.dimensions());
        assert!(rotated.pixels().any(|pixel| pixel[0] == 255));
        assert!(rotated.pixels().any(|pixel| pixel[0] == 0));
    }

    #[test]
    fn image_coordinates_reject_nonfinite_and_out_of_bounds_values() {
        assert_eq!(rounded_image_coordinate(1.6, 4), Some(2));
        assert_eq!(rounded_image_coordinate(-0.6, 4), None);
        assert_eq!(rounded_image_coordinate(4.0, 4), None);
        assert_eq!(rounded_image_coordinate(f64::NAN, 4), None);
        assert_eq!(rounded_image_coordinate(f64::INFINITY, 4), None);
    }

    #[test]
    fn tsv_parser_skips_bad_rows_and_groups_by_page_line() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
            4\t1\t1\t1\t1\t1\t0\t0\t0\t0\t90\tcontainer\n\
            5\t1\t2\t1\t1\t1\t0\t0\t0\t0\tNaN\tbad-score\n\
            5\t1\t2\t1\t1\t1\t0\t0\t0\t0\t90\t   \n\
            5\t2\t1\t1\t1\t1\t0\t0\t0\t0\t-1\tnegative\n\
            5\t2\t1\t1\t1\t2\t0\t0\t0\t0\t35.4\tuncertain\n\
            5\t1\t2\t1\t1\t3\t0\t0\t0\t0\t99.5\tFirst\n\
            malformed\n";
        let result = parse_tsv(tsv);
        assert_eq!(result.text, "uncertain\nFirst");
        assert_eq!(result.recognized_words, 1);
        assert_eq!(result.confidence, 135);
        assert_eq!(confidence_points(-5.0), 0);
        assert_eq!(confidence_points(101.0), 100);
    }

    #[test]
    fn orientation_report_accepts_only_quarter_turns() {
        for degrees in [0, 90, 180, 270] {
            assert_eq!(
                orientation_from_report(&format!("Page number: 1\nRotate: {degrees}\n")).unwrap(),
                degrees
            );
        }
        assert!(orientation_from_report("Rotate: 45").is_err());
        assert!(orientation_from_report("Rotate: unknown").is_err());
        assert!(orientation_from_report("no orientation").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn orientation_runs_tesseract_and_reports_a_failed_process() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("page.png");
        std::fs::write(&image, []).unwrap();
        let tesseract = dir.path().join("tesseract");
        std::fs::write(&tesseract, "#!/bin/sh\nprintf 'Rotate: 90\\n'\n").unwrap();
        std::fs::set_permissions(&tesseract, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(orientation_with(&image, tesseract.as_os_str()).unwrap(), 90);

        std::fs::write(&tesseract, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&tesseract, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(orientation_with(&image, tesseract.as_os_str()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn best_orientation_tests_supported_rotations_and_ignores_invalid_ones() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let tesseract = dir.path().join("tesseract");
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n5\t1\t1\t1\t1\t1\t0\t0\t0\t0\t90\tText\n";
        std::fs::write(
            &tesseract,
            format!("#!/bin/sh\nprintf '%s\\n' '{} '\n", tsv.trim_end()),
        )
        .unwrap();
        std::fs::set_permissions(&tesseract, std::fs::Permissions::from_mode(0o755)).unwrap();
        let image = DynamicImage::ImageLuma8(GrayImage::from_pixel(20, 12, Luma([255])));
        let result = best_orientation_with(
            &image,
            &[0, 90, 180, 270, 45],
            dir.path(),
            tesseract.as_os_str(),
        )
        .unwrap();
        assert_eq!(result.text, "Text");
        assert_eq!(result.recognized_words, 1);

        std::fs::write(&tesseract, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&tesseract, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(best_orientation_with(&image, &[0], dir.path(), tesseract.as_os_str()).is_err());
    }

    #[test]
    fn empty_pdf_and_command_failures_return_errors() {
        assert!(transcribe_pdf(b"not a PDF").is_err());
        assert!(run_command(Command::new("git").arg("--version"), "git").is_ok());
        assert!(run_command(
            Command::new("git").arg("navigator-not-a-git-command"),
            "git command",
        )
        .unwrap_err()
        .to_string()
        .contains("git command"));
    }

    #[cfg(unix)]
    #[test]
    fn transcribe_pdf_renders_pages_and_retries_all_rotations_when_text_is_sparse() {
        let dir = tempfile::tempdir().unwrap();
        let image_path = dir.path().join("render.png");
        let rendered = GrayImage::from_pixel(60, 40, Luma([255]));
        rendered.save(&image_path).unwrap();
        let pdftoppm = fake_program(
            dir.path(),
            "pdftoppm",
            &format!(
                "#!/bin/sh\nfor arg do prefix=\"$arg\"; done\ncp {} \"${{prefix}}.png\"\n",
                shell_quote(&image_path.display().to_string())
            ),
        );
        let calls = dir.path().join("tesseract-calls.txt");
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n5\t1\t1\t1\t1\t1\t0\t0\t0\t0\t90\tOne\n5\t1\t1\t1\t1\t2\t0\t0\t0\t0\t90\tTwo\n";
        let tesseract = fake_program(
            dir.path(),
            "tesseract",
            &format!(
                "#!/bin/sh\necho \"$4\" >> {}\nif [ \"$4\" = 0 ]; then printf 'Rotate: 90\\n'; else printf '%s\\n' '{}'; fi\n",
                shell_quote(&calls.display().to_string()),
                tsv.trim_end()
            ),
        );
        let pdf = include_bytes!("../../cli/testdata/synthetic-initial-case-assessment.pdf");

        let transcript =
            transcribe_pdf_with(pdf, pdftoppm.as_os_str(), tesseract.as_os_str()).unwrap();

        assert!(transcript.contains("## Page 1"));
        assert!(transcript.contains("One Two"));
        let calls = std::fs::read_to_string(calls).unwrap();
        let recognition_calls = calls.lines().filter(|mode| *mode == "3").count();
        assert!(recognition_calls >= 6);
        assert_eq!(recognition_calls % 6, 0);
    }

    #[cfg(unix)]
    #[test]
    fn transcribe_pdf_marks_a_page_without_recognized_text() {
        let dir = tempfile::tempdir().unwrap();
        let image_path = dir.path().join("render.png");
        GrayImage::from_pixel(30, 20, Luma([255]))
            .save(&image_path)
            .unwrap();
        let pdftoppm = fake_program(
            dir.path(),
            "pdftoppm",
            &format!(
                "#!/bin/sh\nfor arg do prefix=\"$arg\"; done\ncp {} \"${{prefix}}.png\"\n",
                shell_quote(&image_path.display().to_string())
            ),
        );
        let tesseract = fake_program(
            dir.path(),
            "tesseract",
            "#!/bin/sh\nif [ \"$4\" = 0 ]; then printf 'Rotate: 0\\n'; else printf 'level\\tpage_num\\tblock_num\\tpar_num\\tline_num\\tword_num\\tleft\\ttop\\twidth\\theight\\tconf\\ttext\\n'; fi\n",
        );
        let pdf = include_bytes!("../../cli/testdata/synthetic-initial-case-assessment.pdf");

        let transcript =
            transcribe_pdf_with(pdf, pdftoppm.as_os_str(), tesseract.as_os_str()).unwrap();

        assert!(transcript.contains("[No text recognized on this page.]"));
    }

    #[cfg(unix)]
    fn fake_program(directory: &std::path::Path, name: &str, script: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let path = directory.join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    fn shell_quote(value: &str) -> String {
        format!("'{}'", value.replace('\'', "'\\''"))
    }

    #[test]
    fn a_tool_or_scratch_path_that_is_missing_names_the_step() {
        let dir = tempfile::tempdir().unwrap();
        let absent = dir.path().join("absent-tool");
        let error = run_command(&mut Command::new(&absent), "render PDF page").unwrap_err();
        assert_eq!(error.to_string(), "render PDF page");
        let error = orientation_with(&dir.path().join("page.png"), absent.as_os_str()).unwrap_err();
        assert!(error.to_string().starts_with("detect page orientation"));
        let page = DynamicImage::ImageLuma8(GrayImage::from_pixel(20, 12, Luma([255])));
        let gone = dir.path().join("gone");
        let error = best_orientation_with(&page, &[90], &gone, absent.as_os_str())
            .err()
            .unwrap();
        assert!(
            error.to_string().starts_with("write deskewed page image"),
            "{error}"
        );
    }

    #[test]
    fn a_slanted_page_is_straightened() {
        let mut image = GrayImage::from_pixel(800, 500, Luma([255]));
        for baseline in [100, 150, 200, 250, 300] {
            for x in 40..760 {
                image.put_pixel(x, baseline + x / 20, Luma([0]));
                image.put_pixel(x, baseline + x / 20 + 1, Luma([0]));
            }
        }
        let straight = deskew(&DynamicImage::ImageLuma8(image.clone()));
        assert_ne!(straight, image);
        assert!(projection_score(&straight, 0.0) > projection_score(&image, 0.0));
    }

    #[test]
    fn a_word_without_a_numeric_score_is_skipped() {
        let row = "level\n5\t1\t1\t1\t1\t1\t0\t0\t0\t0\tunscored\tWord\n";
        assert_eq!(parse_tsv(row).text, "");
    }

    #[test]
    fn an_oversized_page_is_read_at_a_lower_resolution() {
        let page =
            |size: &str| resolution_from_report(&format!("Pages: 3\nPage    2 size:  {size}\n"));
        assert_eq!(page("612 x 792 pts (letter)"), 300);
        assert_eq!(page("792 x 1224 pts"), 300);
        assert_eq!(page("2592 x 3456 pts"), 107);
        assert_eq!(resolution_from_report(""), 300);
        let photo = within_limit(image::DynamicImage::new_luma8(8_000, 6_000));
        assert!(photo.width() * photo.height() <= 20_000_000 && photo.width() > 5_000);
        assert_eq!(
            within_limit(image::DynamicImage::new_luma8(80, 60)).width(),
            80
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_page_that_cannot_be_rendered_opened_or_read_names_the_step() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = include_bytes!("../../cli/testdata/synthetic-initial-case-assessment.pdf");
        let refuses = fake_program(dir.path(), "refuses", "#!/bin/sh\nexit 3\n");
        let silent = fake_program(dir.path(), "silent", "#!/bin/sh\nexit 0\n");
        let step = |pdftoppm: &std::path::Path| {
            transcribe_pdf_with(pdf, pdftoppm.as_os_str(), refuses.as_os_str())
                .unwrap_err()
                .to_string()
        };
        let unrendered = step(&refuses);
        assert!(unrendered.contains("render PDF page"), "{unrendered}");
        assert_eq!(step(&silent), "open rendered page 1");

        let page = DynamicImage::ImageLuma8(GrayImage::from_pixel(20, 12, Luma([255])));
        let input = dir.path().join("page.png");
        page.save(&input).unwrap();
        assert!(read_page(&page, &input, dir.path(), refuses.as_os_str()).is_err());
        assert!(transcribe_image_with(b"not an image", refuses.as_os_str()).is_err());
    }

    /// Tesseract itself opens an image this crate cannot decode, and finds its orientation;
    /// a decoded image reaches it as a page.
    #[cfg(unix)]
    #[test]
    fn an_image_is_read_as_a_prepared_page_or_from_its_original_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let reads = fake_program(
            dir.path(),
            "reads",
            "#!/bin/sh\n[ \"$(cat \"$1\")\" = 'scan bytes' ] && [ \"$4\" = 1 ] || exit 3\n\
             printf 'header\\n5\\t1\\t1\\t1\\t1\\t1\\t0\\t0\\t9\\t9\\t95\\tsynthetic\\n'\n",
        );
        let transcript = transcribe_image_with(b"scan bytes", reads.as_os_str()).unwrap();
        assert!(transcript.contains("synthetic"), "{transcript}");

        // An image this crate decodes reaches Tesseract as an upright page.
        let mut scan = std::io::Cursor::new(Vec::new());
        GrayImage::from_pixel(30, 20, Luma([255]))
            .write_to(&mut scan, image::ImageFormat::Png)
            .unwrap();
        let reads = fake_program(
            dir.path(),
            "reads-page",
            "#!/bin/sh\n[ \"$4\" = 0 ] && printf 'Rotate: 0\\n' && exit 0\n\
             [ \"$4\" = 3 ] || exit 3\n\
             printf 'header\\n5\\t1\\t1\\t1\\t1\\t1\\t0\\t0\\t9\\t9\\t95\\tupright\\n'\n",
        );
        let transcript = transcribe_image_with(scan.get_ref(), reads.as_os_str()).unwrap();
        assert!(transcript.contains("upright"), "{transcript}");
    }

    #[test]
    fn a_pdf_without_pages_has_nothing_to_transcribe() {
        use lopdf::dictionary;

        let mut document = lopdf::Document::with_version("1.7");
        let pages = document.add_object(dictionary! {
            "Type" => "Pages", "Kids" => Vec::<lopdf::Object>::new(), "Count" => 0,
        });
        let catalog = document.add_object(dictionary! {
            "Type" => "Catalog", "Pages" => pages,
        });
        document.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        assert_eq!(
            transcribe_pdf(&bytes).unwrap_err().to_string(),
            "source PDF has no pages"
        );
    }

    #[cfg(unix)]
    #[test]
    fn three_confident_words_settle_a_page_at_its_suggested_orientation() {
        let dir = tempfile::tempdir().unwrap();
        let word = |text: &str| format!("5\t1\t1\t1\t1\t1\t0\t0\t0\t0\t90\t{text}");
        let tsv = ["level".into(), word("One"), word("Two"), word("Three")].join("\n");
        let calls = dir.path().join("calls.txt");
        let tesseract = fake_program(
            dir.path(),
            "tesseract",
            &format!(
                "#!/bin/sh\necho \"$4\" >> {}\nif [ \"$4\" = 0 ]; then printf 'Rotate: 0\\n'; else printf '%s\\n' '{tsv}'; fi\n",
                shell_quote(&calls.display().to_string())
            ),
        );
        let page = DynamicImage::ImageLuma8(GrayImage::from_pixel(20, 12, Luma([255])));
        let input = dir.path().join("page.png");
        page.save(&input).unwrap();
        let read = read_page(&page, &input, dir.path(), tesseract.as_os_str()).unwrap();
        assert_eq!(read.recognized_words, 3);
        let recognitions = std::fs::read_to_string(calls)
            .unwrap()
            .lines()
            .filter(|mode| *mode != "0")
            .count();
        assert_eq!(recognitions, 2);
    }
}
