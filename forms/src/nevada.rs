//! The Clark County Family Court Cover Sheet prints answer shapes the
//! questionnaire stores differently: one `City, State, Zip` box, US dates,
//! `YES` / `NO` radio exports, and split child names.

use std::collections::BTreeMap;

use crate::FieldMapError;

type Answers = BTreeMap<String, String>;

pub(crate) const CLARK_FAMILY_COVER_SHEET: &str = "nv__clark_family_court_cover_sheet";

const PARTIES: &[&str] = &["person__client", "person__spouse"];
const BIRTH_DATES: &[&str] = &[
    "custom_datetime__client_birth_date",
    "custom_datetime__spouse_birth_date",
];
const CHILDREN: &str = "people__children";
/// The children rows printed on the official blank.
const CHILD_ROWS: usize = 8;
const PRIOR_CASE: &str = "custom_yes_no__prior_family_case";

pub(crate) fn form_answers(
    form_code: &str,
    answers: &Answers,
) -> Result<Option<Answers>, FieldMapError> {
    match form_code {
        CLARK_FAMILY_COVER_SHEET => cover_sheet_answers(answers).map(Some),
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

fn cover_sheet_answers(answers: &Answers) -> Result<Answers, FieldMapError> {
    let mut normalized = answers.clone();
    for party in PARTIES {
        let key = format!("{party}.city_state_zip");
        if answer(answers, &key).is_none() {
            if let Some(line) = city_state_zip(answers, party) {
                normalized.insert(key, line);
            }
        }
    }
    for field in BIRTH_DATES {
        if let Some(value) = answer(answers, field) {
            normalized.insert((*field).to_string(), us_date(value));
        }
    }
    if let Some(value) = answer(answers, PRIOR_CASE) {
        let export = match value.to_ascii_lowercase().as_str() {
            "yes" | "true" => "YES",
            "no" | "false" => "NO",
            _ => return Err(invalid(PRIOR_CASE, "answer yes or no")),
        };
        normalized.insert(PRIOR_CASE.into(), export.into());
    }
    children(answers, &mut normalized)?;
    Ok(normalized)
}

/// `City, ST 89101`, with a country other than the United States appended.
fn city_state_zip(answers: &Answers, party: &str) -> Option<String> {
    let part = |name: &str| answer(answers, &format!("{party}.{name}"));
    let state_zip = [part("state"), part("zip")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let country = part("country").filter(|country| {
        !matches!(
            country.to_ascii_lowercase().as_str(),
            "us" | "usa" | "u.s." | "u.s.a." | "united states" | "united states of america"
        )
    });
    let line = [part("city"), Some(state_zip.as_str()), country]
        .into_iter()
        .flatten()
        .filter(|piece| !piece.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    (!line.is_empty()).then_some(line)
}

/// An ISO `YYYY-MM-DD` date (optionally with a time) as `MM/DD/YYYY`;
/// any other text passes through for the lawyer to review.
fn us_date(value: &str) -> String {
    let date = value.split('T').next().unwrap_or(value);
    match date.split('-').collect::<Vec<_>>().as_slice() {
        [year, month, day]
            if year.len() == 4
                && month.len() == 2
                && day.len() == 2
                && [year, month, day]
                    .iter()
                    .all(|part| part.bytes().all(|byte| byte.is_ascii_digit())) =>
        {
            format!("{month}/{day}/{year}")
        }
        _ => value.to_string(),
    }
}

/// Fill each child row's printed name parts and birth date as exact
/// answers. A row's own `given` / `middle` / `family` / `birth_date`
/// properties win; otherwise the row's `name` splits into its first word,
/// middle words, and last word. An exact answer already supplied for a
/// slot is kept.
fn children(answers: &Answers, normalized: &mut Answers) -> Result<(), FieldMapError> {
    let Some(value) = answer(answers, CHILDREN) else {
        return Ok(());
    };
    let rows: Vec<BTreeMap<String, serde_json::Value>> =
        serde_json::from_str(value).map_err(|_| invalid(CHILDREN, "enter one row per child"))?;
    if rows.len() > CHILD_ROWS {
        return Err(invalid(
            CHILDREN,
            "the cover sheet lists at most eight children; list the rest on an attachment",
        ));
    }
    for (index, row) in rows.iter().enumerate() {
        let text = |key: &str| {
            row.get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
        };
        let words: Vec<&str> = text("name")
            .map(|name| name.split_whitespace().collect())
            .unwrap_or_default();
        let split = match words.as_slice() {
            [] => (None, None, None),
            [only] => (Some((*only).to_string()), None, None),
            [given, middle @ .., family] => (
                Some((*given).to_string()),
                (!middle.is_empty()).then(|| middle.join(" ")),
                Some((*family).to_string()),
            ),
        };
        let parts = [
            ("given", text("given").map(str::to_string).or(split.0)),
            ("middle", text("middle").map(str::to_string).or(split.1)),
            ("family", text("family").map(str::to_string).or(split.2)),
            ("birth_date", text("birth_date").map(us_date)),
        ];
        for (part, value) in parts {
            let key = format!("{CHILDREN}.{index}.{part}");
            match answer(answers, &key) {
                Some(exact) if part == "birth_date" => {
                    normalized.insert(key, us_date(exact));
                }
                Some(_) => {}
                None => {
                    if let Some(value) = value {
                        normalized.insert(key, value);
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{form_answers, CLARK_FAMILY_COVER_SHEET};
    use std::collections::BTreeMap;

    fn answers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    fn normalize(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        form_answers(CLARK_FAMILY_COVER_SHEET, &answers(pairs))
            .expect("answers normalize")
            .expect("the cover sheet normalizes")
    }

    #[test]
    fn other_forms_pass_through() {
        assert!(form_answers("nv__llc_formation", &BTreeMap::new())
            .expect("no error")
            .is_none());
    }

    #[test]
    fn a_party_address_joins_into_the_single_box() {
        let out = normalize(&[
            ("person__client.city", "Las Vegas"),
            ("person__client.state", "NV"),
            ("person__client.zip", "89101"),
            ("person__client.country", "USA"),
            ("person__spouse.city", "Toronto"),
            ("person__spouse.state", "ON"),
            ("person__spouse.zip", "M5V 2T6"),
            ("person__spouse.country", "Canada"),
        ]);
        assert_eq!(out["person__client.city_state_zip"], "Las Vegas, NV 89101");
        assert_eq!(
            out["person__spouse.city_state_zip"],
            "Toronto, ON M5V 2T6, Canada"
        );
    }

    #[test]
    fn a_supplied_address_line_is_kept() {
        let out = normalize(&[
            ("person__client.city", "Las Vegas"),
            ("person__client.city_state_zip", "Henderson, NV 89002"),
        ]);
        assert_eq!(out["person__client.city_state_zip"], "Henderson, NV 89002");
    }

    #[test]
    fn birth_dates_print_in_us_order() {
        let out = normalize(&[
            ("custom_datetime__client_birth_date", "1990-04-12"),
            ("custom_datetime__spouse_birth_date", "1988-09-30T00:00:00Z"),
        ]);
        assert_eq!(out["custom_datetime__client_birth_date"], "04/12/1990");
        assert_eq!(out["custom_datetime__spouse_birth_date"], "09/30/1988");
    }

    #[test]
    fn the_prior_case_answer_takes_the_court_export() {
        assert_eq!(
            normalize(&[("custom_yes_no__prior_family_case", "no")])
                ["custom_yes_no__prior_family_case"],
            "NO"
        );
        assert_eq!(
            normalize(&[("custom_yes_no__prior_family_case", "true")])
                ["custom_yes_no__prior_family_case"],
            "YES"
        );
        assert!(form_answers(
            CLARK_FAMILY_COVER_SHEET,
            &answers(&[("custom_yes_no__prior_family_case", "maybe")])
        )
        .is_err());
    }

    #[test]
    fn child_rows_split_names_and_keep_explicit_parts() {
        let out = normalize(&[
            (
                "people__children",
                r#"[{"name":"Jules Kit Doe"},
                    {"name":"Sam Doe","given":"Samuel","birth_date":"2015-06-01"},
                    {"name":"Kit"}]"#,
            ),
            ("people__children.0.birth_date", "2012-01-02"),
        ]);
        assert_eq!(out["people__children.0.given"], "Jules");
        assert_eq!(out["people__children.0.middle"], "Kit");
        assert_eq!(out["people__children.0.family"], "Doe");
        assert_eq!(out["people__children.0.birth_date"], "01/02/2012");
        assert_eq!(out["people__children.1.given"], "Samuel");
        assert!(!out.contains_key("people__children.1.middle"));
        assert_eq!(out["people__children.1.family"], "Doe");
        assert_eq!(out["people__children.1.birth_date"], "06/01/2015");
        assert_eq!(out["people__children.2.given"], "Kit");
        assert!(!out.contains_key("people__children.2.family"));
    }

    #[test]
    fn more_children_than_printed_rows_refuses() {
        let rows = format!("[{}]", [r#"{"name":"A B"}"#; 9].join(","));
        assert!(form_answers(
            CLARK_FAMILY_COVER_SHEET,
            &answers(&[("people__children", rows.as_str())])
        )
        .is_err());
    }

    #[test]
    fn an_unreadable_child_list_is_refused_and_a_free_text_date_is_kept() {
        let refused = form_answers(
            CLARK_FAMILY_COVER_SHEET,
            &answers(&[("people__children", "two children")]),
        );
        assert!(refused.is_err());
        let out = normalize(&[
            ("custom_datetime__client_birth_date", "spring 1990"),
            ("people__children", r#"[{"name":"Kit Doe"}]"#),
            ("people__children.0.given", "Sam"),
        ]);
        assert_eq!(out["custom_datetime__client_birth_date"], "spring 1990");
        assert_eq!(out["people__children.0.given"], "Sam");
        assert_eq!(out["people__children.0.family"], "Doe");
    }
}
