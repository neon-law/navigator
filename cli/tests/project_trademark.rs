//! `navigator project trademark` drives the offline Trademark Application
//! rules through the real binary: exit codes, findings, and the fee quote.

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str;
use tempfile::TempDir;

const LICENSED: &str = r"
mark:
  text: EXAMPLEMARK
  type: standard_characters
owner:
  name: Example Holdings LLC
  entity_type: limited liability company
  jurisdiction: Nevada
classes:
  - number: 9
    basis: use_in_commerce
    identification: Downloadable mobile applications for booking wardrobe styling appointments
    first_use: 2025-01-15
    first_use_in_commerce: 2025-02-01
    specimens:
      - path: blobs/specimens/2026.11.30_app-listing.png.yaml
        kind: app_store
        url: https://apps.example.com/examplemark
        accessed_on: 2026-11-30
        platform_seller: Pat Example
license:
  kind: written_license
  pointer: blobs/2025.01.10_trademark-license.pdf.yaml
";

fn trademark(args: &[&str]) -> Command {
    static CACHE: std::sync::LazyLock<TempDir> = std::sync::LazyLock::new(|| {
        let dir = TempDir::new().unwrap();
        let export = write(
            &dir,
            "synthetic-id-manual.csv",
            concat!(
                "Term ID,Class,Description,Status\n",
                "009-9002,9,Downloadable mobile applications for {specify the function},A\n",
                "035-9002,35,Online retail store services featuring clothing,A\n",
                "045-9002,45,Rental of clothing,A\n",
            ),
        );
        Command::cargo_bin("navigator")
            .unwrap()
            .env("XDG_CACHE_HOME", dir.path())
            .args([
                "project",
                "trademark",
                "id-refresh",
                "--from",
                &export,
                "--version-date",
                "2026-11-28",
            ])
            .assert()
            .success();
        dir
    });
    let mut command = Command::cargo_bin("navigator").unwrap();
    command
        .env("NO_COLOR", "1")
        .env("XDG_CACHE_HOME", CACHE.path())
        .args(["project", "trademark"])
        .args(args);
    command
}

fn write(dir: &TempDir, name: &str, contents: &str) -> String {
    let path = dir.path().join(name);
    std::fs::write(&path, contents).unwrap();
    path.display().to_string()
}

#[test]
fn a_licensed_use_application_passes_and_quotes_the_firm_fee_separately() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "examplemark.yaml", LICENSED);
    trademark(&[
        "check",
        &path,
        "--as-of",
        "2026-12-01",
        "--firm-fee-per-class",
        "500",
    ])
    .assert()
    .success()
    .stdout(
        str::contains("fill_in (009-9002)")
            .and(str::contains("$350.00"))
            .and(str::contains("Firm fee"))
            .and(str::contains("$850.00"))
            .and(str::contains("ready to file")),
    );
}

#[test]
fn a_seller_mismatch_without_a_license_fails() {
    let dir = TempDir::new().unwrap();
    let unlicensed = LICENSED.split("license:").next().unwrap();
    let path = write(&dir, "examplemark.yaml", unlicensed);
    trademark(&["check", &path, "--as-of", "2026-12-01", "--json"])
        .assert()
        .failure()
        .code(1)
        .stdout(str::contains("\"TM009\"").and(str::contains("\"ok\": false")));
}

#[test]
fn a_file_that_is_not_an_application_exits_two() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "other.yaml", "records: []\n");
    trademark(&["check", &path]).assert().code(2);
}

#[test]
fn parse_tsdr_prints_application_yaml() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../model/tests/fixtures/trademark/st96-info.xml"
    );
    trademark(&["parse-tsdr", fixture])
        .assert()
        .success()
        .stdout(
            str::contains("text: EXAMPLEMARK")
                .and(str::contains("serial_number: '99000001'"))
                .and(str::contains("basis: intent_to_use")),
        );
}

#[test]
fn id_search_filters_by_class() {
    trademark(&["id-search", "clothing", "--class", "45"])
        .assert()
        .success()
        .stdout(str::contains("045-9002").and(str::contains("035-9002").not()));
}

