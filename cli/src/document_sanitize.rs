//! Build a local distribution copy from rendered pages, without carrying the source PDF graph forward.
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};

use anyhow::{ensure, Context, Result};
use image::RgbImage;
use lopdf::{dictionary, Dictionary, Document, Object, Stream};

const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PAGES: usize = 100;
const MAX_PAGE_PIXELS: u32 = 4_000_000;

pub async fn run(
    project: String,
    file: PathBuf,
    out: PathBuf,
    letterhead: PathBuf,
    record: bool,
) -> ExitCode {
    let result = async {
        let worker_project = project.clone();
        let copy = tokio::task::spawn_blocking(move || {
            sanitize(&worker_project, &file, &out, &letterhead)
        })
        .await??;
        if record {
            let client = crate::remote::DocumentClient::connect(Some(&copy.host), &project).await?;
            file_copy(&client, &copy)
                .await
                .context("the local PDF was saved; document recording did not finish")?;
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

struct DistributionCopy {
    root: PathBuf,
    host: String,
    path: PathBuf,
    source_sha: String,
    output_sha: String,
}

fn sanitize(project: &str, file: &Path, out: &Path, letterhead: &Path) -> Result<DistributionCopy> {
    let root = std::env::current_dir()?;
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
            && head.asset_id == pointer.current_version.asset_id && head.sha256 == copy.output_sha),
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
        inspect_object(object, &mut report)?;
    }
    Ok(report)
}

fn inspect_object(object: &Object, report: &mut Report) -> Result<()> {
    match object {
        Object::Dictionary(dict) => inspect_dict(dict, report),
        Object::Stream(stream) => {
            ensure!(
                !stream.dict.has(b"F"),
                "an external PDF stream cannot be inspected safely"
            );
            inspect_dict(&stream.dict, report)
        }
        Object::Array(entries) => entries
            .iter()
            .try_for_each(|entry| inspect_object(entry, report)),
        _ => Ok(()),
    }
}

fn inspect_dict(dict: &Dictionary, report: &mut Report) -> Result<()> {
    let subtype = dict.get(b"Subtype").and_then(Object::as_name).ok();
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
        inspect_object(value, report)?;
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

fn rendered_page(source: &Path, scratch: &Path, page: usize) -> Result<RgbImage> {
    let prefix = scratch.join("page");
    run_local(
        Command::new("pdftoppm")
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

fn visible_text(image: &RgbImage, scratch: &Path, header_only: bool) -> Result<String> {
    let file = scratch.join("check.png");
    if header_only {
        image::imageops::crop_imm(image, 0, 0, image.width(), image.height() / 5)
            .to_image()
            .save(&file)?;
    } else {
        image.save(&file)?;
    }
    let result = Command::new("tesseract")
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
        !firm.is_empty() && normalized(&visible_text(first_page, scratch, true)?).contains(&firm),
        "the expected Project Brand name could not be read in the first-page letterhead"
    );
    Ok(())
}

fn draft_mark(text: &str) -> bool {
    text.to_ascii_lowercase()
        .split(|ch: char| !ch.is_ascii_alphabetic())
        .any(|word| word == "draft")
}

fn rewrite(
    source: &Path,
    proof: &Path,
    firm: &str,
    scratch: &Path,
    destination: &Path,
) -> Result<Report> {
    let mut report = inspect(source)?;
    inspect(proof).context("inspect approved letterhead reference")?;
    let expected = rendered_page(proof, scratch, 1)?;
    let mut pdf = Document::with_version("1.5");
    let pages = pdf.new_object_id();
    let mut children = Vec::with_capacity(report.pages);
    for number in 1..=report.pages {
        let image = rendered_page(source, scratch, number)?;
        let encoded = run_local(
            Command::new("pdftotext")
                .args(["-f", &number.to_string(), "-l", &number.to_string()])
                .arg(source)
                .arg("-"),
            "local Poppler draft-text extraction",
        )?;
        ensure!(
            !draft_mark(&String::from_utf8_lossy(&encoded.stdout))
                && !draft_mark(&visible_text(&image, scratch, false)?),
            "page {number} contains a draft mark; correct the source before sanitizing"
        );
        if number == 1 {
            verify_letterhead(&image, &expected, firm, scratch)?;
        }
        let (width, height) = page_size(source, number)?;
        children.push(Object::Reference(image_page(
            &mut pdf, pages, image, width, height,
        )?));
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

fn page_size(source: &Path, page: usize) -> Result<(f32, f32)> {
    let result = run_local(
        Command::new("pdfinfo")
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
        if ["pdftoppm", "pdftotext", "tesseract"]
            .iter()
            .any(|program| Command::new(program).arg("-v").output().is_err())
        {
            return;
        }
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path();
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
        let reported = rewrite(&input, &expected, "Synthetic Firm", base, &out).unwrap();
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
            &base.join("wrong.pdf")
        )
        .is_err());
        assert_clean_distribution_graph(&out);
        fixture(&input, "DRAFT");
        assert!(rewrite(
            &input,
            &expected,
            "Synthetic Firm",
            base,
            &base.join("draft.pdf")
        )
        .is_err());
        assert!(!base.join("draft.pdf").exists());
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
}
