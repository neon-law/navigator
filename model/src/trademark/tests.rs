use chrono::NaiveDate;

use super::id_manual::{extract, IdMatchKind};
use super::{
    check, dollars, long_identification_blocks, parse_dollars, parse_yaml, quote, sheet, Rule,
    Severity, TrademarkApplication,
};

const TODAY: &str = "2026-12-01";

/// A passing 1(a) Class 9 application: fill-in wording, the owner as seller.
const USE_APPLICATION: &str = r"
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
    id_manual: ex-009-0001
    first_use: 2025-01-15
    first_use_in_commerce: 2025-02-01
    specimens:
      - path: blobs/specimens/2026.11.30_app-listing.png.yaml
        kind: app_store
        url: https://apps.example.com/examplemark
        accessed_on: 2026-11-30
        platform_seller: Example Holdings LLC
signer:
  name: Pat Example
  capacity: Managing Member
";

fn today() -> NaiveDate {
    TODAY.parse().unwrap()
}

fn application() -> TrademarkApplication {
    parse_yaml(USE_APPLICATION).unwrap()
}

fn codes(application: &TrademarkApplication) -> Vec<&'static str> {
    check(application, extract(), today())
        .findings
        .iter()
        .map(|finding| finding.code)
        .collect()
}

#[test]
fn a_complete_use_application_passes_with_a_fill_in_match() {
    let report = check(&application(), extract(), today());
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(!report.has_errors());
    assert_eq!(report.identifications[0].kind, IdMatchKind::FillIn);
    assert_eq!(
        report.identifications[0].entry_id.as_deref(),
        Some("ex-009-0001")
    );
}

#[test]
fn an_unknown_field_is_refused_when_parsing() {
    let raw = USE_APPLICATION.replace("signer:", "signatory:");
    assert!(parse_yaml(&raw).is_err());
}

#[test]
fn a_use_class_needs_both_dates_and_a_specimen() {
    let mut application = application();
    application.classes[0].first_use = None;
    application.classes[0].specimens.clear();
    assert_eq!(
        codes(&application),
        [Rule::UseDatesRequired.code(), Rule::SpecimenRequired.code()]
    );
}

#[test]
fn first_use_after_first_use_in_commerce_is_refused() {
    let mut application = application();
    application.classes[0].first_use = Some("2025-03-01".parse().unwrap());
    assert_eq!(codes(&application), [Rule::UseDatesOutOfOrder.code()]);
}

#[test]
fn a_date_after_today_is_refused() {
    let mut application = application();
    application.classes[0].first_use_in_commerce = Some("2026-12-02".parse().unwrap());
    application.classes[0].specimens[0].accessed_on = Some("2027-01-01".parse().unwrap());
    assert_eq!(
        codes(&application),
        [Rule::FutureDate.code(), Rule::FutureDate.code()]
    );
}

#[test]
fn a_web_or_app_store_specimen_needs_its_url_and_access_date() {
    let mut application = application();
    application.classes[0].specimens[0].url = None;
    assert_eq!(codes(&application), [Rule::SpecimenSourceRequired.code()]);

    let mut application = self::application();
    application.classes[0].specimens[0].accessed_on = None;
    assert_eq!(codes(&application), [Rule::SpecimenSourceRequired.code()]);

    let mut application = self::application();
    application.classes[0].specimens[0].kind = super::SpecimenKind::Physical;
    application.classes[0].specimens[0].url = None;
    application.classes[0].specimens[0].accessed_on = None;
    assert!(codes(&application).is_empty());
}

#[test]
fn a_seller_other_than_the_owner_needs_a_license() {
    let mut application = application();
    application.classes[0].specimens[0].platform_seller = Some("Pat Example".into());
    let report = check(&application, extract(), today());
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].rule, Rule::SellerNotOwner);
    assert!(report.findings[0].message.contains("15 U.S.C. 1055"));
    assert!(report.findings[0].message.contains("TMEP 1201.03"));

    application.license = Some(super::License {
        kind: super::LicenseKind::WrittenLicense,
        pointer: "blobs/2026.01.01_license.pdf.yaml".into(),
    });
    assert!(codes(&application).is_empty());
}

