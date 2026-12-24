//! Select a Washington pattern-form packet and review a private, editable form.

use std::path::Path;

use anyhow::{ensure, Context, Result};
use clap::Args;

#[derive(Args)]
#[allow(clippy::struct_excessive_bools)] // One independent switch per CLI flag.
pub(super) struct Plan {
    /// Include the parenting plan for a matter involving children.
    #[arg(long)]
    children: bool,
    /// Include the immediate motion, proposed order, and private law-enforcement form.
    #[arg(long)]
    immediate_order: bool,
    /// Include the temporary family-law motion.
    #[arg(long)]
    temporary_order: bool,
    /// Include the GR 34 financial attachment.
    #[arg(long)]
    fee_waiver: bool,
    /// Include a separately noticed hearing.
    #[arg(long)]
    hearing_notice: bool,
    /// County configured for this filing.
    #[arg(long)]
    county: Option<String>,
    /// Filing provider configured for this filing.
    #[arg(long)]
    filing_provider: Option<String>,
    /// Confirmed fee for this filing in cents.
    #[arg(long)]
    filing_fee_cents: Option<u64>,
}

impl Plan {
    pub(super) fn render(&self) -> Result<String> {
        let mut statewide = vec![
            "wa__domestic_case_cover_sheet",
            "wa__fl_divorce_200",
            "wa__fl_divorce_201",
            forms::washington::CONFIDENTIAL_INFORMATION,
        ];
        for (selected, codes) in [
            (self.children, ["wa__fl_all_family_140"].as_slice()),
            (
                self.immediate_order,
                ["wa__fl_divorce_221", "wa__fl_divorce_222", "wa__po_003"].as_slice(),
            ),
            (self.temporary_order, ["wa__fl_divorce_223"].as_slice()),
            (self.hearing_notice, ["wa__fl_all_family_185"].as_slice()),
            (
                self.fee_waiver,
                [forms::washington::FINANCIAL_STATEMENT].as_slice(),
            ),
        ] {
            if selected {
                statewide.extend_from_slice(codes);
            }
        }
        Ok(serde_json::to_string_pretty(&serde_json::json!({
            "confidential_forms": statewide.iter().copied().filter(|code| {
                matches!(*code, forms::washington::CONFIDENTIAL_INFORMATION | "wa__po_003")
            }).collect::<Vec<_>>(),
            "statewide_forms": statewide,
            "local_filing": {
                "county": self.county,
                "provider": self.filing_provider,
                "fee_cents": self.filing_fee_cents,
            },
        }))?)
    }
}