#[test]
fn check_drafts_the_invoice_create_command_for_the_quote() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "examplemark.yaml", LICENSED);
    trademark(&[
        "check",
        &path,
        "--as-of",
        "2026-12-01",
        "--firm-fee-per-class",
        "500",
    ])
    .assert()
    .success()
    .stdout(str::contains(
        "navigator project invoice create --line 'Class 9 USPTO base application fee=350.00' \
         --line 'Class 9 Firm fee=500.00'",
    ));
}

#[test]
fn sheet_renders_trademark_center_fields_in_screen_order() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "examplemark.yaml", LICENSED);
    let output = trademark(&["sheet", &path, "--as-of", "2026-12-01"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let sheet = String::from_utf8(output).unwrap();
    let applicant = sheet.find("## 1. Applicant").unwrap();
    let basis = sheet
        .find("| Class 9 date of first use anywhere | 01/15/2025 |")
        .unwrap();
    let stop = sheet.find("never signs, pays, or submits").unwrap();
    assert!(applicant < basis && basis < stop, "{sheet}");

    trademark(&["sheet", &path, "--as-of", "2026-12-01", "--json"])
        .assert()
        .success()
        .stdout(str::contains("\"screen\": \"goods_and_services\""));
}

#[test]
fn sheet_refuses_an_application_with_an_error_finding() {
    let dir = TempDir::new().unwrap();
    let unlicensed = LICENSED.split("license:").next().unwrap();
    let path = write(&dir, "examplemark.yaml", unlicensed);
    trademark(&["sheet", &path, "--as-of", "2026-12-01"])
        .assert()
        .code(1)
        .stderr(str::contains("TM009"));
}

#[test]
fn id_refresh_loads_an_export_that_check_then_matches_with_its_version_date() {
    let dir = TempDir::new().unwrap();
    let cache = dir.path().join("cache");
    let export = write(
        &dir,
        "id-manual.csv",
        "Term ID,Class,Description,Status\n009-9001,9,Downloadable game software,A\n",
    );
    trademark(&[
        "id-refresh",
        "--from",
        &export,
        "--version-date",
        "2026-11-28",
    ])
    .env("XDG_CACHE_HOME", &cache)
    .assert()
    .success()
    .stdout(str::contains("1 entries").and(str::contains("2026-11-28")));

    let application = LICENSED.replace(
        "Downloadable mobile applications for booking wardrobe styling appointments",
        "Downloadable game software",
    );
    let path = write(&dir, "examplemark.yaml", &application);
    trademark(&["check", &path, "--as-of", "2026-12-01"])
        .env("XDG_CACHE_HOME", &cache)
        .assert()
        .success()
        .stdout(str::contains("ID Manual 2026-11-28").and(str::contains("exact (009-9001)")));
}

#[test]
fn a_referenced_term_wins_over_a_wording_match_and_retired_wording_is_reported() {
    let dir = TempDir::new().unwrap();
    let cache = dir.path().join("cache");
    let export = write(
        &dir,
        "id-manual.csv",
        concat!(
            "Term ID,Class,Description,Status\n",
            "042-0100,42,Providing temporary use of online non-downloadable computer software applications for scheduling appointments,A\n",
            "042-3607,42,Providing temporary use of online non-downloadable computer software applications for {indicate function of software},M\n",
            "042-9999,42,Retired example services,D\n",
        ),
    );
    trademark(&[
        "id-refresh",
        "--from",
        &export,
        "--version-date",
        "2026-11-28",
    ])
    .env("XDG_CACHE_HOME", &cache)
    .assert()
    .success();

    let application = LICENSED.replace("number: 9", "number: 42").replace(
        "identification: Downloadable mobile applications for booking wardrobe styling appointments",
        "identification: Providing temporary use of online non-downloadable computer software applications for scheduling appointments\n    id_manual: 042-3607",
    );
    let path = write(&dir, "examplemark.yaml", &application);
    trademark(&["check", &path, "--as-of", "2026-12-01"])
        .env("XDG_CACHE_HOME", &cache)
        .assert()
        .success()
        .stdout(
            str::contains("ID Manual 2026-11-28")
                .and(str::contains("fill_in (042-3607)"))
                .and(str::contains("status M"))
                .and(str::contains("$350.00"))
                .and(str::contains("TM101").not())
                .and(str::contains("TM102").not()),
        );

    let unsupported = application
        .replace("042-3607", "ex-042-0001")
        .replace(
            "Providing temporary use of online non-downloadable computer software applications for scheduling appointments",
            "Software as a service (SAAS) services featuring software for scheduling appointments",
        );
    let path = write(&dir, "unsupported.yaml", &unsupported);
    trademark(&["check", &path, "--as-of", "2026-12-01"])
        .env("XDG_CACHE_HOME", &cache)
        .assert()
        .success()
        .stdout(
            str::contains("TM101")
                .and(str::contains("TM102"))
                .and(str::contains("$550.00")),
        );

    let retired = application
        .replace("042-3607", "042-9999")
        .replace(
            "Providing temporary use of online non-downloadable computer software applications for scheduling appointments",
            "Retired example services",
        );
    let path = write(&dir, "retired.yaml", &retired);
    trademark(&["check", &path, "--as-of", "2026-12-01"])
        .env("XDG_CACHE_HOME", &cache)
        .assert()
        .success()
        .stdout(
            str::contains("status D")
                .and(str::contains("TM101"))
                .and(str::contains("TM102"))
                .and(str::contains("$550.00")),
        );
}

#[test]
fn check_requires_a_dated_export_instead_of_quoting_from_example_wording() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "examplemark.yaml", LICENSED);
    trademark(&["check", &path])
        .env("XDG_CACHE_HOME", dir.path())
        .assert()
        .code(2)
        .stdout(str::is_empty())
        .stderr(str::contains("dated USPTO ID Manual export").and(str::contains("id-refresh")));
}

