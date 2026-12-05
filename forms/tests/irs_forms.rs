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
