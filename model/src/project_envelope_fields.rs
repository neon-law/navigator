//! Signer-completed fields placed in absolute PDF coordinates.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldSpec {
    pub reviewed_form: Option<ReviewedForm>,
    pub fields: Vec<SignerField>,
}

/// Identifies the exact PDF against which a court's placements were reviewed.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewedForm {
    pub court_profile: String,
    pub form_id: String,
    pub revision: String,
    pub sha256: String,
}

impl ReviewedForm {
    pub fn validate(&self, bytes: &[u8]) -> Result<(), String> {
        if [&self.court_profile, &self.form_id, &self.revision]
            .into_iter()
            .any(|value| {
                value.trim().is_empty() || value.len() > 100 || value.chars().any(char::is_control)
            })
        {
            return Err("Name the court profile, form ID, and reviewed revision".into());
        }
        if crate::documents::sha256_hex(bytes) != self.sha256 {
            return Err(format!(
                "Form {} revision {} for {} has different PDF bytes; review its placements again",
                self.form_id, self.revision, self.court_profile
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    Number,
    Date,
    DateSigned,
    Phone,
    Checkbox,
    Radio,
}

impl Kind {
    #[must_use]
    pub const fn docusign_collection(self) -> &'static str {
        match self {
            Self::Text | Self::Phone => "textTabs",
            Self::Number => "numberTabs",
            Self::Date => "dateTabs",
            Self::DateSigned => "dateSignedTabs",
            Self::Checkbox => "checkboxTabs",
            Self::Radio => "radioGroupTabs",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Number => "Number",
            Self::Date => "Date",
            Self::DateSigned => "Date signed",
            Self::Phone => "Phone (validated Text)",
            Self::Checkbox => "Checkbox",
            Self::Radio => "Radio",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub page: usize,
    pub x: u32,
    pub y: u32,
}

impl Position {
    fn docusign(self) -> Value {
        json!({
            "documentId": "1",
            "pageNumber": self.page.to_string(),
            "xPosition": self.x.to_string(),
            "yPosition": self.y.to_string(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub value: String,
    pub position: Position,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub group: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignerField {
    pub role: String,
    pub kind: Kind,
    pub label: String,
    #[serde(default)]
    pub position: Option<Position>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub tooltip: Option<String>,
    #[serde(default = "required")]
    pub required: bool,
    #[serde(default)]
    pub choices: Vec<Choice>,
    #[serde(default)]
    pub when: Option<Condition>,
}

const fn required() -> bool {
    true
}

impl SignerField {
    pub fn placements(&self) -> impl Iterator<Item = (Option<&str>, Position)> {
        self.position
            .into_iter()
            .map(|position| (None, position))
            .chain(
                self.choices
                    .iter()
                    .map(|choice| (Some(choice.value.as_str()), choice.position)),
            )
    }

    /// A regular `DocuSign` signer cannot use the notary-only Phone Number
    /// tab. Use an editable text field with phone validation.
    #[must_use]
    pub fn docusign(&self) -> Value {
        if self.kind == Kind::Radio {
            return json!({
                "documentId": "1",
                "groupName": self.label,
                "radios": self.choices.iter().map(|choice| {
                    let mut radio = choice.position.docusign();
                    radio["value"] = json!(choice.value);
                    radio["required"] = json!(self.required.to_string());
                    if let Some(tooltip) = &self.tooltip {
                        radio["tooltip"] = json!(tooltip);
                    }
                    radio
                }).collect::<Vec<_>>(),
            });
        }
        let mut tab = self.position.map_or_else(|| json!({}), Position::docusign);
        tab["tabLabel"] = json!(self.label);
        tab["required"] = json!(self.required.to_string());
        if matches!(
            self.kind,
            Kind::Text | Kind::Number | Kind::Date | Kind::Phone
        ) {
            tab["locked"] = json!("false");
        }
        if let Some(width) = self.width {
            tab["width"] = json!(width.to_string());
        }
        if let Some(tooltip) = &self.tooltip {
            tab["tooltip"] = json!(tooltip);
        }
        if let Some(when) = &self.when {
            tab["conditionalParentLabel"] = json!(when.group);
            tab["conditionalParentValue"] = json!(when.value);
        }
        if self.kind == Kind::Phone {
            tab["validationPattern"] = json!(r"^\+?(?:[ .()-]*[0-9]){7,15}$");
            tab["validationMessage"] = json!("Enter a phone number with 7 to 15 digits.");
        }
        tab
    }
}

/// Validate the same field instructions for placement preview and draft creation.
pub fn validate(
    fields: &[SignerField],
    pages: usize,
    signer_exists: impl Fn(&str) -> bool,
) -> Result<(), String> {
    let mut labels = BTreeMap::new();
    for field in fields {
        let complain = |message: &str| format!("{}: {message}", field.label);
        if !signer_exists(&field.role) {
            return Err(complain("the role is not a declared signer"));
        }
        if field.label.trim().is_empty()
            || field.label.starts_with("nlsig-")
            || field.label.chars().any(char::is_control)
            || labels
                .insert((field.role.as_str(), field.label.as_str()), field)
                .is_some()
        {
            return Err(complain("use a unique field label for this signer"));
        }
        if field.kind == Kind::Radio {
            let choices: BTreeSet<_> = field
                .choices
                .iter()
                .map(|choice| choice.value.as_str())
                .collect();
            if field.position.is_some()
                || field.width.is_some()
                || field.when.is_some()
                || choices.len() < 2
                || choices.len() != field.choices.len()
                || choices.iter().any(|value| value.trim().is_empty())
            {
                return Err(complain(
                    "a radio group needs separately placed choices with unique values",
                ));
            }
        } else if field.position.is_none() || !field.choices.is_empty() || field.width == Some(0) {
            return Err(complain(
                "provide one position and a positive width when setting a width",
            ));
        }
        if field
            .placements()
            .any(|(_, position)| !(1..=pages).contains(&position.page))
        {
            return Err(complain("the position is outside the packet's page range"));
        }
    }
    for field in fields {
        if let Some(condition) = &field.when {
            let valid = labels
                .get(&(field.role.as_str(), condition.group.as_str()))
                .is_some_and(|group| {
                    group.kind == Kind::Radio
                        && group
                            .choices
                            .iter()
                            .any(|choice| choice.value == condition.value)
                });
            if !valid {
                return Err(format!(
                    "{}: the condition must name a choice in this signer's radio group",
                    field.label
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditional_fields_target_a_choice_on_the_same_signer() {
        let mut spec: FieldSpec = serde_yaml::from_str(
            "fields:\n  - role: applicant\n    kind: radio\n    label: eligibility\n    choices:\n      - {value: yes, position: {page: 1, x: 100, y: 200}}\n      - {value: no, position: {page: 1, x: 100, y: 220}}\n  - role: applicant\n    kind: phone\n    label: direct_phone\n    position: {page: 2, x: 50, y: 70}\n    when: {group: eligibility, value: yes}\n",
        ).unwrap();
        assert!(validate(&spec.fields, 2, |role| role == "applicant").is_ok());
        assert!(validate(&spec.fields, 1, |_| true).is_err());
        let phone = &spec.fields[1];
        assert_eq!(phone.kind.docusign_collection(), "textTabs");
        assert_eq!(phone.docusign()["conditionalParentLabel"], "eligibility");
        assert!(phone.docusign()["validationPattern"].as_str().is_some());
        spec.fields[1].role = "other".into();
        assert!(validate(&spec.fields, 2, |_| true).is_err());
    }

    #[test]
    fn radio_groups_render_choices_and_malformed_fields_are_refused() {
        let spec: FieldSpec = serde_yaml::from_str(
            "fields:\n  - role: applicant\n    kind: radio\n    label: plan\n    tooltip: Pick one\n    required: false\n    choices:\n      - {value: a, position: {page: 1, x: 1, y: 2}}\n      - {value: b, position: {page: 1, x: 1, y: 9}}\n  - role: applicant\n    kind: checkbox\n    label: agree\n    width: 12\n    tooltip: Tick\n    position: {page: 1, x: 5, y: 5}\n",
        )
        .unwrap();
        assert!(validate(&spec.fields, 1, |_| true).is_ok());
        let radio = spec.fields[0].docusign();
        assert_eq!(radio["groupName"], "plan");
        assert_eq!(radio["radios"][1]["value"], "b");
        assert_eq!(radio["radios"][0]["required"], "false");
        assert_eq!(radio["radios"][0]["tooltip"], "Pick one");
        let checkbox = spec.fields[1].docusign();
        assert_eq!(checkbox["width"], "12");
        assert_eq!(checkbox["tooltip"], "Tick");
        assert!(checkbox.get("locked").is_none());

        let validated = |edit: fn(&mut Vec<SignerField>)| {
            let mut fields = spec.fields.clone();
            edit(&mut fields);
            validate(&fields, 1, |role| role == "applicant")
        };
        let refused = |edit| validated(edit).unwrap_err();
        assert_eq!(
            validated(|f| f[1].when = Some(Condition {
                group: "plan".into(),
                value: "a".into(),
            })),
            Ok(())
        );
        assert!(refused(|f| f[0].role = "stranger".into()).contains("not a declared signer"));
        assert!(refused(|f| f[1].label = "plan".into()).contains("unique field label"));
        assert!(refused(|f| f[1].label = "nlsig-x".into()).contains("unique field label"));
        assert!(refused(|f| f[0].choices.truncate(1)).contains("radio group"));
        assert!(refused(|f| f[1].width = Some(0)).contains("positive width"));
        assert!(refused(|f| f[1].position = None).contains("positive width"));
        assert!(refused(|f| f[1].when = Some(Condition {
            group: "plan".into(),
            value: "zz".into(),
        }))
        .contains("agree"));
        assert!(refused(|f| f[1].position = Some(Position {
            page: 2,
            x: 10,
            y: 10
        }))
        .contains("outside the packet's page range"));
    }

    #[test]
    fn a_reviewed_form_binds_the_exact_bytes_and_identifies_its_revision() {
        let mut form = ReviewedForm {
            court_profile: "sample-court".into(),
            form_id: "SAMPLE-01".into(),
            revision: "1".into(),
            sha256: crate::documents::sha256_hex(b"synthetic-form"),
        };
        assert!(form.validate(b"synthetic-form").is_ok());
        assert!(form
            .validate(b"synthetic-revision")
            .unwrap_err()
            .contains("SAMPLE-01"));
        form.revision.clear();
        assert!(form.validate(b"synthetic-form").is_err());
    }
    #[test]
    fn every_kind_has_its_own_label_and_a_docusign_tab_collection() {
        let kinds = [
            Kind::Text,
            Kind::Number,
            Kind::Date,
            Kind::DateSigned,
            Kind::Phone,
            Kind::Checkbox,
            Kind::Radio,
        ];
        let labels: std::collections::BTreeSet<_> = kinds.iter().map(|kind| kind.label()).collect();
        assert_eq!(labels.len(), kinds.len());
        assert!(kinds
            .iter()
            .all(|kind| kind.docusign_collection().ends_with("Tabs")));
        assert_eq!(
            Kind::Phone.docusign_collection(),
            Kind::Text.docusign_collection()
        );
    }

    #[test]
    fn a_placed_field_stays_on_the_packets_pages_and_an_unplaced_one_has_no_coordinates() {
        let mut fields = serde_yaml::from_str::<FieldSpec>(
            "fields:\n  - {role: applicant, kind: text, label: note, position: {page: 2, x: 1, y: 2}}\n",
        )
        .unwrap()
        .fields;
        assert_eq!(validate(&fields, 2, |_| true), Ok(()));
        assert!(validate(&fields, 1, |_| true)
            .unwrap_err()
            .contains("outside the packet's page range"));
        assert!(fields[0].docusign().get("pageNumber").is_some());
        fields[0].position = None;
        let tab = fields[0].docusign();
        assert!(tab.get("pageNumber").is_none());
        assert_eq!(tab["tabLabel"], "note");
    }
}