#[test]
fn the_seller_comparison_ignores_case_and_surrounding_space() {
    let mut application = application();
    application.classes[0].specimens[0].platform_seller = Some("  example  HOLDINGS llc ".into());
    assert!(codes(&application).is_empty());
    application.classes[0].specimens[0].platform_seller = None;
    assert!(codes(&application).is_empty());
}

#[test]
fn an_intent_to_use_class_carries_no_use_dates_or_specimens() {
    let mut application = application();
    application.classes[0].basis = super::FilingBasis::IntentToUse;
    assert_eq!(codes(&application), [Rule::IntentToUseCarriesUse.code()]);

    application.classes[0].first_use = None;
    application.classes[0].first_use_in_commerce = None;
    application.classes[0].specimens.clear();
    assert!(codes(&application).is_empty());
}

#[test]
fn a_class_outside_nice_or_listed_twice_is_refused() {
    let mut application = application();
    application.classes[0].number = 46;
    assert!(codes(&application).contains(&Rule::ClassOutOfRange.code()));

    let mut application = self::application();
    let twin = application.classes[0].clone();
    application.classes.push(twin);
    assert!(codes(&application).contains(&Rule::DuplicateClass.code()));
}

#[test]
fn missing_owner_details_and_classes_are_refused() {
    let mut application = application();
    application.owner.jurisdiction = " ".into();
    application.classes.clear();
    assert_eq!(
        codes(&application),
        [Rule::MissingField.code(), Rule::MissingField.code()]
    );
}

#[test]
fn free_form_wording_warns_with_nearest_entries_and_does_not_block() {
    let mut application = application();
    application.classes[0].identification = "Mobile software for wardrobe planning".into();
    application.classes[0].id_manual = None;
    let report = check(&application, extract(), today());
    assert!(!report.has_errors());
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].rule, Rule::FreeFormIdentification);
    assert_eq!(report.findings[0].severity, Severity::Warning);
    assert!(report.findings[0].message.contains("ex-009-0001"));
    assert!(!report.identifications[0].suggestions.is_empty());
}

#[test]
fn an_id_manual_reference_that_does_not_match_warns() {
    let mut application = application();
    application.classes[0].id_manual = Some("ex-009-0002".into());
    let report = check(&application, extract(), today());
    assert_eq!(report.findings[0].rule, Rule::IdManualMismatch);
    assert!(report.findings[0].message.contains("ex-009-0001"));
}

#[test]
fn the_quote_is_the_base_fee_per_class_for_manual_wording() {
    let application = application();
    let report = check(&application, extract(), today());
    let quote = quote(&application, &report, None);
    assert_eq!(quote.uspto_cents, 35_000);
    assert_eq!(quote.firm_cents, 0);
    assert_eq!(quote.total_cents, 35_000);
}

#[test]
fn free_form_and_long_wording_add_surcharges_per_class_and_the_firm_fee_is_separate() {
    let mut application = application();
    application.classes[0].identification = format!("Mobile software {}", "x".repeat(2_100));
    let mut rental = application.classes[0].clone();
    rental.number = 45;
    rental.identification = "Rental of clothing".into();
    rental.basis = super::FilingBasis::IntentToUse;
    rental.first_use = None;
    rental.first_use_in_commerce = None;
    rental.specimens.clear();
    rental.id_manual = None;
    application.classes.push(rental);

    let report = check(&application, extract(), today());
    let quote = quote(&application, &report, Some(50_000));
    // Class 9: $350 base + $200 free-form + 2 × $200 over 1,000 characters.
    // Class 45: $350 base, exact ID Manual wording.
    assert_eq!(quote.uspto_cents, 35_000 + 20_000 + 40_000 + 35_000);
    assert_eq!(quote.firm_cents, 100_000);
    assert_eq!(quote.total_cents, quote.uspto_cents + quote.firm_cents);
    assert_eq!(
        quote
            .lines
            .iter()
            .filter(|line| line.description == "Firm fee")
            .count(),
        2
    );
}

#[test]
fn long_identification_blocks_count_each_started_thousand_after_the_first() {
    assert_eq!(long_identification_blocks(&"x".repeat(1_000)), 0);
    assert_eq!(long_identification_blocks(&"x".repeat(1_001)), 1);
    assert_eq!(long_identification_blocks(&"x".repeat(2_000)), 1);
    assert_eq!(long_identification_blocks(&"x".repeat(2_001)), 2);
}

