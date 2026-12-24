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
        "us__form_4626" => form_4626_answers(answers).map(Some),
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

const PART_I: &str = "schedule__part_i";
const PART_I_LINES: &[&str] = &[
    "1a", "1b", "1c", "1d", "1f", "2a", "2b", "2c", "2d", "2e", "2f", "2g", "2h", "2i", "2j", "2k",
    "2l", "2m", "2n", "2o", "2z", "4", "5",
];

fn form_4626_answers(answers: &Answers) -> Result<Answers, FieldMapError> {
    let mut normalized = answers.clone();
    for field in [
        "custom_datetime__first_year_end",
        "custom_datetime__second_year_end",
        "custom_datetime__third_year_end",
    ] {
        if let Some(value) = answer(answers, field) {
            let date = value.split('T').next().unwrap_or(value);
            let parts = date.split('-').collect::<Vec<_>>();
            let [year, month, day] = parts.as_slice() else {
                return Err(invalid(field, "enter a tax year ending date"));
            };
            if year.len() != 4
                || !year.bytes().all(|byte| byte.is_ascii_digit())
                || month.len() != 2
                || !month
                    .parse::<u8>()
                    .is_ok_and(|value| (1..=12).contains(&value))
                || day.len() != 2
                || !day
                    .parse::<u8>()
                    .is_ok_and(|value| (1..=31).contains(&value))
            {
                return Err(invalid(field, "enter a tax year ending date"));
            }
            for (suffix, part) in [("year", year), ("month", month), ("day", day)] {
                normalized.insert(format!("{field}.{suffix}"), (*part).into());
            }
        }
    }
    if let Some(value) = answer(answers, PART_I) {
        let rows: Vec<BTreeMap<String, serde_json::Value>> =
            serde_json::from_str(value).map_err(|_| {
                invalid(
                    PART_I,
                    "enter rows with a printed line number and the supplied amounts",
                )
            })?;
        let mut seen = std::collections::BTreeSet::new();
        for row in &rows {
            let line = row
                .get("line")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| invalid(PART_I, "enter the printed line number for each row"))?;
            if !PART_I_LINES.contains(&line) || !seen.insert(line) {
                return Err(invalid(
                    PART_I,
                    "provide each printed Part I line at most once",
                ));
            }
            for column in ["a", "b", "c"] {
                let field = format!("{PART_I}.{column}_{line}");
                match row.get(column) {
                    None | Some(serde_json::Value::Null) => {}
                    Some(serde_json::Value::String(value)) if value.trim().is_empty() => {}
                    Some(serde_json::Value::String(value)) => {
                        normalized.insert(field, value.trim().to_owned());
                    }
                    Some(serde_json::Value::Number(value)) => {
                        normalized.insert(field, value.to_string());
                    }
                    _ => {
                        return Err(invalid(
                            PART_I,
                            "enter an approved amount or leave it blank",
                        ))
                    }
                }
            }
        }
    }
    Ok(normalized)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn answers(fields: &[(&str, &str)]) -> Answers {
        fields
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    /// Why an answer was refused, without the field its message opens with.
    pub(crate) fn reason(result: Result<impl std::fmt::Debug, FieldMapError>) -> String {
        let error = result.unwrap_err();
        assert!(
            matches!(error, FieldMapError::InvalidAnswer { .. }),
            "{error:?}"
        );
        let message = error.to_string();
        message.split_once("`: ").unwrap().1.to_owned()
    }

    #[test]
    fn w9_normalizes_classification_owners_address_and_a_split_ssn() {
        let ssn = ["000", "00", "0000"].join("-");
        let out = form_answers(
            "us__form_w9",
            &answers(&[
                ("entity__taxpayer.tax_classification", "llc"),
                (W9_LLC, "s"),
                (W9_FOREIGN_OWNERS, "false"),
                ("address__taxpayer.city", "Exampleton"),
                ("address__taxpayer.state", "WA"),
                ("address__taxpayer.zip", "99999"),
                (W9_SSN, &ssn),
            ]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(out[W9_TAX_CLASS], "llc");
        assert_eq!(out[W9_LLC], "S");
        assert_eq!(out[W9_FOREIGN_OWNERS], "Off");
        assert_eq!(
            out["address__taxpayer.city_state_zip"],
            "Exampleton, WA 99999"
        );
        assert_eq!(out[&format!("{W9_SSN}_first")], "000");
        assert_eq!(out[&format!("{W9_SSN}_middle")], "00");
        assert_eq!(out[&format!("{W9_SSN}_last")], "0000");
        let yes = form_answers("us__form_w9", &answers(&[(W9_FOREIGN_OWNERS, "yes")]))
            .unwrap()
            .unwrap();
        assert_eq!(yes[W9_FOREIGN_OWNERS], "1");
        let partial = form_answers(
            "us__form_w9",
            &answers(&[("address__taxpayer.city", "Exampleton")]),
        )
        .unwrap()
        .unwrap();
        assert!(!partial.contains_key("address__taxpayer.city_state_zip"));
        let joined = answers(&[("address__taxpayer.city_state_zip", "Exampleton, WA 99999")]);
        assert_eq!(w9_answers(&joined).unwrap(), joined);
        assert_eq!(
            form_answers("us__form_other", &Answers::new()).unwrap(),
            None
        );
    }

    #[test]
    fn w9_refuses_unknown_choices_and_malformed_numbers() {
        let w9 = |fields: &[(&str, &str)]| form_answers("us__form_w9", &answers(fields));
        assert_eq!(reason(w9(&[(W9_LLC, "x")])), "enter C, S, or P");
        assert_eq!(
            reason(w9(&[(W9_FOREIGN_OWNERS, "maybe")])),
            "enter yes or no"
        );
        assert_eq!(
            reason(w9(&[(W9_SSN, "12-3")])),
            "enter nine digits in the official format"
        );
    }

    #[test]
    fn form_4626_splits_year_ends_and_flattens_part_i_rows() {
        let out = form_answers(
            "us__form_4626",
            &answers(&[
                ("custom_datetime__first_year_end", "2025-12-31T00:00:00Z"),
                (
                    PART_I,
                    r#"[{"line":"1a","a":" 10 ","b":5,"c":null},{"line":"2b","a":"  "}]"#,
                ),
            ]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(out["custom_datetime__first_year_end.year"], "2025");
        assert_eq!(out["custom_datetime__first_year_end.month"], "12");
        assert_eq!(out["custom_datetime__first_year_end.day"], "31");
        assert_eq!(out[&format!("{PART_I}.a_1a")], "10");
        assert_eq!(out[&format!("{PART_I}.b_1a")], "5");
        assert!(!out.contains_key(&format!("{PART_I}.c_1a")));
        assert!(!out.contains_key(&format!("{PART_I}.a_2b")));
        let no_rows = answers(&[("custom_text__name", "Example")]);
        assert_eq!(form_4626_answers(&no_rows).unwrap(), no_rows);
    }

    #[test]
    fn form_4626_refuses_bad_dates_and_rows() {
        let form = |fields: &[(&str, &str)]| form_answers("us__form_4626", &answers(fields));
        for date in ["2025-12", "25-12-31", "2025-13-01", "2025-12-32"] {
            assert_eq!(
                reason(form(&[("custom_datetime__second_year_end", date)])),
                "enter a tax year ending date"
            );
        }
        assert_eq!(
            reason(form(&[(PART_I, "nope")])),
            "enter rows with a printed line number and the supplied amounts"
        );
        assert_eq!(
            reason(form(&[(PART_I, r#"[{"a":"1"}]"#)])),
            "enter the printed line number for each row"
        );
        assert_eq!(
            reason(form(&[(PART_I, r#"[{"line":"1a"},{"line":"1a"}]"#)])),
            "provide each printed Part I line at most once"
        );
        assert_eq!(
            reason(form(&[(PART_I, r#"[{"line":"99"}]"#)])),
            "provide each printed Part I line at most once"
        );
        assert_eq!(
            reason(form(&[(PART_I, r#"[{"line":"1a","a":true}]"#)])),
            "enter an approved amount or leave it blank"
        );
    }

    #[test]
    fn w9_splits_an_employer_number_and_refuses_both_numbers() {
        let ein = ["00", "0000001"].join("-");
        let ssn = ["000", "00", "0000"].join("-");
        let out = form_answers("us__form_w9", &answers(&[(W9_EIN, &ein)]))
            .unwrap()
            .unwrap();
        assert_eq!(out["entity__taxpayer.ein_prefix"], "00");
        assert_eq!(out["entity__taxpayer.ein_suffix"], "0000001");
        assert_eq!(
            reason(form_answers(
                "us__form_w9",
                &answers(&[(W9_EIN, &ein), (W9_SSN, &ssn)])
            )),
            "enter either an EIN or a Social Security number"
        );
    }
}
