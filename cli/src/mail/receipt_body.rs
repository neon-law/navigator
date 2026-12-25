//! Render an email body as a Receipt Document using a fresh local browser profile.

use std::{borrow::Cow, collections::HashMap, path::Path, time::Duration};

use anyhow::{ensure, Context, Result};
use base64::Engine as _;
use model::{
    document_pointers::DocumentPointer,
    documents::{Evidence, ReceiptMetadata},
};

use super::ParsedEmlFile;
use crate::remote::{DocumentClient, DocumentExecution};

#[derive(Default)]
pub(super) enum Request<'a> {
    #[default]
    Skip,
    File(Option<&'a ReceiptMetadata>),
}

pub(super) async fn file(
    client: &DocumentClient,
    parsed: &ParsedEmlFile,
    raw: &[u8],
    source_slug: &str,
    metadata: Option<&ReceiptMetadata>,
    evidence: &Evidence,
    mut provenance: serde_json::Value,
) -> Result<(String, DocumentPointer)> {
    let (directory, _) = source_slug
        .rsplit_once('/')
        .context("missing mail directory")?;
    let filename = format!("{}_email-body.pdf", parsed.dated_at.format("%Y.%m.%d"));
    let slug = format!("{directory}/receipt/{filename}");
    // The original message is immutable. Reuse its rendered bytes when updating details.
    let bytes = match client
        .list_documents()
        .await?
        .into_iter()
        .find(|row| row.slug.as_deref() == Some(slug.as_str()))
    {
        Some(row) => client.download_revision(row.id).await?,
        None => render(&print_html(raw)?).await?,
    };
    provenance["attachment"] = serde_json::Value::Bool(true);
    let pointer = client
        .upload_bytes_with_details(
            &filename,
            &bytes,
            "receipt",
            Some("internal"),
            None,
            Some("application/pdf"),
            Some(&slug),
            None,
            None,
            None,
            &DocumentExecution {
                receipt: metadata.cloned(),
                evidence: Some(evidence.clone()),
                ..DocumentExecution::default()
            },
            Some(provenance),
        )
        .await?;
    println!(
        "Filed Receipt Document {}",
        pointer.current_version.asset_id
    );
    Ok((slug, pointer))
}

/// An emailed receipt as a PDF anyone can open: its body as the mail client shows it.
pub(crate) async fn email_pdf(raw: &[u8]) -> Result<Vec<u8>> {
    render(&print_html(raw)?).await
}

/// A photographed or scanned receipt (PNG, JPEG, GIF or WebP) as a one-page PDF.
pub(crate) async fn image_pdf(bytes: &[u8], image_type: &str) -> Result<Vec<u8>> {
    let image = base64::engine::general_purpose::STANDARD.encode(bytes);
    render(&page(&format!(
        r#"<img alt="Receipt" src="data:image/{image_type};base64,{image}">"#
    )))
    .await
}

fn print_html(raw: &[u8]) -> Result<String> {
    let message = mail_parser::MessageParser::default()
        .parse(raw)
        .context("invalid receipt email")?;
    // A plain-text receipt prints as its text.
    let Some(body) = message.body_html(0).filter(|body| !body.trim().is_empty()) else {
        let text = message
            .body_text(0)
            .filter(|body| !body.trim().is_empty())
            .context("the email has no receipt body to print")?;
        return Ok(page(&format!("<pre>{}</pre>", ammonia::clean_text(&text))));
    };
    let images: HashMap<_, _> = message
        .parts()
        .filter_map(|part| {
            let id = part.content_id()?.to_owned();
            let mime = part.content_type()?;
            let image_type = mime.subtype()?;
            (mime.ctype() == "image" && matches!(image_type, "png" | "jpeg" | "gif" | "webp")).then(
                || {
                    (
                        id,
                        format!(
                            "data:image/{image_type};base64,{}",
                            base64::engine::general_purpose::STANDARD.encode(part.decoded())
                        ),
                    )
                },
            )
        })
        .collect();
    // Rebuild a passive document. Only raster images carried in this MIME message can load.
    let body = ammonia::Builder::default()
        .url_schemes(["cid", "data"].into_iter().collect())
        .attribute_filter(move |element, attribute, value| {
            if attribute == "src" {
                return (element == "img")
                    .then_some(value)
                    .and_then(|value| value.strip_prefix("cid:"))
                    .and_then(|id| images.get(id))
                    .map(|image| Cow::Owned(image.clone()));
            }
            if attribute == "href" {
                return None;
            }
            Some(Cow::Borrowed(value))
        })
        .clean(&body)
        .to_string();
    ensure!(
        !body.trim().is_empty(),
        "the email has no receipt body to print"
    );

    Ok(page(&body))
}