const ST96: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../model/tests/fixtures/trademark/st96-info.xml"
);

#[test]
fn import_stores_one_record_fills_classes_and_proposes_section_8_once() {
    let project = TempDir::new().unwrap();
    let sandbox = project.path().join(".sandbox");
    std::fs::create_dir_all(sandbox.join("tsdr")).unwrap();
    std::fs::copy(ST96, sandbox.join("tsdr/sn99000001.xml")).unwrap();
    let import = |as_of: &str| {
        let mut command = trademark(&[
            "import",
            "trademarks/examplemark.yaml",
            "--serial",
            "99000001",
            "--as-of",
            as_of,
        ]);
        command
            .arg("--sandbox")
            .arg(&sandbox)
            .current_dir(project.path());
        command
    };
    import("2026-12-05")
        .assert()
        .success()
        .stdout(str::contains("queued 2 Deadline proposal(s)").and(str::contains("2032-02-10")));

    let record = project
        .path()
        .join("documents/Work Product/Trademarks/2026.12.05_tsdr-sn99000001.xml");
    assert!(record.is_file());
    let application =
        std::fs::read_to_string(project.path().join("trademarks/examplemark.yaml")).unwrap();
    assert!(application.contains("number: 45"), "{application}");
    assert!(application.contains(
        "tsdr_record: blobs/Work Product/Trademarks/2026.12.05_tsdr-sn99000001.xml.yaml"
    ));
    assert!(application.contains("trademark:sn99000001:section-8"));
    let queued = std::fs::read_to_string(sandbox.join("deadline-review.jsonl")).unwrap();
    assert_eq!(queued.lines().count(), 2);
    assert!(queued.contains("\"due_on\":\"2032-02-10\""));

    import("2026-12-09")
        .assert()
        .success()
        .stdout(str::contains("no new Deadline proposals").and(str::contains("unchanged")));
    assert_eq!(
        std::fs::read_to_string(project.path().join("trademarks/examplemark.yaml")).unwrap(),
        application
    );
    assert_eq!(
        std::fs::read_to_string(sandbox.join("deadline-review.jsonl")).unwrap(),
        queued
    );
    assert_eq!(
        std::fs::read_dir(record.parent().unwrap()).unwrap().count(),
        1,
        "the same record is stored once"
    );

    trademark(&[
        "wording",
        project.path().to_str().unwrap(),
        "wardrobe",
        "--class",
        "45",
    ])
    .assert()
    .success()
    .stdout(str::contains("Personal wardrobe styling services").and(str::contains("SN 99000001")));
}

