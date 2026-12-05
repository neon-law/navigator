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
            "statewide_forms": statewide,
            "local_filing": {
                "county": self.county,
                "provider": self.filing_provider,
                "fee_cents": self.filing_fee_cents,
            },
        }))?)
    }
}

pub(super) fn check(code: &str, answers_file: &Path, pdf_file: &Path) -> Result<String> {
    ensure!(
        forms::washington::is_family_form(code),
        "supply a Washington family-law form code"
    );
    let mut expected_names = forms::manifest(code).context("form has no field manifest")?;
    let answers =
        crate::answers_file::pdf_fields(crate::answers_file::load_answers_file(answers_file)?)?;
    let missing = forms::washington::review_questions(code, &answers)?;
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