pub(super) fn check(
    code: &str,
    answers_file: &Path,
    pdf_file: &Path,
    new_case: bool,
) -> Result<String> {
    ensure!(
        forms::washington::is_family_form(code),
        "supply a Washington family-law form code"
    );
    let mut expected_names = forms::manifest(code).context("form has no field manifest")?;
    let answers =
        crate::answers_file::pdf_fields(crate::answers_file::load_answers_file(answers_file)?)?;
    let missing = if new_case {
        forms::washington::review_opening_questions(code, &answers)?
    } else {
        forms::washington::review_questions(code, &answers)?
    };
    ensure!(
        missing.is_empty(),
        "confirm these form answers: {}",
        missing.join(", ")
    );
    let actual = std::fs::read(pdf_file).context("read the private review PDF")?;
    pdf::validate_pdf(&actual)?;
    let pages = pdf::passage::page_count(&actual)?;
    let expected_pages = match code {
        "wa__fl_all_family_185" | forms::washington::FINANCIAL_STATEMENT => 1,
        "wa__fl_divorce_200" | forms::washington::CONFIDENTIAL_INFORMATION => 2,
        "wa__domestic_case_cover_sheet" => 4,
        "wa__fl_divorce_222" => 5,
        "wa__po_003" => 6,
        "wa__fl_divorce_223" => 8,
        "wa__fl_divorce_221" => 9,
        "wa__fl_divorce_201" => 11,
        "wa__fl_all_family_140" => 28,
        _ => anyhow::bail!("unverified Washington pattern form"),
    };
    ensure!(
        pages == expected_pages,
        "review PDF has {pages} pages; expected {expected_pages}"
    );
    let mut actual_names = pdf::field_names(&actual)?;
    actual_names.sort();
    expected_names.sort_unstable();
    ensure!(
        actual_names == expected_names,
        "the review PDF does not match the official field manifest"
    );
    let fields = forms::fill_values(code, &answers)?.context("form has no answer mapping")?;
    let case_number = forms::washington::CASE_NUMBER_FIELD;
    if new_case && !fields.contains_key(case_number) {
        ensure!(
            pdf::acroform::read_field_value(&actual, case_number)
                .is_none_or(|value| value.trim().is_empty()),
            "review PDF contains a case number absent from the supplied Answers"
        );
    }
    for (name, value) in fields {
        let actual_value = pdf::acroform::read_field_value(&actual, &name);
        ensure!(
            actual_value.as_deref() == Some(value.as_str()),
            "review PDF differs from the supplied Answer for `{name}`"
        );
    }
    Ok(format!(
        "Verified {pages} Washington review page(s) and their confirmed Answers."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immediate_order_plan_flags_confidential_forms_for_separate_review() {
        let plan = Plan {
            children: false,
            immediate_order: true,
            temporary_order: false,
            fee_waiver: false,
            hearing_notice: false,
            county: Some("Example County".into()),
            filing_provider: None,
            filing_fee_cents: None,
        };
        let output: serde_json::Value = serde_json::from_str(&plan.render().unwrap()).unwrap();
        assert_eq!(
            output["confidential_forms"],
            serde_json::json!(["wa__fl_all_family_001", "wa__po_003"])
        );
        assert_eq!(
            output["statewide_forms"],
            serde_json::json!([
                "wa__domestic_case_cover_sheet",
                "wa__fl_divorce_200",
                "wa__fl_divorce_201",
                "wa__fl_all_family_001",
                "wa__fl_divorce_221",
                "wa__fl_divorce_222",
                "wa__po_003"
            ])
        );
        assert!(output["local_filing"]["fee_cents"].is_null());
    }

    /// Answers that satisfy every review question the form asks on a new case.
    fn reviewed_answers(dir: &Path, code: &str) -> std::path::PathBuf {
        let missing = forms::washington::review_opening_questions(
            code,
            &std::collections::BTreeMap::default(),
        )
        .unwrap();
        let yaml = missing.iter().fold(String::new(), |mut yaml, field| {
            use std::fmt::Write as _;
            writeln!(yaml, "{field:?}: Example").unwrap();
            yaml
        });
        let path = dir.join(format!("{code}.yaml"));
        std::fs::write(&path, if yaml.is_empty() { "{}\n".into() } else { yaml }).unwrap();
        path
    }

    #[test]
    fn a_review_pdf_is_checked_against_answers_pages_and_the_field_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.yaml");
        std::fs::write(&empty, "{}\n").unwrap();
        let pdf_path = dir.path().join("review.pdf");
        let code = "wa__fl_all_family_185";
        let names = forms::manifest(code).unwrap();
        std::fs::write(&pdf_path, pdf::blank_acroform(&names)).unwrap();

        let error = check("ca__mc_050", &empty, &pdf_path, true).unwrap_err();
        assert_eq!(
            error.to_string(),
            "supply a Washington family-law form code"
        );
        if !forms::washington::review_opening_questions(
            code,
            &std::collections::BTreeMap::default(),
        )
        .unwrap()
        .is_empty()
        {
            let error = check(code, &empty, &pdf_path, true).unwrap_err();
            assert!(error.to_string().starts_with("confirm these form answers"));
        }
        let answers = reviewed_answers(dir.path(), code);
        assert!(check(code, &answers, &dir.path().join("absent.pdf"), true).is_err());
        let error = check(code, &answers, &pdf_path, true)
            .unwrap_err()
            .to_string();
        assert!(!error.contains("confirm these form answers"), "{error}");

        let two_page = "wa__fl_divorce_200";
        let answers = reviewed_answers(dir.path(), two_page);
        let error = check(two_page, &answers, &pdf_path, true)
            .unwrap_err()
            .to_string();
        assert!(!error.contains("confirm these form answers"), "{error}");
    }

    #[test]
    fn each_verified_pattern_form_must_arrive_with_its_official_page_count() {
        let dir = tempfile::tempdir().unwrap();
        let pdf_path = dir.path().join("one-page.pdf");
        std::fs::write(
            &pdf_path,
            pdf::blank_acroform(&forms::manifest("wa__fl_all_family_185").unwrap()),
        )
        .unwrap();
        for (code, pages) in [
            ("wa__domestic_case_cover_sheet", 4),
            ("wa__fl_divorce_222", 5),
            ("wa__po_003", 6),
            ("wa__fl_divorce_223", 8),
            ("wa__fl_divorce_221", 9),
            ("wa__fl_divorce_201", 11),
            ("wa__fl_all_family_140", 28),
        ] {
            let answers = reviewed_answers(dir.path(), code);
            let error = check(code, &answers, &pdf_path, true)
                .unwrap_err()
                .to_string();
            assert_eq!(
                error,
                format!("review PDF has 1 pages; expected {pages}"),
                "{code}"
            );
        }
        // An existing case asks the ordinary review questions, not the opening ones.
        let empty = dir.path().join("empty.yaml");
        std::fs::write(&empty, "{}\n").unwrap();
        let code = "wa__fl_divorce_222";
        let missing =
            forms::washington::review_questions(code, &std::collections::BTreeMap::default())
                .unwrap();
        let outcome = check(code, &empty, &pdf_path, false)
            .unwrap_err()
            .to_string();
        if missing.is_empty() {
            assert_eq!(outcome, "review PDF has 1 pages; expected 5");
        } else {
            assert!(
                outcome.starts_with("confirm these form answers"),
                "{outcome}"
            );
        }
    }

    #[test]
    fn a_review_pdf_carrying_every_confirmed_answer_is_verified() {
        let dir = tempfile::tempdir().unwrap();
        let code = "wa__fl_all_family_185";
        let answers = reviewed_answers(dir.path(), code);
        let supplied = crate::answers_file::pdf_fields(
            crate::answers_file::load_answers_file(&answers).unwrap(),
        )
        .unwrap();
        let fields = forms::fill_values(code, &supplied).unwrap().unwrap();
        let blank = pdf::blank_acroform(&forms::manifest(code).unwrap());
        let pdf_path = dir.path().join("review.pdf");
        std::fs::write(&pdf_path, pdf::fill_acroform(&blank, &fields).unwrap()).unwrap();
        let verified = check(code, &answers, &pdf_path, true).unwrap();
        assert!(verified.starts_with("Verified 1 Washington review page(s)"));
    }
}