/// A synthetic TSDR record for an application filed the day before.
const NEW_FILING_TSDR: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<ns2:TrademarkTransaction xmlns:ns1="http://www.wipo.int/standards/XMLSchema/ST96/Common" xmlns:ns2="http://www.wipo.int/standards/XMLSchema/ST96/Trademark">
  <ns2:Trademark>
    <ns1:ApplicationNumber><ns1:ApplicationNumberText>99000003</ns1:ApplicationNumberText></ns1:ApplicationNumber>
    <ns2:ApplicationDate>2026-12-04-05:00</ns2:ApplicationDate>
    <ns2:MarkCurrentStatusExternalDescriptionText>New application.</ns2:MarkCurrentStatusExternalDescriptionText>
    <ns2:MarkRepresentation><ns2:MarkFeatureCategory>Standard character mark</ns2:MarkFeatureCategory>
      <ns2:MarkReproduction><ns2:WordMarkSpecification><ns2:MarkVerbalElementText>EXAMPLEMARK</ns2:MarkVerbalElementText></ns2:WordMarkSpecification></ns2:MarkReproduction>
    </ns2:MarkRepresentation>
    <ns2:GoodsServicesBag><ns2:GoodsServices>
      <ns2:ClassDescriptionBag><ns2:ClassDescription><ns2:ClassNumber>009</ns2:ClassNumber>
        <ns2:GoodsServicesDescriptionText>Downloadable mobile applications for booking wardrobe styling appointments</ns2:GoodsServicesDescriptionText>
      </ns2:ClassDescription></ns2:ClassDescriptionBag>
      <ns2:NationalFilingBasis><ns2:BasisUseIndicator>true</ns2:BasisUseIndicator></ns2:NationalFilingBasis>
      <ns2:FirstUsedDate>2025-01-15</ns2:FirstUsedDate>
      <ns2:FirstUsedCommerceDate>2025-02-01</ns2:FirstUsedCommerceDate>
    </ns2:GoodsServices></ns2:GoodsServicesBag>
  </ns2:Trademark>
</ns2:TrademarkTransaction>
"#;

struct Filing {
    project: TempDir,
    sandbox: std::path::PathBuf,
}

impl Filing {
    fn new() -> Self {
        let project = TempDir::new().unwrap();
        let root = project.path();
        std::fs::create_dir_all(root.join("trademarks")).unwrap();
        std::fs::write(root.join("trademarks/examplemark.yaml"), LICENSED).unwrap();
        let specimen = root.join("documents/specimens/2026.11.30_app-listing.png");
        std::fs::create_dir_all(specimen.parent().unwrap()).unwrap();
        std::fs::write(specimen, b"synthetic specimen bytes").unwrap();
        std::fs::write(root.join("receipt.pdf"), b"%PDF-1.4 synthetic receipt").unwrap();
        let sandbox = root.join(".sandbox");
        Self { project, sandbox }
    }

    fn file(&self, extra: &[&str]) -> Command {
        let mut command = trademark(&[
            "file",
            "trademarks/examplemark.yaml",
            "--as-of",
            "2026-12-05",
        ]);
        command
            .args(extra)
            .arg("--sandbox")
            .arg(&self.sandbox)
            .current_dir(self.project.path());
        command
    }

    fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.project.path().join(relative)).unwrap_or_default()
    }

    fn sandbox(&self, name: &str) -> String {
        std::fs::read_to_string(self.sandbox.join(name)).unwrap_or_default()
    }
}

