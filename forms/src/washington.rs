//! Review a Washington family-law form against its private Answers.

use std::collections::BTreeMap;

use crate::FieldMapError;

pub const CONFIDENTIAL_INFORMATION: &str = "wa__fl_all_family_001";
pub const FINANCIAL_STATEMENT: &str = "wa__gr34_financial_statement";

type Answers = BTreeMap<String, String>;

/// The published source pin and the reviewed layout of a catalogued flat blank.
#[must_use]
pub fn source_layout(code: &str) -> Option<(&'static str, &'static str)> {
    macro_rules! reviewed {
        ($($code:literal),+ $(,)?) => {
            match code {
                $($code => Some((
                    include_str!(concat!("../../templates/notations/forms/united_states/washington/family/", $code, ".source.sha256")),
                    include_str!(concat!("../../templates/notations/forms/united_states/washington/family/", $code, ".layout.toml")),
                )),)+
                _ => None,
            }
        };
    }
    reviewed!(
        "wa__domestic_case_cover_sheet",
        "wa__fl_all_family_001",
        "wa__fl_all_family_140",
        "wa__fl_all_family_185",
        "wa__fl_divorce_200",
        "wa__fl_divorce_201",
        "wa__fl_divorce_221",
        "wa__fl_divorce_222",
        "wa__fl_divorce_223",
        "wa__gr34_financial_statement",
        "wa__po_003",
    )
}

/// Whether the code names one of the Washington family-law pattern forms.
#[must_use]
pub fn is_family_form(code: &str) -> bool {
    code.starts_with("wa__fl_")
        || matches!(
            code,
            "wa__domestic_case_cover_sheet" | "wa__po_003" | FINANCIAL_STATEMENT
        )
}

const HOME: [HomeFields; 2] = [
    HomeFields {
        mailing: "address__item_4_mailing.formatted",
        residence: "address__item_4_residence.formatted",
        same: "custom_yes_no__item_4_home_same",
        listed: "custom_yes_no__item_4_home_listed",
        basis: "custom_single_choice__item_4_residence_basis",
        mailing_type: "custom_single_choice__item_4_mailing_type",
        approved: "custom_yes_no__item_4_care_of_approved",
    },
    HomeFields {
        mailing: "address__item_5_mailing.formatted",
        residence: "address__item_5_residence.formatted",
        same: "custom_yes_no__item_5_home_same",
        listed: "custom_yes_no__item_5_home_listed",
        basis: "custom_single_choice__item_5_residence_basis",
        mailing_type: "custom_single_choice__item_5_mailing_type",
        approved: "custom_yes_no__item_5_care_of_approved",
    },
];

struct HomeFields {
    mailing: &'static str,
    residence: &'static str,
    same: &'static str,
    listed: &'static str,
    basis: &'static str,
    mailing_type: &'static str,
    approved: &'static str,
}

/// The form field reserved for the clerk-assigned case number.
pub const CASE_NUMBER_FIELD: &str = "custom_text__case_number";
const PRIVATE_REASON: &str = "custom_text__item_3_privacy_reason";
const OTHER_PARTY_REASON: &str = "custom_text__item_5_unavailable_explanation";
const FUND_ACCESS: &str = "schedule__item_5_fund_access";

fn answer<'a>(answers: &'a Answers, key: &str) -> Option<&'a str> {
    answers
        .get(key)
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn yes(answers: &Answers, key: &str) -> bool {
    matches!(answer(answers, key), Some("yes" | "true"))
}

fn invalid(field: &'static str, reason: &'static str) -> FieldMapError {
    FieldMapError::InvalidAnswer { field, reason }
}