#[test]
fn dollar_amounts_parse_and_format_in_cents() {
    assert_eq!(parse_dollars("500"), Ok(50_000));
    assert_eq!(parse_dollars("$1,250.5"), Ok(125_050));
    assert!(parse_dollars("99999999999999999999").is_err());
    assert!(parse_dollars("999999999999999999.99").is_err());
    assert_eq!(parse_dollars(".25"), Ok(25));
    for bad in ["", "abc", "1.234", "-5", "1.2.3"] {
        assert!(parse_dollars(bad).is_err(), "{bad}");
    }
    assert_eq!(dollars(125_050), "$1,250.50");
    assert_eq!(dollars(35_000), "$350.00");
    assert_eq!(dollars(123_456_700), "$1,234,567.00");
}

#[test]
fn a_specimen_is_a_pointer_under_blobs() {
    let mut application = application();
    application.classes[0].specimens[0].path = "documents/specimens/app-listing.png".into();
    assert_eq!(codes(&application), [Rule::SpecimenNotPointer.code()]);

    application.classes[0].specimens[0].path = "blobs/specimens/app-listing.png.yml".into();
    assert!(codes(&application).is_empty());
}

#[test]
fn a_one_class_quote_with_a_firm_fee_drafts_two_invoice_lines() {
    let application = application();
    let report = check(&application, extract(), today());
    let quote = quote(&application, &report, Some(50_000));
    assert_eq!(
        quote.invoice_lines(),
        [
            "Class 9 USPTO base application fee=350.00",
            "Class 9 Firm fee=500.00",
        ]
    );
}

#[test]
fn the_input_sheet_lists_every_screen_in_trademark_center_order() {
    let application = application();
    let report = check(&application, extract(), today());
    let quote = quote(&application, &report, None);
    let fields = sheet::fields(&application, &report, &quote);
    let screens: Vec<_> = fields.iter().map(|field| field.screen).collect();
    let mut order = screens.clone();
    order.dedup();
    assert_eq!(
        order,
        [
            sheet::Screen::Applicant,
            sheet::Screen::Mark,
            sheet::Screen::GoodsAndServices,
            sheet::Screen::Basis,
            sheet::Screen::AdditionalStatements,
            sheet::Screen::Fees,
            sheet::Screen::Signature,
        ],
        "every screen appears once, in entry order"
    );
    let value = |label: &str| {
        fields
            .iter()
            .find(|field| field.label == label)
            .map_or_else(
                || panic!("no `{label}` field"),
                |field| field.value.as_str(),
            )
    };
    assert_eq!(value("Owner name"), "Example Holdings LLC");
    assert_eq!(value("Mark type"), "Standard characters");
    assert_eq!(value("Class 9 basis"), "Section 1(a), use in commerce");
    assert_eq!(value("Class 9 date of first use anywhere"), "01/15/2025");
    assert_eq!(
        value("Class 9 specimen 1 URL"),
        "https://apps.example.com/examplemark"
    );
    assert_eq!(value("Signatory"), "Pat Example, Managing Member");
    assert!(value("Stop").contains("never signs, pays, or submits"));

    let markdown = sheet::render(&application, &report, &quote);
    assert!(markdown.starts_with("# Trademark Center input sheet: EXAMPLEMARK\n"));
    let applicant = markdown.find("## 1. Applicant").unwrap();
    let signature = markdown.find("## 7. Signature").unwrap();
    assert!(applicant < signature);
}

#[test]
fn a_missing_required_element_adds_the_insufficient_information_surcharge_per_class() {
    let mut application = application();
    application.classes[0].specimens.clear();
    let report = check(&application, extract(), today());
    let quote = quote(&application, &report, None);
    // $350 base + $100 insufficient information (37 CFR 2.6(a)(1)(iv)).
    assert_eq!(quote.uspto_cents, 35_000 + 10_000);
    assert!(quote
        .lines
        .iter()
        .any(|line| line.description == "USPTO insufficient information surcharge"));
}

