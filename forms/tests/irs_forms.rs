use std::collections::BTreeMap;

#[test]
fn w9_keeps_the_entity_fields_and_splits_only_its_selected_tin() {
    let form = forms::get("us__form_w9").unwrap().expect("catalogued W-9");
    assert_eq!(form.origin_url, "https://www.irs.gov/pub/irs-pdf/fw9.pdf");
    let answers = BTreeMap::from([
        (
            "entity__taxpayer.name".into(),
            "Example Manufacturing".into(),
        ),
        ("entity__taxpayer.tax_classification".into(), "llc".into()),
        (
            "custom_single_choice__llc_classification".into(),
            "p".into(),
        ),
        ("address__taxpayer.street".into(), "Example Avenue".into()),
        ("address__taxpayer.city".into(), "Example City".into()),
        ("address__taxpayer.state".into(), "NV".into()),
        ("address__taxpayer.zip".into(), "00123".into()),
        (
            "entity__taxpayer.ein".into(),
            format!("{}-{}", "00", "0000000"),
        ),
    ]);
    let fields = forms::fill_values(form.code, &answers).unwrap().unwrap();
    assert_eq!(fields["entity__taxpayer.name"], "Example Manufacturing");
    assert_eq!(fields["custom_single_choice__tax_classification"], "llc");
    assert_eq!(fields["custom_single_choice__llc_classification"], "P");
    assert_eq!(
        fields["address__taxpayer.city_state_zip"],
        "Example City, NV 00123"
    );
    assert_eq!(fields["entity__taxpayer.ein_prefix"], "00");
    assert_eq!(fields["entity__taxpayer.ein_suffix"], "0000000");
    assert!(!fields.contains_key("entity__taxpayer.business_name"));
    assert!(!fields
        .keys()
        .any(|name| name.starts_with("person__certifying_taxpayer.ssn")));
}

#[test]
fn w9_refuses_a_second_tin_and_never_includes_it_in_the_error() {
    let claimed_ssn = ["000", "00", "0000"].join("-");
    let answers = BTreeMap::from([
        (
            "entity__taxpayer.ein".into(),
            format!("{}-{}", "00", "0000000"),
        ),
        (
            "person__certifying_taxpayer.ssn".into(),
            claimed_ssn.clone(),
        ),
    ]);
    let error = forms::fill_values("us__form_w9", &answers)
        .unwrap_err()
        .to_string();
    assert!(error.contains("enter either an EIN"));
    assert!(!error.contains(&claimed_ssn));
}

#[test]
fn form_4626_preserves_the_confirmed_years_and_part_i_columns() {
    let code = "us__form_4626";
    let form = forms::get(code)
        .unwrap()
        .expect("catalogued 2025 Form 4626");
    assert_eq!(
        form.origin_url,
        "https://www.irs.gov/pub/irs-prior/f4626--2025.pdf"
    );
    let answers = BTreeMap::from([
        ("entity__client.name".into(), "Example Manufacturing".into()),
        (
            "custom_datetime__first_year_end".into(),
            "2025-12-31".into(),
        ),
        (
            "schedule__part_i".into(),
            r#"[{"line":"1a","a":"15","b":"0","c":"-3"}]"#.into(),
        ),
        ("custom_yes_no__above_threshold".into(), "no".into()),
    ]);
    let fields = forms::fill_values(code, &answers).unwrap().unwrap();
    assert_eq!(fields["custom_datetime__first_year_end.month"], "12");
    assert_eq!(fields["custom_datetime__first_year_end.day"], "31");
    assert_eq!(fields["custom_datetime__first_year_end.year"], "2025");
    assert_eq!(fields["schedule__part_i.a_1a"], "15");
    assert_eq!(fields["schedule__part_i.b_1a"], "0");
    assert_eq!(fields["schedule__part_i.c_1a"], "-3");
    assert!(!fields.contains_key("schedule__part_i.a_1b"));
    assert_eq!(fields["custom_yes_no__above_threshold"], "no");
}

#[test]
fn a_w9_with_half_an_address_prints_no_city_line() {
    let answers = BTreeMap::from([("address__taxpayer.city".into(), "Example City".into())]);
    let fields = forms::fill_values("us__form_w9", &answers)
        .unwrap()
        .unwrap();
    assert!(!fields.contains_key("address__taxpayer.city_state_zip"));
}

#[test]
fn an_answer_a_form_cannot_print_refuses_the_whole_fill() {
    let answers = BTreeMap::from([
        (
            "custom_single_choice__llc_classification".into(),
            "Z".into(),
        ),
        ("people__trustees".into(), "not a list".into()),
    ]);
    for form in ["us__form_w9", "nv__business_trust_formation"] {
        assert!(forms::fill_values(form, &answers).is_err(), "{form}");
    }
    assert!(forms::fill_values("not_a_vendored_form", &answers)
        .unwrap()
        .is_none());
}