pub(crate) fn form_answers(
    code: &str,
    names: &[&str],
    answers: &Answers,
) -> Result<Option<Answers>, FieldMapError> {
    if !is_family_form(code) {
        return Ok(None);
    }
    let mut out = answers.clone();
    for name in names {
        if let Some(state) = name
            .strip_suffix(".formatted")
            .filter(|name| name.starts_with("address__"))
        {
            if let Some(address) = address_line(answers, state, name) {
                out.insert((*name).into(), address);
            }
        }
        if name.starts_with("custom_yes_no__") {
            match answer(answers, name) {
                Some("true") => {
                    out.insert((*name).into(), "yes".into());
                }
                Some("false" | "no") => {
                    out.remove(*name);
                }
                _ => {}
            }
        }
    }
    match code {
        CONFIDENTIAL_INFORMATION => {
            for key in [
                "custom_datetime__item_4_date_of_birth",
                "custom_datetime__item_5_date_of_birth",
            ] {
                if let Some(date) = answer(answers, key) {
                    let date = date.split('T').next().unwrap_or(date);
                    if let [year, month, day] = date.split('-').collect::<Vec<_>>().as_slice() {
                        out.insert(key.into(), format!("{month}/{day}/{year}"));
                    }
                }
            }
            for fields in &HOME {
                normalize_home(&mut out, fields)?;
            }
            for (yes_key, no_key) in [
                (
                    "custom_yes_no__item_2_order_yes",
                    "custom_yes_no__item_2_order_no",
                ),
                (
                    "custom_yes_no__item_3_privacy_yes",
                    "custom_yes_no__item_3_privacy_no",
                ),
                (
                    "custom_yes_no__item_4_petitioner",
                    "custom_yes_no__item_4_respondent",
                ),
                (
                    "custom_yes_no__item_5_petitioner",
                    "custom_yes_no__item_5_respondent",
                ),
            ] {
                if yes(&out, yes_key) && yes(&out, no_key) {
                    return Err(invalid(yes_key, "select one answer"));
                }
            }
        }
        FINANCIAL_STATEMENT => normalize_fund_access(&mut out)?,
        _ => {}
    }
    Ok(Some(out))
}

fn address_line(answers: &Answers, state: &str, exact: &str) -> Option<String> {
    if let Some(line) = answer(answers, exact).or_else(|| answer(answers, state)) {
        return Some(line.to_owned());
    }
    let part = |field: &str| answer(answers, &format!("{state}.{field}"));
    let street = part("line1").or_else(|| part("street"))?;
    let city = part("city")?;
    let region = part("region").or_else(|| part("state"))?;
    let postal = part("postal_code").or_else(|| part("zip"))?;
    let street =
        part("line2").map_or_else(|| street.to_owned(), |more| format!("{street}, {more}"));
    Some(format!("{street}, {city}, {region} {postal}"))
}

