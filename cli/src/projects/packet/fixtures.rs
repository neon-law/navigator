//! Synthetic packets for the packet tests: PDFs with text at known places,
//! Word drafts, and the LAW-696 acceptance packet.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

/// A PDF built page by page, each line at `(x, top)` points from the
/// top-left of a US Letter page.
#[derive(Default)]
pub struct Pdf {
    pages: Vec<Vec<(f64, f64, String)>>,
    colour: bool,
    image_dpi: Option<u32>,
}

impl Pdf {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn page(mut self, lines: &[(f64, f64, &str)]) -> Self {
        self.pages.push(
            lines
                .iter()
                .map(|(x, top, text)| (*x, *top, (*text).to_string()))
                .collect(),
        );
        self
    }

    /// Paint page 1's text red.
    pub fn colour(mut self) -> Self {
        self.colour = true;
        self
    }

    /// Place a grey image on page 1 at `dpi`.
    pub fn image(mut self, dpi: u32) -> Self {
        self.image_dpi = Some(dpi);
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        use lopdf::{dictionary, Document, Object, Stream};
        let mut document = Document::with_version("1.5");
        let tree = document.new_object_id();
        let font = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica"
        });
        let image = self.image_dpi.map(|dpi| {
            let width = i64::from(dpi) * 2;
            document.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject", "Subtype" => "Image", "Width" => width, "Height" => 1,
                    "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8
                },
                vec![0; usize::try_from(width).unwrap()],
            ))
        });
        let mut kids = Vec::new();
        for (index, lines) in self.pages.iter().enumerate() {
            let mut content = String::new();
            if index == 0 && self.colour {
                content.push_str("1 0 0 rg\n");
            }
            for (x, top, text) in lines {
                let escaped = text
                    .replace('\\', "\\\\")
                    .replace('(', "\\(")
                    .replace(')', "\\)");
                let baseline = 792.0 - top;
                let _ = writeln!(content, "BT /F1 11 Tf {x} {baseline} Td ({escaped}) Tj ET");
            }
            let mut resources = dictionary! { "Font" => dictionary! { "F1" => font } };
            if let (0, Some(image)) = (index, image) {
                content.push_str("q 144 0 0 2 72 72 cm /Im1 Do Q\n");
                resources.set("XObject", dictionary! { "Im1" => image });
            }
            let stream = document.add_object(Stream::new(dictionary! {}, content.into_bytes()));
            kids.push(document.add_object(dictionary! {
                "Type" => "Page", "Parent" => tree,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Resources" => resources,
                "Contents" => stream
            }));
        }
        document.objects.insert(
            tree,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids.iter().copied().map(Object::Reference).collect::<Vec<_>>(),
                "Count" => i64::try_from(kids.len()).unwrap()
            }),
        );
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
        document.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    pub fn write(&self, path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, self.bytes()).unwrap();
    }
}

/// A Word document of one paragraph per line.
pub fn docx(paragraphs: &[&str]) -> Vec<u8> {
    let mut body = String::new();
    for text in paragraphs {
        body.push_str("<w:p><w:r><w:t xml:space=\"preserve\">");
        body.push_str(text);
        body.push_str("</w:t></w:r></w:p>");
    }
    let document = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
    );
    let mut bytes = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut bytes);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("[Content_Types].xml", options).unwrap();
    zip.write_all(b"<Types/>").unwrap();
    zip.start_file("word/document.xml", options).unwrap();
    zip.write_all(document.as_bytes()).unwrap();
    zip.finish().unwrap();
    bytes.into_inner()
}

/// The lines a synthetic paper's Word source and PDF both carry.
pub fn paper_lines(title: &str, case: &str, signed: bool) -> Vec<String> {
    let mut lines = vec![
        "SUPERIOR COURT OF THE STATE".to_string(),
        format!("Case No. {case}"),
        title.to_uppercase(),
        "The facts are stated here.".to_string(),
    ];
    if signed {
        lines.push("s/ Pat Sample".to_string());
    }
    lines
}

/// A one-page PDF of `lines`, one line every 24 points down the page.
pub fn paper_pdf(lines: &[String]) -> Pdf {
    let placed: Vec<(f64, f64, &str)> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            (
                72.0,
                72.0 + 24.0 * f64::from(u32::try_from(index).unwrap()),
                line.as_str(),
            )
        })
        .collect();
    Pdf::new().page(&placed)
}

/// The LAW-696 acceptance packet: two papers in `File-Ready/`, three in
/// `Pre-Filing/` with an empty case number and one unsigned, a lock file in
/// `Drafts/` beside their Word sources, and a manifest naming two
/// recipients, one of them at two addresses.
pub fn packet() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let ready = [
        ("2026.12.01_notice-of-appearance", "Notice of Appearance"),
        (
            "2026.12.01_declaration-of-counsel",
            "Declaration of Counsel",
        ),
    ];
    for (name, title) in ready {
        paper_pdf(&paper_lines(title, "00-0-00000-00", true))
            .write(&root.join(format!("File-Ready/{name}.pdf")));
    }
    let pre = [
        ("2026.12.09_motion-to-modify", "Motion to Modify", true),
        (
            "2026.12.09_declaration-of-petitioner",
            "Declaration of Petitioner",
            false,
        ),
        ("2026.12.09_order-on-motion", "Order on Motion", false),
    ];
    for (name, title, signed) in pre {
        let lines = paper_lines(title, "__________", signed);
        paper_pdf(&lines).write(&root.join(format!("Pre-Filing/{name}.pdf")));
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        std::fs::create_dir_all(root.join("Drafts")).unwrap();
        std::fs::write(
            root.join(format!("Drafts/{name}-draft-v.1.docx")),
            docx(&refs),
        )
        .unwrap();
    }
    std::fs::write(
        root.join("Drafts/~$26.12.09_motion-to-modify-draft-v.1.docx"),
        b"lock",
    )
    .unwrap();
    std::fs::write(
        root.join(super::MANIFEST),
        "recipients:\n\
         \x20 - name: Opposing Counsel\n\
         \x20   role: opposing_counsel\n\
         \x20   counsel_for: Respondent\n\
         \x20   method: e_service\n\
         \x20   address: counsel@example.com\n\
         \x20 - name: Opposing Counsel\n\
         \x20   role: opposing_counsel\n\
         \x20   method: mail\n\
         \x20   address: 100 Sample Street, Sampleton\n\
         \x20 - name: Guardian ad Litem\n\
         \x20   role: guardian_ad_litem\n\
         \x20   method: mail\n\
         \x20   address: 200 Example Avenue, Sampleton\n\
         declarant:\n\
         \x20 name: Pat Sample\n\
         \x20 business_address: 300 Sample Road, Sampleton\n\
         \x20 executed_at: Sampleton\n",
    )
    .unwrap();
    dir
}
