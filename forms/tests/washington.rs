use std::collections::BTreeMap;

use forms::washington::{
    review_opening_questions, review_questions, CONFIDENTIAL_INFORMATION, FINANCIAL_STATEMENT,
};

fn answers(fields: &[(&str, &str)]) -> BTreeMap<String, String> {
    fields
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect()
}

#[test]
fn cif_uses_an_approved_office_for_mail_and_a_separate_residence_status() {
    let mut fixture = answers(&[
        ("address__item_4_mailing.line1", "c/o Example Firm"),
        ("address__item_4_mailing.city", "Example"),
        ("address__item_4_mailing.region", "WA"),
        ("address__item_4_mailing.postal_code", "00000"),
        (
            "custom_single_choice__item_4_mailing_type",
            "care_of_office",
        ),
        (
            "custom_single_choice__item_4_residence_basis",
            "no_fixed_residence",
        ),
    ]);
    assert!(forms::fill_values(CONFIDENTIAL_INFORMATION, &fixture).is_err());

    fixture.insert(
        "custom_yes_no__item_4_care_of_approved".into(),
        "yes".into(),
    );
    let filled = forms::fill_values(CONFIDENTIAL_INFORMATION, &fixture)
        .unwrap()
        .unwrap();
    assert_eq!(
        filled["address__item_4_mailing.formatted"],
        "c/o Example Firm, Example, WA 00000"
    );
    assert_eq!(
        filled["address__item_4_residence.formatted"],
        "No fixed residence"
    );
    assert_eq!(filled["custom_yes_no__item_4_home_listed"], "yes");
    assert!(!filled.contains_key("custom_yes_no__item_4_home_same"));
    assert!(forms::fill_values("wa__fl_divorce_200", &fixture)
        .unwrap()
        .unwrap()
        .is_empty());

    fixture.insert(
        "custom_single_choice__item_4_residence_basis".into(),
        "same_as_mailing".into(),
    );
    assert!(forms::fill_values(CONFIDENTIAL_INFORMATION, &fixture).is_err());
}

#[test]
fn cif_lists_missing_facts_and_accepts_a_confirmed_unavailability_explanation() {
    let mut fixture = answers(&[
        ("custom_text__case_number", "EXAMPLE-A"),
        ("custom_text__county", "Example County"),
        ("person__item_1_preparer.name", "Example Preparer"),
        ("person__item_4_party.name", "Example Party"),
        ("custom_datetime__item_4_date_of_birth", "1990-01-01"),
        ("custom_yes_no__item_4_petitioner", "yes"),
        ("custom_yes_no__item_2_order_no", "yes"),
        ("custom_yes_no__item_3_privacy_no", "yes"),
        ("address__item_4_mailing.formatted", "Example Mailbox"),
        (
            "custom_single_choice__item_4_residence_basis",
            "same_as_mailing",
        ),
    ]);
    let missing = review_questions(CONFIDENTIAL_INFORMATION, &fixture).unwrap();
    assert!(missing.contains(&"person__item_5_party.name"));
    assert!(missing.contains(&"address__item_5_mailing.formatted"));

    fixture.insert(
        "custom_text__item_5_unavailable_explanation".into(),
        "The preparer confirms the other party's information is unavailable.".into(),
    );
    assert!(review_questions(CONFIDENTIAL_INFORMATION, &fixture)
        .unwrap()
        .is_empty());
    fixture.insert("custom_yes_no__item_2_order_yes".into(), "yes".into());
    assert!(review_questions(CONFIDENTIAL_INFORMATION, &fixture).is_err());
}

#[test]
fn an_opening_summons_can_leave_the_case_number_blank() {
    let fixture = answers(&[
        ("custom_text__county", "Example County"),
        ("person__petitioner.name", "Example Petitioner"),
        ("person__respondent.name", "Example Respondent"),
        (
            "address__item_service_mailing.formatted",
            "Example Service Mailbox",
        ),
        (
            "address__item_filing_mailing.formatted",
            "Example Filing Mailbox",
        ),
    ]);
    let code = "wa__fl_divorce_200";
    assert!(review_questions(code, &fixture)
        .unwrap()
        .contains(&"custom_text__case_number"));
    assert!(review_opening_questions(code, &fixture).unwrap().is_empty());

    let mut incomplete = fixture;
    incomplete.remove("person__petitioner.name");
    assert_eq!(
        review_opening_questions(code, &incomplete).unwrap(),
        ["person__petitioner.name"]
    );
}

#[test]
fn gr34_preserves_confirmed_zero_and_never_invents_balances() {
    let fixture = answers(&[
        ("custom_usd__item_3_total_income", "0"),
        ("custom_usd__item_6_household_expenses", "45"),
        ("custom_usd__item_8_other_debts", "12"),
        (
            "schedule__item_5_fund_access",
            r#"[{"asset":"Savings","holder":"Another person","amount":null,"accessible":"no"},{"asset":"Cash","holder":"Applicant","amount":0,"accessible":"yes"}]"#,
        ),
    ]);
    let output = forms::fill_values(FINANCIAL_STATEMENT, &fixture)
        .unwrap()
        .unwrap();
    assert_eq!(output["custom_usd__item_3_total_income"], "0");
    assert_eq!(output["custom_usd__item_6_household_expenses"], "45");
    assert_eq!(output["custom_usd__item_8_other_debts"], "12");
    assert_eq!(
        output["schedule__item_5_fund_access.first_asset"],
        "Savings: unavailable (Another person)"
    );
    assert!(!output.contains_key("schedule__item_5_fund_access.first_amount"));
    assert_eq!(output["schedule__item_5_fund_access.second_amount"], "0");
    assert!(review_questions(FINANCIAL_STATEMENT, &fixture)
        .unwrap()
        .contains(&"custom_usd__item_5_asset_total"));
}

#[test]
fn cif_asks_for_what_each_yes_answer_needs() {
    let missing = review_questions(
        CONFIDENTIAL_INFORMATION,
        &answers(&[
            ("custom_yes_no__item_2_order_yes", "yes"),
            ("custom_yes_no__item_3_privacy_yes", "yes"),
        ]),
    )
    .unwrap();
    for needed in [
        "person__item_2_protected_person.name",
        "custom_text__item_3_privacy_reason",
        "address__item_4_residence.formatted",
        "address__item_5_residence.formatted",
        "custom_yes_no__item_4_petitioner",
    ] {
        assert!(missing.contains(&needed), "{needed}: {missing:?}");
    }
    assert!(!missing.contains(&"custom_yes_no__item_2_order_yes"));
}