/// A passive page for printing: no scripts, no network, only inline images.
fn page(body: &str) -> String {
    format!(
        r#"<!doctype html><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'">
<title>Email receipt</title>
<style>
@page {{ margin: 14mm }}
body {{ font: 11pt sans-serif; overflow-wrap: anywhere }}
table {{ max-width: 100%; overflow-wrap: anywhere }}
td, th {{ padding: 2px 4px }}
img {{ max-width: 100%; max-height: 225mm; object-fit: contain }}
pre {{ white-space: pre-wrap }}
</style>
<body>{body}</body>"#
    )
}

async fn render(html: &str) -> Result<Vec<u8>> {
    let chrome = chrome(std::env::var_os("CHROME_BINARY"), cfg!(target_os = "macos"));
    print_pdf(&chrome, html).await
}

/// The browser named by the operator, or the platform's usual one.
fn chrome(named: Option<std::ffi::OsString>, macos: bool) -> std::ffi::OsString {
    let usual = if macos {
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
    } else {
        "chromium"
    };
    named.unwrap_or_else(|| usual.into())
}

/// Print `html` to a normalized PDF with the Chrome or Chromium at `chrome`.
async fn print_pdf(chrome: &std::ffi::OsStr, html: &str) -> Result<Vec<u8>> {
    let profile = tempfile::tempdir().context("create a private receipt rendering directory")?;
    let input = profile.path().join("receipt.html");
    let output = profile.path().join("receipt.pdf");
    std::fs::write(&input, html)?;
    let url = url::Url::from_file_path(input)
        .ok()
        .context("invalid receipt HTML path")?;
    let status = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(chrome)
            .arg("--headless")
            .arg("--no-first-run")
            .arg("--disable-background-networking")
            .arg("--disable-extensions")
            .arg("--no-pdf-header-footer")
            .arg(format!(
                "--user-data-dir={}",
                profile.path().join("chrome").display()
            ))
            .arg(format!("--print-to-pdf={}", output.display()))
            .arg(url.as_str())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await
    .context("receipt PDF rendering timed out")?
    .context("start Chrome or Chromium to render the receipt (set CHROME_BINARY if needed)")?;
    ensure!(status.success(), "Chrome could not render the receipt PDF");
    normalize_pdf(&output)
}