#[test]
fn file_stops_at_the_signature_screen_without_submitting() {
    let filing = Filing::new();
    filing
        .file(&["--firm-fee-per-class", "500"])
        .assert()
        .success()
        .stdout(str::contains("stopped at the signature screen").and(str::contains("--serial")));

    let center: serde_json::Value =
        serde_json::from_str(&filing.sandbox("trademark-center.json")).unwrap();
    assert_eq!(center["stopped_at"], "signature");
    assert_eq!(center["submitted"], false);
    assert_eq!(center["signed"], false);
    assert_eq!(center["paid"], false);
    let labels: Vec<_> = center["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|field| field["label"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(labels.first().map(String::as_str), Some("Owner name"));
    assert_eq!(labels.last().map(String::as_str), Some("Stop"));
    assert_eq!(
        center["attachments"][0],
        "documents/specimens/2026.11.30_app-listing.png"
    );

    let application = filing.read("trademarks/examplemark.yaml");
    assert!(application.contains("- entry"), "{application}");
    assert!(!application.contains("- submission"));
    assert!(filing
        .project
        .path()
        .join("documents/Work Product/Trademarks/2026.12.05_examplemark-input-sheet.md")
        .is_file());

    // Run again before the lawyer submits: nothing moves.
    filing
        .file(&[])
        .assert()
        .success()
        .stdout(str::contains("waiting for the lawyer to submit"));
    assert_eq!(filing.read("trademarks/examplemark.yaml"), application);
}

#[test]
fn file_records_the_submission_imports_tsdr_and_proposes_deadlines_once() {
    let filing = Filing::new();
    filing
        .file(&["--firm-fee-per-class", "500"])
        .assert()
        .success();
    std::fs::create_dir_all(filing.sandbox.join("tsdr")).unwrap();
    std::fs::write(filing.sandbox.join("tsdr/sn99000003.xml"), NEW_FILING_TSDR).unwrap();

    filing
        .file(&["--serial", "99000003", "--receipt", "receipt.pdf"])
        .assert()
        .success()
        .stdout(
            str::contains("queued 1 Deadline proposal(s)")
                .and(str::contains(
                    "navigator project invoice create --line 'Class 9 USPTO base application fee=350.00' --line 'Class 9 Firm fee=500.00'",
                ))
                .and(str::contains("navigator project invoice send")),
        );

    let application = filing.read("trademarks/examplemark.yaml");
    assert!(
        application.contains("serial_number: '99000003'"),
        "{application}"
    );
    assert!(application.contains(
        "receipt: blobs/Work Product/Trademarks/2026.12.05_examplemark-filing-receipt.pdf.yaml"
    ));
    assert!(application.contains("- invoice"));
    assert_eq!(filing.sandbox("deadline-review.jsonl").lines().count(), 1);
    assert!(filing
        .sandbox("deadline-review.jsonl")
        .contains("\"due_on\":\"2027-06-04\""));
    assert_eq!(filing.sandbox("tasks.jsonl").lines().count(), 1);
    assert!(filing
        .sandbox("tasks.jsonl")
        .contains("Check the USPTO status of EXAMPLEMARK"));

    filing
        .file(&[])
        .assert()
        .success()
        .stdout(str::contains("every step is done"));
    assert_eq!(filing.read("trademarks/examplemark.yaml"), application);
    assert_eq!(filing.sandbox("deadline-review.jsonl").lines().count(), 1);
    assert_eq!(filing.sandbox("tasks.jsonl").lines().count(), 1);
}

#[test]
fn an_interrupted_file_run_resumes_at_the_step_it_stopped_on() {
    let filing = Filing::new();
    filing.file(&[]).assert().success();
    // No TSDR record yet: the import step fails after the submission is recorded.
    filing
        .file(&["--serial", "99000003", "--receipt", "receipt.pdf"])
        .assert()
        .failure()
        .stderr(str::contains("sandbox TSDR record"));
    let application = filing.read("trademarks/examplemark.yaml");
    assert!(application.contains("- submission") && !application.contains("- import"));

    std::fs::create_dir_all(filing.sandbox.join("tsdr")).unwrap();
    std::fs::write(filing.sandbox.join("tsdr/sn99000003.xml"), NEW_FILING_TSDR).unwrap();
    filing
        .file(&[])
        .assert()
        .success()
        .stdout(str::contains("import").and(str::contains("every step is done").not()));
    assert!(filing
        .read("trademarks/examplemark.yaml")
        .contains("- invoice"));
    assert!(filing
        .sandbox("trademark-center.json")
        .contains("\"submitted\":false"));
}

#[test]
fn file_refuses_an_application_check_fails_and_a_missing_specimen() {
    let filing = Filing::new();
    std::fs::remove_file(
        filing
            .project
            .path()
            .join("documents/specimens/2026.11.30_app-listing.png"),
    )
    .unwrap();
    filing
        .file(&[])
        .assert()
        .failure()
        .stderr(str::contains("navigator project sync"));

    let unlicensed = LICENSED.split("license:").next().unwrap();
    std::fs::write(
        filing.project.path().join("trademarks/examplemark.yaml"),
        unlicensed,
    )
    .unwrap();
    filing
        .file(&[])
        .assert()
        .failure()
        .stdout(str::contains("TM009"));
    assert!(!filing.sandbox.join("trademark-center.json").exists());
}