fn normalize_home(out: &mut Answers, fields: &HomeFields) -> Result<(), FieldMapError> {
    let care_of = answer(out, fields.mailing_type) == Some("care_of_office");
    if care_of && !yes(out, fields.approved) {
        return Err(invalid(
            fields.approved,
            "confirm the lawyer-approved office mailing address",
        ));
    }
    let basis = answer(out, fields.basis).map(str::to_owned);
    match basis.as_deref() {
        Some("same_as_mailing") => {
            out.insert(fields.same.into(), "yes".into());
            out.remove(fields.listed);
            out.remove(fields.residence);
        }
        Some("separate") => {
            out.remove(fields.same);
            out.insert(fields.listed.into(), "yes".into());
        }
        Some("no_fixed_residence") => {
            if answer(out, fields.residence).is_some() {
                return Err(invalid(
                    fields.basis,
                    "choose a listed residence or confirm no fixed residence",
                ));
            }
            out.remove(fields.same);
            out.insert(fields.listed.into(), "yes".into());
            out.insert(fields.residence.into(), "No fixed residence".into());
        }
        Some(_) => {
            return Err(invalid(
                fields.basis,
                "choose the confirmed residence status",
            ))
        }
        None => {}
    }
    if yes(out, fields.same) && yes(out, fields.listed) {
        return Err(invalid(fields.basis, "select one residence status"));
    }
    if care_of
        && (yes(out, fields.same)
            || answer(out, fields.residence)
                .zip(answer(out, fields.mailing))
                .is_some_and(|(residence, mailing)| residence.eq_ignore_ascii_case(mailing)))
    {
        return Err(invalid(
            fields.basis,
            "an office care-of mailing address cannot serve as the residence",
        ));
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FundAccess {
    asset: String,
    holder: String,
    amount: Option<serde_json::Value>,
    accessible: String,
}

fn normalize_fund_access(out: &mut Answers) -> Result<(), FieldMapError> {
    let Some(value) = answer(out, FUND_ACCESS) else {
        return Ok(());
    };
    let rows: Vec<FundAccess> = serde_json::from_str(value).map_err(|_| {
        invalid(
            FUND_ACCESS,
            "record the asset, holder, known amount and access",
        )
    })?;
    if rows.len() > 3 {
        return Err(invalid(
            FUND_ACCESS,
            "the form fits three access entries; attach additional confirmed values",
        ));
    }
    for (index, row) in rows.iter().enumerate() {
        if row.asset.trim().is_empty() || row.holder.trim().is_empty() {
            return Err(invalid(FUND_ACCESS, "each asset needs a name and a holder"));
        }
        let access = match row.accessible.as_str() {
            "yes" => "available",
            "no" => "unavailable",
            "unknown" => "access unconfirmed",
            _ => return Err(invalid(FUND_ACCESS, "mark access as yes, no or unknown")),
        };
        let position = ["first", "second", "third"][index];
        out.insert(
            format!("{FUND_ACCESS}.{position}_asset"),
            format!("{}: {} ({})", row.asset.trim(), access, row.holder.trim()),
        );
        if let Some(amount) = &row.amount {
            match amount {
                serde_json::Value::Number(number) => {
                    out.insert(
                        format!("{FUND_ACCESS}.{position}_amount"),
                        number.to_string(),
                    );
                }
                serde_json::Value::String(text) if !text.trim().is_empty() => {
                    out.insert(
                        format!("{FUND_ACCESS}.{position}_amount"),
                        text.trim().to_owned(),
                    );
                }
                serde_json::Value::Null | serde_json::Value::String(_) => {}
                _ => {
                    return Err(invalid(
                        FUND_ACCESS,
                        "record an approved amount or leave it open",
                    ))
                }
            }
        }
    }
    Ok(())
}

/// The missing Washington filing facts that still require confirmation before signing.
///
/// # Errors
/// Inconsistent or malformed Answers return a field error.
pub fn review_questions(code: &str, answers: &Answers) -> Result<Vec<&'static str>, FieldMapError> {
    let names = crate::manifest(code).unwrap_or_default();
    let normalized = form_answers(code, &names, answers)?;
    let answers = normalized.as_ref().unwrap_or(answers);
    let mut missing = Vec::new();
    let mut need = |field| {
        if answer(answers, field).is_none() {
            missing.push(field);
        }
    };
    if names.contains(&CASE_NUMBER_FIELD) {
        need(CASE_NUMBER_FIELD);
    }
    for key in [
        "custom_text__county",
        "person__petitioner.name",
        "person__respondent.name",
    ] {
        if names.contains(&key) {
            need(key);
        }
    }
    match code {
        CONFIDENTIAL_INFORMATION => {
            for key in [
                "person__item_1_preparer.name",
                "person__item_4_party.name",
                "custom_datetime__item_4_date_of_birth",
                HOME[0].mailing,
            ] {
                need(key);
            }
            if yes(answers, "custom_yes_no__item_2_order_yes") {
                need("person__item_2_protected_person.name");
            }
            if yes(answers, "custom_yes_no__item_3_privacy_yes") {
                need(PRIVATE_REASON);
            }
            if !yes(answers, HOME[0].same) {
                need(HOME[0].residence);
            }
            if answer(answers, OTHER_PARTY_REASON).is_none() {
                for key in [
                    "person__item_5_party.name",
                    "custom_datetime__item_5_date_of_birth",
                    HOME[1].mailing,
                ] {
                    need(key);
                }
                if !yes(answers, HOME[1].same) {
                    need(HOME[1].residence);
                }
            }
            for (yes_key, no_key) in [
                (
                    "custom_yes_no__item_2_order_yes",
                    "custom_yes_no__item_2_order_no",
                ),
                (
                    "custom_yes_no__item_3_privacy_yes",
                    "custom_yes_no__item_3_privacy_no",
                ),
                (
                    "custom_yes_no__item_4_petitioner",
                    "custom_yes_no__item_4_respondent",
                ),
            ] {
                if !yes(answers, yes_key) && !yes(answers, no_key) {
                    missing.push(yes_key);
                }
            }
        }
        FINANCIAL_STATEMENT => {
            for key in [
                "custom_text__caption",
                "person__item_1_applicant.name",
                "custom_usd__item_3_total_income",
                "custom_usd__item_5_asset_total",
                "custom_usd__item_6_household_expenses",
                "custom_usd__item_7_other_expenses",
                "custom_usd__item_8_other_debts",
            ] {
                need(key);
            }
        }
        "wa__fl_divorce_200" => {
            need("address__item_service_mailing.formatted");
            need("address__item_filing_mailing.formatted");
        }
        "wa__fl_divorce_222" | "wa__fl_all_family_185" => {
            need("custom_datetime__item_2_hearing_date");
            need("custom_text__item_2_hearing_time");
            need("address__item_2_court_address.formatted");
        }
        _ => {}
    }
    Ok(missing)
}

/// Review a new filing before the clerk assigns its case number.
///
/// # Errors
/// Inconsistent or malformed Answers return a field error.
pub fn review_opening_questions(
    code: &str,
    answers: &Answers,
) -> Result<Vec<&'static str>, FieldMapError> {
    let mut missing = review_questions(code, answers)?;
    missing.retain(|field| *field != CASE_NUMBER_FIELD);
    Ok(missing)
}