#[test]
fn changing_one_word_of_manual_wording_reports_free_form_and_adds_the_surcharge() {
    let mut application = application();
    application.classes[0].id_manual = None;
    let exact = check(&application, extract(), today());
    assert_eq!(quote(&application, &exact, None).uspto_cents, 35_000);

    application.classes[0].identification =
        "Downloadable mobile software for booking wardrobe styling appointments".into();
    let changed = check(&application, extract(), today());
    assert_eq!(changed.identifications[0].kind, IdMatchKind::FreeForm);
    assert_eq!(
        quote(&application, &changed, None).uspto_cents,
        35_000 + 20_000
    );
}

#[test]
fn a_tsdr_import_fills_the_class_rows_and_keeps_project_fields() {
    let imported = super::st96::parse(
        &std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/trademark/st96-info.xml"
        ))
        .unwrap(),
    )
    .unwrap();
    let pointer = "blobs/Work Product/Trademarks/2026.12.05_tsdr-sn99000001.xml.yaml";
    let merged = super::merge_tsdr(Some(application()), imported.clone(), pointer);
    assert_eq!(
        merged.owner.jurisdiction, "Nevada",
        "the Entity record wins"
    );
    assert_eq!(merged.classes.len(), 2, "class 45 is added");
    assert_eq!(merged.classes[0].specimens.len(), 1, "specimens are kept");
    assert_eq!(
        merged.classes[0].first_use_in_commerce,
        Some("2024-02-01".parse().unwrap())
    );
    let filed = merged.filed.as_ref().unwrap();
    assert_eq!(filed.serial_number.as_deref(), Some("99000001"));
    assert_eq!(filed.tsdr_record.as_deref(), Some(pointer));
    assert_eq!(merged.signer, application().signer);

    let again = super::merge_tsdr(Some(merged.clone()), imported, pointer);
    assert_eq!(
        again, merged,
        "importing the same record twice changes nothing"
    );
}

#[test]
fn the_gate_applies_the_clock_independent_rules_and_leaves_dates_and_wording_to_check() {
    let mut application = application();
    application.classes[0].first_use_in_commerce = Some("2999-01-01".parse().unwrap());
    application.classes[0].identification = "Free-form wording".into();
    application.classes[0].id_manual = None;
    assert!(super::gate_findings(&application).is_empty());

    application.classes[0].specimens[0].platform_seller = Some("Pat Example".into());
    application.classes.push(application.classes[0].clone());
    let codes: Vec<_> = super::gate_findings(&application)
        .iter()
        .map(|finding| finding.code)
        .collect();
    assert_eq!(
        codes,
        [
            Rule::DuplicateClass.code(),
            Rule::SellerNotOwner.code(),
            Rule::SellerNotOwner.code()
        ]
    );
}

#[test]
fn a_filing_run_walks_its_steps_in_order_without_repeating_one() {
    let mut run = super::FilingRun::default();
    for step in super::FilingStep::ALL {
        assert_eq!(run.next(), Some(step));
        run.complete(step);
        run.complete(step);
    }
    assert_eq!(run.next(), None);
    assert_eq!(run.completed, super::FilingStep::ALL.to_vec());
    assert_eq!(super::FilingBasis::UseInCommerce.section(), "1(a)");
    assert_eq!(super::FilingBasis::IntentToUse.section(), "1(b)");
}

#[test]
fn a_tsdr_import_into_an_empty_file_takes_the_mark_and_owner_it_reports() {
    let imported = application();
    let mut blank = application();
    blank.mark.text = "  ".into();
    blank.owner.name = String::new();
    blank.owner.entity_type = String::new();
    blank.owner.jurisdiction = " ".into();
    blank.classes.clear();
    let pointer = "blobs/2026.12.05_tsdr.xml.yaml";
    let merged = super::merge_tsdr(Some(blank), imported.clone(), pointer);
    assert_eq!(merged.mark, imported.mark);
    assert_eq!(merged.owner, imported.owner);
    assert_eq!(merged.classes.len(), 1);

    let fresh = super::merge_tsdr(None, imported.clone(), pointer);
    assert_eq!(fresh.mark, imported.mark);
    assert_eq!(
        fresh.filed.and_then(|filed| filed.tsdr_record).as_deref(),
        Some(pointer)
    );
}

