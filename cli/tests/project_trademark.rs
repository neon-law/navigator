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
    let mut command = Command::cargo_bin("navigator").unwrap();
    // A cache with no loaded ID Manual copy, so the compiled-in extract
    // answers unless a test loads one.
    command
        .env("NO_COLOR", "1")
        .env("XDG_CACHE_HOME", "/nonexistent/navigator-trademark-tests")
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
        str::contains("fill_in (ex-009-0001)")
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
        .stdout(str::contains("ex-045-0002").and(str::contains("ex-035-0001").not()));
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
