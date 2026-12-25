//! Build a local distribution copy from rendered pages, without carrying the source PDF graph forward.
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};

use anyhow::{ensure, Context, Result};
use image::RgbImage;
use lopdf::{dictionary, Dictionary, Document, Object, Stream};
use serde::Deserialize;

const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_REGIONS_BYTES: u64 = 64 * 1024;
const REGION_SCALE: u32 = 10_000;
const MAX_PAGES: usize = 100;
const MAX_PAGE_PIXELS: u32 = 4_000_000;

pub async fn run(
    project: String,
    file: PathBuf,
    out: PathBuf,
    letterhead: PathBuf,
    regions: Option<PathBuf>,
    record: bool,
) -> ExitCode {
    let result = async {
        let worker_project = project.clone();
        let copy = tokio::task::spawn_blocking(move || {
            sanitize_in(
                std::env::current_dir()?,
                &worker_project,
                &file,
                &out,
                &letterhead,
                regions.as_deref(),
                Path::new(""),
            )
        })
        .await??;
        if record {
            record_copy(&project, &copy).await?;
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator: {error:#}");
            ExitCode::from(2)
        }
    }
}

async fn record_copy(project: &str, copy: &DistributionCopy) -> Result<()> {
    let client = crate::remote::DocumentClient::connect(Some(&copy.host), project).await?;
    file_copy(&client, copy)
        .await
        .context("the local PDF was saved; document recording did not finish")
}

struct DistributionCopy {
    root: PathBuf,
    host: String,
    path: PathBuf,
    source_sha: String,
    output_sha: String,
}

/// `tools` is the directory holding the Poppler tools and Tesseract; empty searches `PATH`.
fn sanitize_in(
    root: PathBuf,
    project: &str,
    file: &Path,
    out: &Path,
    letterhead: &Path,
    regions: Option<&Path>,
    tools: &Path,
) -> Result<DistributionCopy> {
    let manifest = crate::projects::manifest::read(&root).context("run from a Project checkout")?;
    ensure!(
        manifest.project.as_deref() == Some(project),
        "the requested Project differs from the checkout"
    );
    let brand = manifest
        .brand
        .as_deref()
        .context("declare project.brand in navigator.yaml")?;
    let host = manifest
        .host
        .context("declare project.host in navigator.yaml")?;
    let frame = crate::rendering_letterhead::for_project(Some(brand), Some(&host))?;
    let destination = output_path(&root, out)?;
    let input = read_pdf(file)?;
    let source_sha = model::documents::sha256_hex(&input);
    let regions = match regions {
        Some(path) => read_regions(path, &source_sha)?,
        None => Vec::new(),
    };
    let proof = read_pdf(letterhead)?;
    let scratch = tempfile::tempdir().context("create private PDF scratch directory")?;
    let source_path = scratch.path().join("source.pdf");
    let proof_path = scratch.path().join("letterhead.pdf");
    std::fs::write(&source_path, input)?;
    std::fs::write(&proof_path, proof)?;
    let report = rewrite(
        &source_path,
        &proof_path,
        &frame.name,
        scratch.path(),
        &destination,
        &regions,
        tools,
    )?;
    let removed = if report.removed.is_empty() {
        "none detected".to_owned()
    } else {
        report
            .removed
            .iter()
            .copied()
            .collect::<Vec<_>>()
            .join(", ")
    };
    println!(
        "Saved {} rendered page(s) to {}.",
        report.pages,
        destination.display()
    );
    println!("Source structures omitted: {removed}. Inspect every page before service.");
    Ok(DistributionCopy {
        root,
        host,
        path: destination,
        source_sha,
        output_sha: report.output_sha,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RedactionRegions {
    source_sha256: String,
    regions: Vec<Region>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Region {
    page: usize,
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

fn read_regions(path: &Path, source_sha: &str) -> Result<Vec<Region>> {
    use std::io::Read as _;
    ensure!(
        path.symlink_metadata()?.is_file(),
        "choose a regular local regions file"
    );
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_REGIONS_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_REGIONS_BYTES,
        "regions file exceeds 64 KiB"
    );
    let manifest: RedactionRegions =
        serde_json::from_slice(&bytes).context("parse redaction regions")?;
    ensure!(
        manifest.source_sha256 == source_sha,
        "redaction regions name a different source PDF"
    );
    ensure!(!manifest.regions.is_empty(), "provide a redaction region");
    for region in &manifest.regions {
        ensure!(
            region.left < region.right
                && region.top < region.bottom
                && region.right <= REGION_SCALE
                && region.bottom <= REGION_SCALE,
            "redaction region on page {} has invalid page-crop coordinates",
            region.page
        );
    }
    Ok(manifest.regions)
}

impl Region {
    fn mask(&self, image: &mut RgbImage) -> Result<()> {
        let width = u64::from(image.width());
        let height = u64::from(image.height());
        let scale = u64::from(REGION_SCALE);
        let left = u32::try_from(u64::from(self.left) * width / scale)?;
        let top = u32::try_from(u64::from(self.top) * height / scale)?;
        let right = u32::try_from((u64::from(self.right) * width).div_ceil(scale))?;
        let bottom = u32::try_from((u64::from(self.bottom) * height).div_ceil(scale))?;
        ensure!(
            left < right && top < bottom,
            "redaction region has no rendered pixels"
        );
        ensure!(
            self.page != 1 || top >= image.height() / 5,
            "redaction region overlaps the approved first-page letterhead"
        );
        for y in top..bottom {
            for x in left..right {
                image.put_pixel(x, y, image::Rgb([0, 0, 0]));
            }
        }
        Ok(())
    }
}

async fn file_copy(client: &crate::remote::DocumentClient, copy: &DistributionCopy) -> Result<()> {
    let bytes = read_pdf(&copy.path)?;
    ensure!(
        copy.source_sha != copy.output_sha
            && model::documents::sha256_hex(&bytes) == copy.output_sha,
        "the output differs from the PDF that passed the local checks"
    );
    let date = chrono::Utc::now().format("%Y.%m.%d");
    let filename = format!(
        "{date}_distribution-copy-{}-{}.pdf",
        copy.source_sha, copy.output_sha
    );
    let slug = format!("Correspondence (Served)/Distribution Copies/{filename}");
    let existing = client.list_documents().await?;
    ensure!(
        existing
            .iter()
            .filter(|document| document.slug.as_deref() == Some(&slug))
            .all(|document| document.sha256_hex == copy.output_sha
                && document.visibility == "internal"),
        "the distribution-copy identity already holds a different document"
    );
    let pointer = client
        .upload_bytes(
            &filename,
            &bytes,
            "letter",
            Some("internal"),
            Some("Sanitized distribution copy"),
            Some("application/pdf"),
            Some(&slug),
            Some(serde_json::json!({"distribution_copy_source_sha256": copy.source_sha})),
        )
        .await?;
    crate::document_sync::validate_upload_receipt(&pointer, &bytes)?;
    ensure!(
        pointer.kind == "letter" && pointer.visibility == "internal",
        "recorded PDF is not an internal letter"
    );
    let chain = client.list_revisions(&slug).await?;
    ensure!(
        chain.revisions.first().is_some_and(|head| head.operative
            && head.asset_id == pointer.current_version.asset_id
            && head.sha256 == copy.output_sha),
        "could not verify the distribution-copy identity; compare the live document before retrying"
    );
    let path = crate::document_sync::write_uploaded_pointer(&copy.root, &slug, &pointer)?;
    println!(
        "Staged the separate distribution-copy Pointer at {}.",
        path.display()
    );
    Ok(())
}

fn output_path(root: &Path, out: &Path) -> Result<PathBuf> {
    ensure!(
        out.extension() == Some(OsStr::new("pdf")),
        "output must have a .pdf extension"
    );
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent
        .canonicalize()
        .context("resolve the existing output directory")?;
    let path = parent.join(out.file_name().context("output needs a filename")?);
    if path.starts_with(root) {
        ensure!(
            path.starts_with(root.join("documents")),
            "save the output under git-ignored documents/ or outside the Project checkout"
        );
        crate::document_sync::ensure_managed_copy_target(root, &path)?;
    }
    ensure!(path.symlink_metadata().is_err(), "choose a new output path");
    Ok(path)
}

fn read_pdf(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read as _;
    ensure!(
        path.symlink_metadata()?.is_file(),
        "choose a regular local PDF"
    );
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.starts_with(b"%PDF-") && bytes.len() as u64 <= MAX_INPUT_BYTES,
        "unsupported PDF input or file exceeds 64 MiB"
    );
    Ok(bytes)
}

#[derive(Default)]
struct Report {
    pages: usize,
    removed: BTreeSet<&'static str>,
    output_sha: String,
}

fn inspect(source: &Path) -> Result<Report> {
    let bytes = read_pdf(source)?;
    let pdf = Document::load_mem(&bytes).context("parse source PDF")?;
    ensure!(
        !pdf.is_encrypted(),
        "an encrypted PDF cannot be inspected safely"
    );
    let mut report = Report {
        pages: pdf.get_pages().len(),
        ..Report::default()
    };
    ensure!(
        (1..=MAX_PAGES).contains(&report.pages),
        "choose a PDF with 1 to {MAX_PAGES} pages"
    );
    if pdf.trailer.has(b"Info") {
        report.removed.insert("document properties");
    }
    if pdf.trailer.has(b"Prev")
        || bytes
            .windows(5)
            .filter(|chunk| *chunk == b"%%EOF")
            .take(2)
            .count()
            > 1
    {
        report.removed.insert("incremental revisions");
    }
    for object in pdf.objects.values() {
        inspect_object(&pdf, object, &mut report)?;
    }
    Ok(report)
}

fn inspect_object(pdf: &Document, object: &Object, report: &mut Report) -> Result<()> {
    match object {
        Object::Dictionary(dict) => inspect_dict(pdf, dict, report),
        Object::Stream(stream) => {
            ensure!(
                !stream.dict.has(b"F"),
                "an external PDF stream cannot be inspected safely"
            );
            inspect_dict(pdf, &stream.dict, report)
        }
        Object::Array(entries) => entries
            .iter()
            .try_for_each(|entry| inspect_object(pdf, entry, report)),
        _ => Ok(()),
    }
}

fn inspect_dict(pdf: &Document, dict: &Dictionary, report: &mut Report) -> Result<()> {
    let subtype = if dict.has(b"Subtype") {
        Some(
            dict.get_deref(b"Subtype", pdf)
                .and_then(Object::as_name)
                .context("inspect PDF object subtype")?,
        )
    } else {
        None
    };
    let kind = dict.get(b"Type").and_then(Object::as_name).ok();
    ensure!(
        subtype != Some(b"Redact"),
        "apply all redactions in a PDF editor before sanitizing"
    );
    ensure!(
        !matches!(kind, Some(b"OCG" | b"OCMD")) && !dict.has(b"OCProperties") && !dict.has(b"OC"),
        "review and flatten optional layers in a PDF editor before sanitizing"
    );
    ensure!(
        !dict.has(b"XFA"),
        "render the dynamic form to a reviewed static PDF first"
    );
    for (key, label) in [
        (b"Annots".as_slice(), "annotations and comments"),
        (b"EmbeddedFiles", "attachments"),
        (b"JavaScript", "JavaScript"),
        (b"JS", "JavaScript"),
        (b"Metadata", "XMP metadata"),
        (b"Thumb", "thumbnails"),
    ] {
        if dict.has(key) {
            report.removed.insert(label);
        }
    }
    for (_, value) in dict {
        inspect_object(pdf, value, report)?;
    }
    Ok(())
}

fn run_local(command: &mut Command, operation: &str) -> Result<Output> {
    let result = command
        .output()
        .with_context(|| format!("run {operation}"))?;
    ensure!(
        result.status.success() && result.stderr.is_empty(),
        "{operation} reported a PDF or tool error"
    );
    Ok(result)
}

fn rendered_page(tools: &Path, source: &Path, scratch: &Path, page: usize) -> Result<RgbImage> {
    let prefix = scratch.join("page");
    run_local(
        Command::new(tools.join("pdftoppm"))
            .args([
                "-f",
                &page.to_string(),
                "-l",
                &page.to_string(),
                "-singlefile",
            ])
            .args([
                "-cropbox",
                "-hide-annotations",
                "-r",
                "144",
                "-scale-to",
                "2000",
                "-png",
            ])
            .arg(source)
            .arg(&prefix),
        "local Poppler page rendering",
    )?;
    let rendered = image::open(prefix.with_extension("png"))?.to_rgb8();
    ensure!(
        rendered.width().saturating_mul(rendered.height()) <= MAX_PAGE_PIXELS,
        "rendered page exceeds the pixel budget"
    );
    Ok(rendered)
}

fn normalized(text: &str) -> String {
    text.chars()
        .filter(|value| value.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn visible_text(
    tools: &Path,
    image: &RgbImage,
    scratch: &Path,
    header_only: bool,
) -> Result<String> {
    let file = scratch.join("check.png");
    if header_only {
        image::imageops::crop_imm(image, 0, 0, image.width(), image.height() / 5)
            .to_image()
            .save(&file)?;
    } else {
        image.save(&file)?;
    }
    let result = Command::new(tools.join("tesseract"))
        .arg(file)
        .args(["stdout", "--psm", "11"])
        .output()
        .context("run local Tesseract draft and letterhead check")?;
    ensure!(
        result.status.success(),
        "local draft and letterhead check failed"
    );
    let text = String::from_utf8(result.stdout).context("read recognized text")?;
    ensure!(
        !text.trim().is_empty(),
        "no text recognized; review a readable source PDF"
    );
    Ok(text)
}

fn verify_letterhead(
    tools: &Path,
    first_page: &RgbImage,
    expected: &RgbImage,
    firm: &str,
    scratch: &Path,
) -> Result<()> {
    let height = first_page.height() / 5;
    ensure!(
        height > 0
            && expected.width() == first_page.width()
            && expected.height() == first_page.height(),
        "the first page must match the approved letterhead's dimensions"
    );
    let pixels = usize::try_from(height.saturating_mul(first_page.width()))?;
    ensure!(
        first_page
            .pixels()
            .take(pixels)
            .eq(expected.pixels().take(pixels)),
        "first-page header differs from the approved letterhead reference"
    );
    let firm = normalized(firm);
    ensure!(
        !firm.is_empty()
            && normalized(&visible_text(tools, first_page, scratch, true)?).contains(&firm),
        "the expected Project Brand name could not be read in the first-page letterhead"
    );
    Ok(())
}

fn draft_mark(text: &str) -> bool {
    text.to_ascii_lowercase()
        .split(|ch: char| !ch.is_ascii_alphabetic())
        .any(|word| word == "draft")
}

/// `tools` is the directory holding the Poppler tools and Tesseract; empty searches `PATH`.
fn rewrite(
    source: &Path,
    proof: &Path,
    firm: &str,
    scratch: &Path,
    destination: &Path,
    regions: &[Region],
    tools: &Path,
) -> Result<Report> {
    let mut report = inspect(source)?;
    ensure!(
        regions
            .iter()
            .all(|region| (1..=report.pages).contains(&region.page)),
        "redaction region names a page outside the source PDF"
    );
    inspect(proof).context("inspect approved letterhead reference")?;
    let expected = rendered_page(tools, proof, scratch, 1)?;
    let mut pdf = Document::with_version("1.5");
    let pages = pdf.new_object_id();
    let mut children = Vec::with_capacity(report.pages);
    for number in 1..=report.pages {
        let mut image = rendered_page(tools, source, scratch, number)?;
        let encoded = run_local(
            Command::new(tools.join("pdftotext"))
                .args(["-f", &number.to_string(), "-l", &number.to_string()])
                .arg(source)
                .arg("-"),
            "local Poppler draft-text extraction",
        )?;
        ensure!(
            !draft_mark(&String::from_utf8_lossy(&encoded.stdout))
                && !draft_mark(&visible_text(tools, &image, scratch, false)?),
            "page {number} contains a draft mark; correct the source before sanitizing"
        );
        if number == 1 {
            verify_letterhead(tools, &image, &expected, firm, scratch)?;
        }
        let (width, height) = page_size(tools, source, number)?;
        for region in regions.iter().filter(|region| region.page == number) {
            region.mask(&mut image)?;
        }
        let page = image_page(&mut pdf, pages, image, width, height)?;
        children.push(Object::Reference(page));
    }
    pdf.objects.insert(
        pages,
        dictionary! {
            "Type" => "Pages", "Count" => i64::try_from(report.pages)?, "Kids" => children
        }
        .into(),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    let info = pdf.add_object(dictionary! { "Title" => Object::string_literal("Correspondence") });
    pdf.trailer.set("Root", catalog);
    pdf.trailer.set("Info", info);
    let mut output =
        tempfile::NamedTempFile::new_in(destination.parent().context("output directory")?)?;
    pdf.save_to(output.as_file_mut())?;
    output.flush()?;
    ensure!(
        output.as_file().metadata()?.len() <= MAX_INPUT_BYTES,
        "the rendered copy exceeds the 64 MiB output limit"
    );
    let verified_bytes = std::fs::read(output.path())?;
    report.output_sha = model::documents::sha256_hex(&verified_bytes);
    output
        .persist_noclobber(destination)
        .context("publish a new PDF without replacing any file")?;
    Ok(report)
}

fn page_size(tools: &Path, source: &Path, page: usize) -> Result<(f32, f32)> {
    let result = run_local(
        Command::new(tools.join("pdfinfo"))
            .env("LC_ALL", "C")
            .args(["-f", &page.to_string(), "-l", &page.to_string(), "-box"])
            .arg(source),
        "local Poppler page geometry check",
    )?;
    let text = std::str::from_utf8(&result.stdout)?;
    let size = text
        .lines()
        .find_map(|line| {
            let (label, measurements) = line.split_once("size:")?;
            label.starts_with("Page").then_some(measurements)
        })
        .context("read source page dimensions")?;
    let mut parts = size.split_whitespace();
    let mut dimension = || -> Result<f32> {
        let value: f32 = parts.next().context("missing page dimension")?.parse()?;
        ensure!(
            value.is_finite() && (1.0..=3_000.0).contains(&value),
            "unsupported PDF page dimension"
        );
        Ok(value)
    };
    let width = dimension()?;
    ensure!(parts.next() == Some("x"), "invalid PDF page-size report");
    let height: f32 = parts.next().context("missing page height")?.parse()?;
    ensure!(
        height.is_finite() && (1.0..=3_000.0).contains(&height),
        "unsupported PDF page dimension"
    );
    Ok((width, height))
}

fn image_page(
    pdf: &mut Document,
    pages: lopdf::ObjectId,
    image: RgbImage,
    width: f32,
    height: f32,
) -> Result<lopdf::ObjectId> {
    let (pixels_wide, pixels_high) = image.dimensions();
    let mut raster = Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => i64::from(pixels_wide),
            "Height" => i64::from(pixels_high), "BitsPerComponent" => 8, "ColorSpace" => "DeviceRGB"
        },
        image.into_raw(),
    );
    raster.compress().context("compress rendered page")?;
    let raster = pdf.add_object(raster);
    let drawing = format!("q\n{width} 0 0 {height} 0 0 cm\n/PageImage Do\nQ\n");
    let contents = pdf.add_object(Stream::new(Dictionary::new(), drawing.into_bytes()));
    Ok(pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), width.into(), height.into()],
        "Contents" => contents,
        "Resources" => dictionary! { "XObject" => dictionary! { "PageImage" => raster } }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_redactions_can_be_selected_for_a_local_distribution_copy() {
        use clap::Parser as _;

        let args = [
            "navigator",
            "site",
            "document",
            "sanitize",
            "--project",
            "sample-matter",
            "--file",
            "source.pdf",
            "--out",
            "copy.pdf",
            "--letterhead",
            "letterhead.pdf",
            "--regions",
            "regions.json",
        ];
        assert!(crate::commands::Cli::try_parse_from(args).is_ok());
        assert!(
            crate::commands::Cli::try_parse_from(args.into_iter().chain(["--record"])).is_err()
        );
    }

    fn fixture(path: &Path, content: &str) -> Document {
        let mut pdf = Document::with_version("1.5");
        let pages = pdf.new_object_id();
        let contents = pdf.add_object(Stream::new(Dictionary::new(), format!(
                "BT /F1 24 Tf 54 714 Td (Synthetic Firm) Tj ET\nBT /F1 19 Tf 54 451 Td ({content}) Tj ET"
            ).into_bytes()));
        let page = pdf.add_object(dictionary! { "Type" => "Page", "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => dictionary! { "Font" => dictionary! {
                "F1" => dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" }
            } },
            "Contents" => contents,
        });
        pdf.objects.insert(
            pages,
            dictionary! { "Type" => "Pages", "Count" => 1,
            "Kids" => vec![Object::Reference(page)] }
            .into(),
        );
        let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        pdf.trailer.set("Root", catalog);
        pdf.save(path).unwrap();
        pdf
    }

    #[tokio::test]
    async fn will_record_only_the_verified_copy_at_its_separate_internal_identity() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let root = tempfile::tempdir().unwrap();
        let out = root.path().join("copy.pdf");
        let original = root.path().join("original.pdf");
        fixture(&original, "Original synthetic letter.");
        fixture(&out, "Sanitized synthetic letter.");
        let source = std::fs::read(&original).unwrap();
        let output = std::fs::read(&out).unwrap();
        let server = MockServer::start().await;
        let project = uuid::Uuid::now_v7();
        let client = crate::remote::DocumentClient::for_check_tests(server.uri(), project);
        let copy = DistributionCopy {
            root: root.path().to_path_buf(),
            host: server.uri(),
            path: out,
            source_sha: model::documents::sha256_hex(&source),
            output_sha: model::documents::sha256_hex(&output),
        };
        let filename = format!(
            "{}_distribution-copy-{}-{}.pdf",
            chrono::Utc::now().format("%Y.%m.%d"),
            copy.source_sha,
            copy.output_sha
        );
        let slug = format!("Correspondence (Served)/Distribution Copies/{filename}");
        let asset = uuid::Uuid::now_v7();
        let door = format!("/app/api/projects/{project}/documents");
        let revision = serde_json::json!({
            "version": 1, "asset_id": asset, "created_at": "2026-12-01T00:00:00Z",
            "sha256": copy.output_sha, "size_bytes": output.len(),
        });
        Mock::given(method("GET"))
            .and(path(&door))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        let revisions = format!("{door}/revisions");
        Mock::given(method("GET"))
            .and(path(&revisions))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let mut visible = revision.clone();
        visible["operative"] = serde_json::json!(true);
        visible["filename"] = serde_json::json!(&filename);
        Mock::given(method("GET"))
            .and(path(&revisions))
            .and(wiremock::matchers::query_param("slug", slug.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "letter", "revisions":[visible]
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(&door))
            .and(body_partial_json(serde_json::json!({
                "slug": slug, "kind": "letter", "visibility": "internal",
                "metadata": {"distribution_copy_source_sha256": copy.source_sha}
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "kind":"letter", "visibility":"internal", "current_version":revision
            })))
            .expect(1)
            .mount(&server)
            .await;
        file_copy(&client, &copy).await.unwrap();
        assert!(root.path().join(format!("blobs/{slug}.yaml")).is_file());
        assert_eq!(std::fs::read(original).unwrap(), source);
        let request_count = server.received_requests().await.unwrap().len();
        std::fs::write(&copy.path, &source).unwrap();
        assert!(file_copy(&client, &copy).await.is_err());
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            request_count
        );
    }

    #[test]
    fn an_unapplied_redaction_and_optional_content_refuse_before_rendering() {
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("source.pdf");
        let mut pdf = fixture(&file, "Original synthetic letter.");
        let page = pdf.get_pages()[&1];
        let redaction = pdf.add_object(dictionary! { "Type" => "Annot", "Subtype" => "Redact" });
        pdf.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![Object::Reference(redaction)]);
        pdf.save(&file).unwrap();
        let error = inspect(&file).err().unwrap();
        assert!(error.to_string().contains("apply all redactions"));
        let indirect = pdf.add_object(Object::Name(b"Redact".to_vec()));
        pdf.get_dictionary_mut(redaction)
            .unwrap()
            .set("Subtype", Object::Reference(indirect));
        pdf.save(&file).unwrap();
        let error = inspect(&file).err().unwrap();
        assert!(error.to_string().contains("apply all redactions"));
        pdf.objects.remove(&redaction);
        pdf.get_dictionary_mut(page).unwrap().remove(b"Annots");
        let root = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
        pdf.get_dictionary_mut(root)
            .unwrap()
            .set("OCProperties", Dictionary::new());
        pdf.save(&file).unwrap();
        assert!(inspect(&file)
            .err()
            .unwrap()
            .to_string()
            .contains("flatten optional layers"));
    }

    #[test]
    fn output_objects_contain_only_the_rendered_distribution_page() {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path();
        // Poppler is optional on a contributor's machine and present in CI.
        if let Some(tools) = installed_poppler(base) {
            renders_only_the_page(base, &tools);
        }
    }

    fn renders_only_the_page(base: &Path, tools: &Path) {
        let input = base.join("source.pdf");
        let expected = base.join("expected.pdf");
        let out = base.join("out.pdf");
        let mut pdf = fixture(&input, "Original synthetic letter.");
        fixture(&expected, "Letterhead template.");
        let info = pdf
            .add_object(dictionary! { "Author" => Object::string_literal("synthetic metadata") });
        pdf.trailer.set("Info", info);
        let xmp = pdf.add_object(Stream::new(
            dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
            b"synthetic private packet".to_vec(),
        ));
        let page = pdf.get_pages()[&1];
        let comment = pdf.add_object(dictionary! { "Type" => "Annot", "Subtype" => "Text",
        "Rect" => vec![50.into(), 200.into(), 60.into(), 210.into()],
        "Contents" => Object::string_literal("synthetic comment") });
        let root = pdf.trailer.get(b"Root").unwrap().as_reference().unwrap();
        let catalog = pdf.get_dictionary_mut(root).unwrap();
        catalog.set("Metadata", xmp);
        catalog.set(
            "Names",
            dictionary! { "EmbeddedFiles" => Dictionary::new(), "JavaScript" => Dictionary::new() },
        );
        pdf.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", vec![Object::Reference(comment)]);
        pdf.save(&input).unwrap();
        let prior = std::fs::read(&input).unwrap();
        let prior_document = Document::load_mem(&prior).unwrap();
        let mut incremental = lopdf::IncrementalDocument::create_from(prior, prior_document);
        incremental.opt_clone_object_to_new_document(info).unwrap();
        incremental
            .new_document
            .get_dictionary_mut(info)
            .unwrap()
            .set(
                "Author",
                Object::string_literal("synthetic updated metadata"),
            );
        incremental.save(&input).unwrap();
        let original = std::fs::read(&input).unwrap();
        assert_eq!(
            original
                .windows(5)
                .filter(|chunk| *chunk == b"%%EOF")
                .count(),
            2
        );
        let reported =
            rewrite(&input, &expected, "Synthetic Firm", base, &out, &[], tools).unwrap();
        for label in [
            "document properties",
            "incremental revisions",
            "attachments",
            "JavaScript",
            "XMP metadata",
            "annotations and comments",
        ] {
            assert!(reported.removed.contains(label), "{label}");
        }
        let cleaned = inspect(&out).unwrap();
        assert_eq!(cleaned.pages, 1);
        assert_eq!(cleaned.removed, BTreeSet::from(["document properties"]));
        assert_eq!(std::fs::read(&input).unwrap(), original);
        assert!(rewrite(
            &input,
            &expected,
            "Another Firm",
            base,
            &base.join("wrong.pdf"),
            &[],
            tools
        )
        .is_err());
        assert_clean_distribution_graph(&out);
        fixture(&input, "DRAFT");
        assert!(rewrite(
            &input,
            &expected,
            "Synthetic Firm",
            base,
            &base.join("draft.pdf"),
            &[],
            tools
        )
        .is_err());
        assert!(!base.join("draft.pdf").exists());
    }

    /// The installed Poppler and Tesseract tools; `None` when one is missing.
    fn installed_poppler(dir: &Path) -> Option<PathBuf> {
        let tools = dir.join("installed");
        std::fs::create_dir_all(&tools).unwrap();
        let search = std::env::var_os("PATH")?;
        let installed = |program: &str| {
            std::env::split_paths(&search)
                .map(|dir| dir.join(program))
                .find(|path| path.is_file())
        };
        for program in ["pdftoppm", "pdftotext", "pdfinfo", "tesseract"] {
            std::os::unix::fs::symlink(installed(program)?, tools.join(program)).unwrap();
        }
        Some(tools)
    }

    /// Poppler and Tesseract stand-ins: every page renders as one PNG fixture,
    /// `pdftotext` prints `text`, Tesseract reads `ocr`, and `pdfinfo` reports `size`.
    fn fake_tools(dir: &Path, text: &str, ocr: &str, size: &str) -> PathBuf {
        use crate::media_transcribe::tests::fake_tool;
        let tools = dir.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        let png = tools.join("page.png");
        RgbImage::from_fn(120, 150, |x, y| {
            image::Rgb([
                u8::try_from(x % 251).unwrap(),
                u8::try_from(y % 251).unwrap(),
                9,
            ])
        })
        .save(&png)
        .unwrap();
        fake_tool(
            &tools,
            "pdftoppm",
            &format!(
                r#"for last; do :; done; cp '{}' "$last.png""#,
                png.display()
            ),
        );
        fake_tool(&tools, "pdftotext", &format!("printf '%s' '{text}'"));
        fake_tool(&tools, "tesseract", &format!("printf '%s' '{ocr}'"));
        fake_tool(&tools, "pdfinfo", &format!("printf '%s' '{size}'"));
        tools
    }

    const LETTER: &str = "Page    1 size: 612 x 792 pts (letter)\n";

    fn rewritten(tools: &Path, name: &str, base: &Path) -> Result<Report> {
        let input = base.join("source.pdf");
        let proof = base.join("proof.pdf");
        fixture(&input, "Original synthetic letter.");
        fixture(&proof, "Letterhead template.");
        rewrite(
            &input,
            &proof,
            "Synthetic Firm",
            base,
            &base.join(name),
            &[],
            tools,
        )
    }

    /// Only the first page wears the letterhead; every later page is still
    /// read for a draft mark and becomes its own image.
    #[test]
    fn a_later_page_needs_no_letterhead() {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path();
        let size = "Page 1 size: 612 x 792 pts\nPage 2 size: 612 x 792 pts\n";
        let tools = fake_tools(base, "Letter text", "SYNTHETIC FIRM\nLetter text", size);
        let (input, proof) = (base.join("source.pdf"), base.join("proof.pdf"));
        fixture(&proof, "Letterhead template.");
        let mut two = fixture(&input, "Original synthetic letter.");
        let first = two.get_pages()[&1];
        let pages = two.get_dictionary(first).unwrap();
        let pages = pages.get(b"Parent").unwrap().as_reference().unwrap();
        let second = two.add_object(two.get_object(first).unwrap().clone());
        let tree = two.get_dictionary_mut(pages).unwrap();
        tree.set("Count", 2);
        tree.set(
            "Kids",
            vec![Object::Reference(first), Object::Reference(second)],
        );
        two.save(&input).unwrap();
        let out = base.join("out.pdf");
        let report = rewrite(&input, &proof, "Synthetic Firm", base, &out, &[], &tools).unwrap();
        assert_eq!(report.pages, 2);
    }

    #[test]
    fn a_rendered_copy_carries_one_image_page_per_source_page() {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path();
        let tools = fake_tools(base, "Letter text", "SYNTHETIC FIRM\nLetter text", LETTER);
        let report = rewritten(&tools, "out.pdf", base).unwrap();
        assert_eq!(report.pages, 1);
        let out = base.join("out.pdf");
        assert_eq!(
            report.output_sha,
            model::documents::sha256_hex(&std::fs::read(&out).unwrap())
        );
        let built = Document::load(&out).unwrap();
        let page = built.get_pages()[&1];
        let media = built
            .get_dictionary(page)
            .unwrap()
            .get(b"MediaBox")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_float().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(media, [0.0, 0.0, 612.0, 792.0]);
        assert_clean_distribution_graph(&out);
        assert!(
            format!("{:#}", rewritten(&tools, "out.pdf", base).err().unwrap())
                .contains("without replacing")
        );
    }

    #[test]
    fn drafts_unreadable_letterheads_and_odd_geometry_publish_nothing() {
        for (text, ocr, size, expected) in [
            ("Draft – v2", "Synthetic Firm", LETTER, "draft mark"),
            ("Letter", "Synthetic Firm DRAFT", LETTER, "draft mark"),
            (
                "Letter",
                "Another Firm",
                LETTER,
                "Brand name could not be read",
            ),
            ("Letter", "  ", LETTER, "no text recognized"),
            (
                "Letter",
                "Synthetic Firm",
                "Pages: 1\n",
                "read source page dimensions",
            ),
            (
                "Letter",
                "Synthetic Firm",
                "Page    1 size: 0 x 792 pts\n",
                "unsupported PDF page dimension",
            ),
            (
                "Letter",
                "Synthetic Firm",
                "Page    1 size: 612 by 792 pts\n",
                "invalid PDF page-size report",
            ),
            (
                "Letter",
                "Synthetic Firm",
                "Page    1 size: 612 x 9000 pts\n",
                "unsupported PDF page dimension",
            ),
            (
                "Letter",
                "Synthetic Firm",
                "Page    1 size: 612 x\n",
                "missing page height",
            ),
        ] {
            let scratch = tempfile::tempdir().unwrap();
            let base = scratch.path();
            let tools = fake_tools(base, text, ocr, size);
            let error = format!("{:#}", rewritten(&tools, "out.pdf", base).err().unwrap());
            assert!(error.contains(expected), "{expected}: {error}");
            assert!(!base.join("out.pdf").exists());
        }
    }

    #[test]
    fn a_tool_that_writes_to_stderr_counts_as_a_failure() {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path();
        let tools = fake_tools(base, "Letter", "Synthetic Firm", LETTER);
        crate::media_transcribe::tests::fake_tool(&tools, "pdfinfo", "echo warning >&2");
        let error = rewritten(&tools, "out.pdf", base)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("geometry check reported"), "{error}");
    }

    /// Each missing tool stops the copy at the step that needs it.
    #[test]
    fn a_missing_tool_names_the_step_it_stops() {
        for (tool, step) in [
            ("pdftoppm", "run local Poppler page rendering"),
            ("pdftotext", "run local Poppler draft-text extraction"),
            ("tesseract", "run "),
            ("pdfinfo", "run "),
        ] {
            let scratch = tempfile::tempdir().unwrap();
            let base = scratch.path();
            let tools = fake_tools(base, "Letter", "Synthetic Firm", LETTER);
            std::fs::remove_file(tools.join(tool)).unwrap();
            let error = format!("{:#}", rewritten(&tools, "out.pdf", base).err().unwrap());
            assert!(error.contains(step), "{tool}: {error}");
            assert!(!base.join("out.pdf").exists());
        }
    }

    #[test]
    fn a_first_page_that_differs_from_the_letterhead_is_refused() {
        let scratch = tempfile::tempdir().unwrap();
        let tools = fake_tools(scratch.path(), "Letter", "Synthetic Firm", LETTER);
        let page = RgbImage::new(10, 10);
        let error = verify_letterhead(
            &tools,
            &page,
            &RgbImage::new(10, 20),
            "Firm",
            scratch.path(),
        )
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("dimensions"), "{error}");
        let mut other = RgbImage::new(10, 10);
        other.put_pixel(0, 0, image::Rgb([255, 0, 0]));
        let error = verify_letterhead(&tools, &page, &other, "Firm", scratch.path())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("header differs"), "{error}");
    }

    #[test]
    fn dynamic_forms_layers_and_external_streams_refuse_and_extras_are_reported() {
        let pdf = Document::new();
        let mut report = Report::default();
        for (object, expected) in [
            (
                Object::Dictionary(dictionary! { "XFA" => Dictionary::new() }),
                "dynamic form",
            ),
            (
                Object::Dictionary(dictionary! { "Type" => "OCG" }),
                "optional layers",
            ),
            (
                Object::Array(vec![Object::Dictionary(dictionary! { "OC" => 1 })]),
                "optional layers",
            ),
            (
                Object::Stream(Stream::new(dictionary! { "F" => "outside.bin" }, vec![])),
                "external PDF stream",
            ),
        ] {
            let error = inspect_object(&pdf, &object, &mut report)
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains(expected), "{error}");
        }
        inspect_object(
            &pdf,
            &Object::Dictionary(dictionary! { "Thumb" => 1, "JS" => "app.alert(1)" }),
            &mut report,
        )
        .unwrap();
        assert_eq!(report.removed, BTreeSet::from(["JavaScript", "thumbnails"]));
    }

    #[test]
    fn only_a_new_pdf_outside_the_checkout_or_under_documents_is_a_valid_output() {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().canonicalize().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let refuse = |out: &Path| format!("{:#}", output_path(&root_path, out).err().unwrap());
        assert!(refuse(&outside.path().join("copy.txt")).contains(".pdf extension"));
        assert!(refuse(&outside.path().join("missing/copy.pdf")).contains("output directory"));
        assert!(refuse(&root_path.join("copy.pdf")).contains("git-ignored documents/"));
        // `documents/` in a checkout without the ignore rule holds no copy.
        std::fs::create_dir(root_path.join("documents")).unwrap();
        assert!(output_path(&root_path, &root_path.join("documents/copy.pdf")).is_err());
        let fresh = outside.path().join("copy.pdf");
        assert_eq!(
            output_path(&root_path, &fresh).unwrap(),
            outside.path().canonicalize().unwrap().join("copy.pdf")
        );
        std::fs::write(&fresh, b"%PDF-1.5").unwrap();
        assert!(refuse(&fresh).contains("new output path"));
    }

    #[test]
    fn only_a_regular_pdf_file_is_read() {
        let scratch = tempfile::tempdir().unwrap();
        let text = scratch.path().join("note.pdf");
        std::fs::write(&text, b"plain text").unwrap();
        assert!(read_pdf(&text)
            .err()
            .unwrap()
            .to_string()
            .contains("unsupported PDF"));
        assert!(read_pdf(scratch.path())
            .err()
            .unwrap()
            .to_string()
            .contains("regular local PDF"));
        let pages = scratch.path().join("empty.pdf");
        let mut pdf = Document::with_version("1.5");
        let tree = pdf.add_object(
            dictionary! { "Type" => "Pages", "Count" => 0, "Kids" => Vec::<Object>::new() },
        );
        let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
        pdf.trailer.set("Root", catalog);
        pdf.save(&pages).unwrap();
        assert!(inspect(&pages)
            .err()
            .unwrap()
            .to_string()
            .contains("1 to 100 pages"));
    }

    #[test]
    fn only_a_matching_source_and_valid_regions_produce_an_irreversibly_masked_copy() {
        use serde_json::json;

        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path().canonicalize().unwrap();
        let checkout = base.join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        std::fs::write(
            checkout.join("navigator.yaml"),
            "project:\n  name: sample-matter\n  host: www.neonlaw.com\n  brand: neon\n",
        )
        .unwrap();
        let source = base.join("source.pdf");
        let proof = base.join("proof.pdf");
        fixture(&source, "Synthetic text inside the selected region.");
        fixture(&proof, "Letterhead template.");
        let original = std::fs::read(&source).unwrap();
        let source_sha = model::documents::sha256_hex(&original);
        let firm = crate::rendering_letterhead::for_project(Some("neon"), Some("www.neonlaw.com"))
            .unwrap()
            .name;
        let tools = fake_tools(
            &base,
            "Synthetic text",
            &format!("{firm} Synthetic text"),
            LETTER,
        );
        let out = base.join("copy.pdf");
        let region_file = base.join("regions.json");
        let region = json!({ "page": 1, "left": 2501, "top": 4001, "right": 4499, "bottom": 4999 });
        let run = |digest: &str, regions: serde_json::Value, tools: &Path| {
            std::fs::write(
                &region_file,
                json!({ "source_sha256": digest, "regions": regions }).to_string(),
            )
            .unwrap();
            sanitize_in(
                checkout.clone(),
                "sample-matter",
                &source,
                &out,
                &proof,
                Some(&region_file),
                tools,
            )
        };
        let refuses = |attempt: Result<DistributionCopy>, expected: &str| {
            let error = attempt.err().unwrap();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
            assert!(!out.exists());
            assert_eq!(std::fs::read(&source).unwrap(), original);
        };
        refuses(
            run("stale", json!([region]), &tools),
            "different source PDF",
        );
        refuses(
            run(&source_sha, json!([]), &tools),
            "provide a redaction region",
        );
        for (field, value, expected) in [
            ("page", 2, "outside the source"),
            ("right", 10_001, "invalid page-crop coordinates"),
            ("top", 1_999, "overlaps the approved"),
        ] {
            let mut rejected = region.clone();
            rejected[field] = json!(value);
            refuses(run(&source_sha, json!([rejected]), &tools), expected);
        }
        let odd = fake_tools(
            &base.join("odd"),
            "Synthetic text",
            &format!("{firm} Synthetic text"),
            "Page    1 size: 6001 x 792 pts\n",
        );
        refuses(
            run(&source_sha, json!([region]), &odd),
            "unsupported PDF page dimension",
        );
        run(&source_sha, json!([region]), &tools).unwrap();
        assert_eq!(std::fs::read(&source).unwrap(), original);
        let built = Document::load(&out).unwrap();
        let stream = built
            .objects
            .values()
            .filter_map(|object| object.as_stream().ok())
            .find(|stream| {
                stream.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image")
            })
            .unwrap();
        let raster = RgbImage::from_raw(120, 150, stream.decompressed_content().unwrap()).unwrap();
        for (x, y, actual) in raster.enumerate_pixels() {
            let expected = if (30..54).contains(&x) && (60..75).contains(&y) {
                [0, 0, 0]
            } else {
                [u8::try_from(x).unwrap(), u8::try_from(y).unwrap(), 9]
            };
            assert_eq!(actual.0, expected, "pixel ({x}, {y})");
        }
        assert_clean_distribution_graph(&out);
    }

    #[test]
    fn a_checkout_sanitizes_only_its_own_branded_project() {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path().canonicalize().unwrap();
        let checkout = base.join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        let source = base.join("source.pdf");
        let proof = base.join("proof.pdf");
        let mut scripted = fixture(&source, "Original synthetic letter.");
        scripted.add_object(dictionary! { "Thumb" => 1, "JS" => "app.alert(1)" });
        scripted.save(&source).unwrap();
        fixture(&proof, "Letterhead template.");
        let firm = crate::rendering_letterhead::for_project(Some("neon"), Some("www.neonlaw.com"))
            .unwrap()
            .name;
        let tools = fake_tools(&base, "Letter text", &format!("{firm} Letter text"), LETTER);
        let out = base.join("copy.pdf");
        let attempt = |manifest: Option<&str>| {
            if let Some(manifest) = manifest {
                std::fs::write(checkout.join("navigator.yaml"), manifest).unwrap();
            }
            sanitize_in(
                checkout.clone(),
                "sample-matter",
                &source,
                &out,
                &proof,
                None,
                &tools,
            )
        };
        let refusal = |manifest: Option<&str>| format!("{:#}", attempt(manifest).err().unwrap());
        assert!(refusal(None).contains("run from a Project checkout"));
        assert!(refusal(Some(
            "project:\n  name: other-matter\n  host: www.neonlaw.com\n  brand: neon\n"
        ))
        .contains("differs from the checkout"));
        assert!(refusal(Some(
            "project:\n  name: sample-matter\n  host: www.neonlaw.com\n"
        ))
        .contains("declare project.brand"));
        assert!(!out.exists());
        let copy = attempt(Some(
            "project:\n  name: sample-matter\n  host: www.neonlaw.com\n  brand: neon\n",
        ))
        .unwrap();
        assert_eq!(copy.root, checkout);
        assert_eq!(copy.host, "www.neonlaw.com");
        assert_eq!(copy.path, out);
        assert_eq!(
            copy.source_sha,
            model::documents::sha256_hex(&std::fs::read(&source).unwrap())
        );
        assert_eq!(
            copy.output_sha,
            model::documents::sha256_hex(&std::fs::read(&out).unwrap())
        );
        assert_ne!(copy.source_sha, copy.output_sha);
        assert_clean_distribution_graph(&out);
    }

    #[tokio::test]
    async fn a_refused_distribution_copy_exits_with_status_two_and_writes_nothing() {
        let scratch = tempfile::tempdir().unwrap();
        let out = scratch.path().join("copy.pdf");
        let code = run(
            "sample-matter".into(),
            scratch.path().join("missing.pdf"),
            out.clone(),
            scratch.path().join("letterhead.pdf"),
            None,
            true,
        )
        .await;
        assert_eq!(code, ExitCode::from(2));
        assert!(!out.exists());
    }

    fn assert_clean_distribution_graph(out: &Path) {
        let built = Document::load(out).unwrap();
        assert!(!built.trailer.has(b"Prev"));
        let info = built.trailer.get(b"Info").unwrap().as_reference().unwrap();
        let info = built.get_dictionary(info).unwrap();
        assert_eq!(info.len(), 1);
        assert_eq!(
            info.get(b"Title").unwrap().as_str().unwrap(),
            b"Correspondence"
        );
        assert!(!std::fs::read(out)
            .unwrap()
            .windows("synthetic metadata".len())
            .any(|bytes| bytes == b"synthetic metadata"));
        assert!(built.objects.values().all(|obj| {
            obj.as_dict().is_err()
                || obj
                    .as_dict()
                    .is_ok_and(|dict| !dict.has(b"Annots") && !dict.has(b"Names"))
        }));
    }

    /// The command saves the copy with the tools on the path; recording needs
    /// the Project's own site, and refuses an identity that holds other bytes.
    #[tokio::test]
    async fn the_command_saves_a_copy_and_records_it_only_under_a_free_identity() {
        use crate::projects::test_login::{answer, site};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_command_saves_a_copy_and_records_it_only_under_a_free_identity"
        )) {
            return;
        }
        let project = uuid::Uuid::now_v7();
        let (server, _login) = site(serde_json::json!([
            {"id": project, "code": "sample-matter"}
        ]))
        .await;
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path().canonicalize().unwrap();
        let checkout = base.join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        let brand = views::brand::BrandKey::Neon.as_str();
        std::fs::write(
            checkout.join("navigator.yaml"),
            format!("project:\n  name: sample-matter\n  host: www.neonlaw.com\n  brand: {brand}\n"),
        )
        .unwrap();
        let source = base.join("source.pdf");
        let proof = base.join("proof.pdf");
        fixture(&source, "Original synthetic letter.");
        fixture(&proof, "Letterhead template.");
        let firm = crate::rendering_letterhead::for_project(Some(brand), Some("www.neonlaw.com"))
            .unwrap()
            .name;
        let tools = fake_tools(&base, "Letter text", &format!("{firm} Letter text"), LETTER);
        let system = std::env::var_os("PATH").unwrap();
        let path = std::iter::once(tools).chain(std::env::split_paths(&system));
        std::env::set_var("PATH", std::env::join_paths(path).unwrap());
        std::env::set_current_dir(&checkout).unwrap();
        let sanitize = |name: &str, record: bool| {
            run(
                "sample-matter".into(),
                source.clone(),
                base.join(name),
                proof.clone(),
                None,
                record,
            )
        };
        assert_eq!(sanitize("copy.pdf", false).await, ExitCode::SUCCESS);
        let copied = std::fs::read(base.join("copy.pdf")).unwrap();
        let source_sha = model::documents::sha256_hex(&std::fs::read(&source).unwrap());
        let copy = DistributionCopy {
            root: checkout.clone(),
            host: server.uri(),
            path: base.join("copy.pdf"),
            output_sha: model::documents::sha256_hex(&copied),
            source_sha,
        };
        let slug = format!(
            "Correspondence (Served)/Distribution Copies/{}_distribution-copy-{}-{}.pdf",
            chrono::Utc::now().format("%Y.%m.%d"),
            copy.source_sha,
            copy.output_sha
        );
        let door = format!("/app/api/projects/{project}/documents");
        for (sha, visibility) in [
            (copy.output_sha.clone(), "client"),
            ("0".repeat(64), "internal"),
        ] {
            server.reset().await;
            let projects = serde_json::json!([{"id": project, "code": "sample-matter"}]);
            answer(&server, "GET", "/app/api/projects", 200, projects).await;
            let held = serde_json::json!([{
                "id": uuid::Uuid::now_v7(), "slug": slug, "filename": "copy.pdf",
                "kind": "letter", "visibility": visibility, "byte_size": 1,
                "sha256_hex": sha, "inserted_at": "2026-12-01T00:00:00Z"
            }]);
            answer(&server, "GET", &door, 200, held).await;
            let recorded = record_copy("sample-matter", &copy).await;
            let error = format!("{:#}", recorded.unwrap_err());
            assert!(error.contains("already holds a different document"));
        }
        assert_eq!(sanitize("other.pdf", true).await, ExitCode::from(2));
        assert!(base.join("other.pdf").is_file());
    }
}
