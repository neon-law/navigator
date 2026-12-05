//! The official IRS PDFs split identification numbers and print paper address lines.

use std::collections::BTreeMap;

use crate::FieldMapError;

type Answers = BTreeMap<String, String>;

const W9_EIN: &str = "entity__taxpayer.ein";
const W9_SSN: &str = "person__certifying_taxpayer.ssn";
const W9_TAX_CLASS: &str = "custom_single_choice__tax_classification";
const W9_LLC: &str = "custom_single_choice__llc_classification";
const W9_FOREIGN_OWNERS: &str = "custom_yes_no__foreign_owners";

pub(crate) fn form_answers(
    form_code: &str,
    answers: &Answers,
) -> Result<Option<Answers>, FieldMapError> {
    match form_code {
        "us__form_w9" => w9_answers(answers).map(Some),
        _ => Ok(None),
    }
}

fn answer<'a>(answers: &'a Answers, field: &str) -> Option<&'a str> {
    answers
        .get(field)
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn invalid(field: &'static str, reason: &'static str) -> FieldMapError {
    FieldMapError::InvalidAnswer { field, reason }
}

fn w9_answers(answers: &Answers) -> Result<Answers, FieldMapError> {
    let mut normalized = answers.clone();
    if let Some(classification) = answer(answers, W9_TAX_CLASS)
        .or_else(|| answer(answers, "entity__taxpayer.tax_classification"))
    {
        normalized.insert(W9_TAX_CLASS.into(), classification.into());
    }
    if let Some(value) = answer(answers, W9_LLC) {
        let value = value.to_ascii_uppercase();
        if !matches!(value.as_str(), "C" | "S" | "P") {
            return Err(invalid(W9_LLC, "enter C, S, or P"));
        }
        normalized.insert(W9_LLC.into(), value);
    }
    if let Some(value) = answer(answers, W9_FOREIGN_OWNERS) {
        let value = match value {
            "yes" | "true" | "1" => "1",
            "no" | "false" | "Off" => "Off",
            _ => return Err(invalid(W9_FOREIGN_OWNERS, "enter yes or no")),
        };
        normalized.insert(W9_FOREIGN_OWNERS.into(), value.into());
    }
    if answer(answers, "address__taxpayer.city_state_zip").is_none() {
        if let (Some(city), Some(state), Some(zip)) = (
            answer(answers, "address__taxpayer.city"),
            answer(answers, "address__taxpayer.state"),
            answer(answers, "address__taxpayer.zip"),
        ) {
            normalized.insert(
                "address__taxpayer.city_state_zip".into(),
                format!("{city}, {state} {zip}"),
            );
        }
    }
    match (answer(answers, W9_EIN), answer(answers, W9_SSN)) {
        (Some(_), Some(_)) => {
            return Err(invalid(
                W9_EIN,
                "enter either an EIN or a Social Security number",
            ));
        }
        (Some(ein), None) => {
            let digits = tin_digits(W9_EIN, ein, &[2])?;
            normalized.insert("entity__taxpayer.ein_prefix".into(), digits[..2].into());
            normalized.insert("entity__taxpayer.ein_suffix".into(), digits[2..].into());
        }
        (None, Some(ssn)) => {
            let digits = tin_digits(W9_SSN, ssn, &[3, 6])?;
            for (name, part) in [
                ("first", &digits[..3]),
                ("middle", &digits[3..5]),
                ("last", &digits[5..]),
            ] {
                normalized.insert(format!("{W9_SSN}_{name}"), part.into());
            }
        }
        (None, None) => {}
    }
    Ok(normalized)
}

fn tin_digits(
    field: &'static str,
    value: &str,
    separators: &[usize],
) -> Result<String, FieldMapError> {
    let digits = if value.len() == 9 + separators.len()
        && separators
            .iter()
            .all(|index| value.as_bytes().get(*index) == Some(&b'-'))
    {
        value.replace('-', "")
    } else {
        value.to_string()
    };
    if digits.len() != 9 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid(field, "enter nine digits in the official format"));
    }
    Ok(digits)
}