#[test]
fn an_application_without_classes_or_with_a_blank_identification_is_missing_fields() {
    let mut empty = application();
    empty.classes.clear();
    let fields: Vec<_> = check(&empty, extract(), today())
        .findings
        .into_iter()
        .filter(|finding| finding.rule == Rule::MissingField)
        .map(|finding| finding.location)
        .collect();
    assert_eq!(fields, ["classes"]);

    let mut blank = application();
    blank.classes[0].identification = "   ".into();
    assert!(check(&blank, extract(), today())
        .findings
        .iter()
        .any(|finding| finding.rule == Rule::MissingField
            && finding.location == "classes[0].identification"));
}

#[test]
fn a_referenced_entry_whose_status_is_not_added_is_reported() {
    let mut manual = extract().to_vec();
    let entry = manual
        .iter_mut()
        .find(|entry| entry.id == "ex-009-0001")
        .unwrap();
    entry.status = super::id_manual::Status::Modified;
    let report = check(&application(), &manual, today());
    let status: Vec<_> = report
        .findings
        .iter()
        .filter(|finding| finding.rule == Rule::IdManualStatus)
        .collect();
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].code, "TM103");
    assert_eq!(status[0].location, "classes[0].id_manual");
    assert!(status[0].message.contains("has status M"));
}

#[test]
fn the_input_sheet_shows_gaps_licenses_and_each_identification_kind() {
    use super::{FilingBasis, License, LicenseKind, MarkType, SpecimenKind};
    let mut application = application();
    application.mark.mark_type = MarkType::SpecialForm;
    application.mark.text = "EXAMPLE|MARK".into();
    application.signer = None;
    application.license = Some(License {
        kind: LicenseKind::RelatedCompany,
        pointer: " blobs/licenses/control.pdf.yaml ".into(),
    });
    let mut intent = application.classes[0].clone();
    intent.number = 45;
    intent.basis = FilingBasis::IntentToUse;
    let mut physical = application.classes[0].clone();
    physical.number = 25;
    physical.specimens[0].kind = SpecimenKind::Physical;
    application.classes[0].first_use = None;
    application.classes[0].specimens[0].url = None;
    application.classes[0].specimens[0].accessed_on = None;
    application.classes.extend([intent, physical]);
    let mut report = check(&application, extract(), today());
    report.identifications[0].kind = IdMatchKind::Exact;
    report.identifications[1].kind = IdMatchKind::FreeForm;
    let quote = quote(&application, &report, Some(50_000));
    let fields = sheet::fields(&application, &report, &quote);
    let value = |label: &str| {
        fields
            .iter()
            .find(|field| field.label == label)
            .map(|field| field.value.as_str())
    };
    assert_eq!(
        value("Mark type"),
        Some("Special form (attach the drawing)")
    );
    assert_eq!(
        value("Class 9 ID Manual entry"),
        Some("ex-009-0001 (as written)")
    );
    assert_eq!(
        value("Class 45 ID Manual entry"),
        Some("Free-form wording (surcharge applies)")
    );
    assert_eq!(
        value("Class 9 date of first use anywhere"),
        Some("(missing)")
    );
    assert_eq!(value("Class 9 specimen 1 URL"), Some("(missing)"));
    assert_eq!(value("Class 9 specimen 1 access date"), Some("(missing)"));
    assert_eq!(value("Class 45 basis"), Some("Section 1(b), intent to use"));
    assert_eq!(value("Class 45 date of first use anywhere"), None);
    assert!(value("Class 25 specimen 1 file").is_some());
    assert_eq!(value("Class 25 specimen 1 URL"), None);
    assert_eq!(
        value("Use by a related company"),
        Some("Related-company use (15 U.S.C. 1055); evidence blobs/licenses/control.pdf.yaml")
    );
    assert_eq!(
        value("Signatory"),
        Some("(record a `signer` before filing)")
    );
    assert!(fields.iter().all(|field| !field.label.contains("Firm fee")));
    let markdown = sheet::render(&application, &report, &quote);
    assert!(markdown.starts_with("# Trademark Center input sheet: EXAMPLE|MARK\n"));
    assert!(markdown.contains("| Mark | EXAMPLE\\|MARK |"));

    application.license = Some(License {
        kind: LicenseKind::WrittenLicense,
        pointer: "blobs/licenses/license.pdf.yaml".into(),
    });
    let fields = sheet::fields(&application, &report, &quote);
    let control = fields
        .iter()
        .find(|field| field.label == "Use by a related company")
        .unwrap();
    assert!(control
        .value
        .starts_with("Use under a written license (15 U.S.C. 1055)"));
}