fn normalize_pdf(path: &Path) -> Result<Vec<u8>> {
    let mut document = lopdf::Document::load(path).context("read the rendered receipt PDF")?;
    document.trailer.remove(b"ID");
    if let Ok(info) = document
        .trailer
        .get(b"Info")
        .and_then(lopdf::Object::as_reference)
    {
        let info = document.get_dictionary_mut(info)?;
        info.remove(b"CreationDate");
        info.remove(b"ModDate");
    }
    let mut bytes = Vec::new();
    document.save_to(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML_RECEIPT: &[u8] = br#"From: vendor@example.test
To: lawyer@example.test
Date: Thu, 09 Oct 2025 00:03:00 +0100
Subject: Synthetic receipt
Message-ID: <receipt-1@example.test>
Content-Type: multipart/related; boundary=receipt

--receipt
Content-Type: text/html

<table><tr><td>Total <b>USD 10.00</b></td></tr></table>
<img src="cid:logo@example.test"><img src="https://example.test/pixel"><script>alert(1)</script>
--receipt
Content-Type: image/gif; name=logo.gif
Content-Disposition: inline
Content-ID: <logo@example.test>
Content-Transfer-Encoding: base64

R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7
--receipt--
"#;

    #[test]
    fn a_named_browser_wins_over_the_platforms_own() {
        for (named, macos, expected) in [
            (Some("/opt/chrome"), true, "/opt/chrome"),
            (None, false, "chromium"),
        ] {
            assert_eq!(chrome(named.map(Into::into), macos), expected);
        }
        assert!(chrome(None, true).to_str().unwrap().contains(".app/"));
    }

    /// With `CHROME_BINARY` set, that browser prints; without it, a stand-in does.
    #[tokio::test]
    async fn chrome_prints_a_readable_receipt_pdf() {
        let dir = tempfile::tempdir().unwrap();
        let printed = pdf::render("Total USD 10.00").unwrap();
        let stand_in = fake_chrome_printing(dir.path(), &printed);
        let chrome = &crate::media_transcribe::tests::named_tool(
            std::env::var_os("CHROME_BINARY"),
            &stand_in,
        );
        let html = print_html(HTML_RECEIPT).unwrap();
        let first = print_pdf(chrome, &html).await.unwrap();
        let second = print_pdf(chrome, &html).await.unwrap();
        assert_eq!(
            model::documents::sha256_hex(&first),
            model::documents::sha256_hex(&second)
        );
        let pdf = lopdf::Document::load_mem(&first).unwrap();
        assert!(pdf.extract_text(&[1]).unwrap().contains("USD 10.00"));
    }

    /// Chrome dates each print; a PDF without those dates is left as it is.
    #[test]
    fn a_pdf_without_an_information_dictionary_is_normalized() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("printed.pdf");
        let mut pdf = lopdf::Document::load_mem(&pdf::render("Paid").unwrap()).unwrap();
        pdf.trailer.remove(b"Info");
        pdf.save(&path).unwrap();
        let normalized = lopdf::Document::load_mem(&normalize_pdf(&path).unwrap()).unwrap();
        assert!(!normalized.trailer.has(b"Info"));
        assert_eq!(normalized.get_pages().len(), 1);
    }

    /// A Chrome stand-in that "prints" a PDF carrying volatile identifiers.
    fn fake_chrome(dir: &Path) -> std::path::PathBuf {
        use lopdf::{dictionary, Object};
        let mut pdf = lopdf::Document::with_version("1.5");
        let pages = pdf.add_object(
            dictionary! { "Type" => "Pages", "Count" => 0, "Kids" => Vec::<Object>::new() },
        );
        let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        let info = pdf.add_object(dictionary! {
            "Producer" => Object::string_literal("Skia/PDF"),
            "CreationDate" => Object::string_literal("D:20261208000000Z"),
            "ModDate" => Object::string_literal("D:20261208000001Z"),
        });
        pdf.trailer.set("Root", catalog);
        pdf.trailer.set("Info", info);
        pdf.trailer.set(
            "ID",
            vec![
                Object::string_literal("volatile"),
                Object::string_literal("volatile"),
            ],
        );
        let mut printed = Vec::new();
        pdf.save_to(&mut printed).unwrap();
        fake_chrome_printing(dir, &printed)
    }

    fn fake_chrome_printing(dir: &Path, pdf: &[u8]) -> std::path::PathBuf {
        let printed = dir.join("printed.pdf");
        std::fs::write(&printed, pdf).unwrap();
        crate::media_transcribe::tests::fake_tool(
            dir,
            "chrome",
            &format!(
                r#"for arg; do case "$arg" in --print-to-pdf=*) cp '{}' "${{arg#--print-to-pdf=}}" ;; esac; done"#,
                printed.display()
            ),
        )
    }

    #[tokio::test]
    async fn a_printed_receipt_drops_volatile_dates_and_identifiers() {
        let dir = tempfile::tempdir().unwrap();
        let chrome = fake_chrome(dir.path());
        let html = print_html(HTML_RECEIPT).unwrap();
        let first = print_pdf(chrome.as_os_str(), &html).await.unwrap();
        let pdf = lopdf::Document::load_mem(&first).unwrap();
        assert!(!pdf.trailer.has(b"ID"));
        let info = pdf.trailer.get(b"Info").unwrap().as_reference().unwrap();
        let info = pdf.get_dictionary(info).unwrap();
        assert!(info.has(b"Producer"));
        assert!(!info.has(b"CreationDate") && !info.has(b"ModDate"));
        assert_eq!(print_pdf(chrome.as_os_str(), &html).await.unwrap(), first);
    }

    #[tokio::test]
    async fn a_browser_that_fails_or_is_missing_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let failing = crate::media_transcribe::tests::fake_tool(dir.path(), "chrome", "exit 3");
        let error = print_pdf(failing.as_os_str(), "<p>x</p>")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("could not render"), "{error}");
        let silent = crate::media_transcribe::tests::fake_tool(dir.path(), "silent", "exit 0");
        let error = print_pdf(silent.as_os_str(), "<p>x</p>")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("read the rendered receipt PDF"), "{error}");
        let error = print_pdf(dir.path().join("absent").as_os_str(), "<p>x</p>")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("set CHROME_BINARY"), "{error}");
    }

    #[tokio::test]
    async fn refiling_reuses_the_rendered_body_and_records_receipt_details() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let project = uuid::Uuid::now_v7();
        let client = DocumentClient::for_check_tests(server.uri(), project);
        let parsed = super::super::parse_eml_for_filing(HTML_RECEIPT).unwrap();
        let slug = "Correspondence/2025.10.09_receipt/receipt/2025.10.09_email-body.pdf";
        let existing = uuid::Uuid::now_v7();
        let door = format!("/app/api/projects/{project}/documents");
        Mock::given(method("GET"))
            .and(path(&door))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                    "id": existing, "byte_size": 9, "sha256_hex": "00", "visibility": "internal",
                    "slug": slug, "inserted_at": "2026-12-01T00:00:00Z"
                }])),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/projects/acme/documents/{existing}/download"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"%PDF-body".to_vec()))
            .expect(1)
            .mount(&server)
            .await;
        let asset = uuid::Uuid::now_v7();
        Mock::given(method("POST"))
            .and(path(&door))
            .and(body_partial_json(serde_json::json!({
                "slug": slug, "kind": "receipt", "visibility": "internal",
                "mail_provenance": {"channel": "email", "attachment": true}
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "kind": "receipt", "visibility": "internal", "current_version": {
                    "version": 1, "asset_id": asset, "created_at": "2026-12-01T00:00:00Z",
                    "sha256": model::documents::sha256_hex(b"%PDF-body"), "size_bytes": 9
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let (filed, pointer) = file(
            &client,
            &parsed,
            HTML_RECEIPT,
            "Correspondence/2025.10.09_receipt/message.eml",
            None,
            &Evidence::default(),
            serde_json::json!({"channel": "email"}),
        )
        .await
        .unwrap();
        assert_eq!(filed, slug);
        assert_eq!(pointer.current_version.asset_id, asset);
        server.verify().await;
        assert!(file(
            &client,
            &parsed,
            HTML_RECEIPT,
            "message.eml",
            None,
            &Evidence::default(),
            serde_json::json!({}),
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("missing mail directory"));
    }

    #[test]
    fn the_receipt_prints_body_markup_and_embedded_logo_only() {
        let html = print_html(HTML_RECEIPT).unwrap();
        assert!(html.contains("<table>"));
        assert!(html.contains("USD 10.00"));
        assert!(html.contains("data:image/gif;base64,R0lGOD"));
        assert!(!html.contains("https://example.test"));
        assert!(!html.contains("alert("));
        assert!(super::super::parse_eml_for_filing(HTML_RECEIPT)
            .unwrap()
            .attachments
            .is_empty());
    }

    #[test]
    fn the_receipt_keeps_plain_attributes_and_drops_link_targets() {
        let raw = b"From: vendor@example.test\r\nSubject: Synthetic receipt\r\n\
Content-Type: text/html\r\n\r\n\
<p title=\"Paid\">Total <a href=\"https://example.test/pay\">USD 10.00</a></p>\r\n";
        let html = print_html(raw).unwrap();
        assert!(html.contains("title=\"Paid\""), "{html}");
        assert!(html.contains("USD 10.00"));
        assert!(!html.contains("example.test/pay"), "{html}");
    }

    #[test]
    fn a_plain_text_receipt_prints_as_escaped_text_and_an_empty_one_is_refused() {
        let plain = b"From: vendor@example.test\r\nSubject: Synthetic receipt\r\nContent-Type: text/plain\r\n\r\nTotal USD 10.00 <b>paid</b>\r\n";
        let html = print_html(plain).unwrap();
        assert!(html.contains("&lt;b&gt;paid"));
        assert!(!html.contains("<b>"));

        // A blank HTML alternative falls back to the text part, printed preformatted.
        let blank_html = b"From: vendor@example.test\r\nSubject: Synthetic receipt\r\nContent-Type: multipart/alternative; boundary=alt\r\n\r\n--alt\r\nContent-Type: text/plain\r\n\r\nTotal USD 10.00 <b>paid</b>\r\n--alt\r\nContent-Type: text/html\r\n\r\n   \r\n--alt--\r\n";
        let html = print_html(blank_html).unwrap();
        assert!(html.contains("<pre>Total"), "{html}");
        assert!(!html.contains("<b>"));

        let empty = b"From: vendor@example.test\r\nSubject: Synthetic receipt\r\nContent-Type: multipart/alternative; boundary=alt\r\n\r\n--alt\r\nContent-Type: text/plain\r\n\r\n  \r\n--alt\r\nContent-Type: text/html\r\n\r\n   \r\n--alt--\r\n";
        let scripted = b"From: vendor@example.test\r\nSubject: Synthetic receipt\r\nContent-Type: text/html\r\n\r\n<script>alert(1)</script>\r\n";
        for raw in [&empty[..], &scripted[..]] {
            assert_eq!(
                print_html(raw).unwrap_err().to_string(),
                "the email has no receipt body to print"
            );
        }
    }

    #[tokio::test]
    async fn a_receipt_that_chrome_cannot_print_is_refused() {
        std::env::set_var("CHROME_BINARY", "/usr/bin/false");
        assert!(email_pdf(HTML_RECEIPT)
            .await
            .unwrap_err()
            .to_string()
            .contains("could not render"));
        assert!(image_pdf(b"GIF89a", "gif")
            .await
            .unwrap_err()
            .to_string()
            .contains("could not render"));
        std::env::set_var("CHROME_BINARY", "/nonexistent/navigator-test-chrome");
        assert!(image_pdf(b"GIF89a", "gif")
            .await
            .unwrap_err()
            .to_string()
            .contains("CHROME_BINARY"));
        std::env::remove_var("CHROME_BINARY");
    }

    /// A printed receipt carries no link a reader could follow out of it.
    #[test]
    fn a_receipt_page_keeps_its_text_and_drops_its_links() {
        let raw = b"From: vendor@example.test\r\nContent-Type: text/html\r\n\r\n<a href=\"cid:logo\" title=\"Order\">Total due</a>";
        let page = print_html(raw).unwrap();
        assert!(page.contains("Total due"));
        assert!(page.contains("title=\"Order\""));
        assert!(!page.contains("href"));
    }
}
