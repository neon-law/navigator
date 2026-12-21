//! Workflow specs that the workspace ships. Loaded at compile time
//! via `include_str!` so binaries don't have to read template + spec
//! files off disk at boot — they're part of the crate.
//!
//! Each bundled template has a paired
//! `workflows/specs/<code>.yaml` carrying the *same* `workflow:` and
//! `questionnaire:` blocks that live in its markdown frontmatter
//! today. The standalone YAML is the format `cli scaffold` will
//! generate first; the template markdown keeps the rendering body
//! (and, for now, a mirrored copy of the spec that the integrity test
//! pins against).
//!
//! Adding a new workflow: drop a notation template under
//! `templates/notations/forms/...` or `templates/notations/neon_law/...`,
//! write the same `workflow:` + `questionnaire:` blocks into
//! `workflows/specs/<code>.yaml`, and add the file to
//! [`BUNDLED_SPEC_YAML`] below. Project-scoped letters declare their own
//! workflow in the pinned body; body-only overrides retain the shared catalog
//! workflow through [`catalog_spec_yaml`]. The coherence test in
//! `workflows/tests/spec_coherence.rs` catches any drift between standalone
//! YAML and its template frontmatter.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::spec::{QuestionnaireSpec, StateName, WorkflowSpec, WorkflowSpecError};

/// Raw markdown body for the onboarding-letter notation template. Used
/// by the rendering layer (`views::notation::render_filled_in`) and
/// the integrity / coherence tests; the workflow spec itself now
/// loads from [`RETAINER_INTAKE_SPEC_YAML`].
pub const RETAINER_INTAKE_TEMPLATE: &str =
    include_str!("../../templates/notations/neon_law/onboarding__letter.md");

/// Standalone YAML carrying both `questionnaire:` and `workflow:`
/// blocks for the onboarding-letter intake template.
pub const RETAINER_INTAKE_SPEC_YAML: &str = include_str!("../specs/onboarding__letter.yaml");

/// Shared questionnaire/workflow every *project-scoped* onboarding letter
/// (`onboarding__letter_*`) rides via [`catalog_spec_yaml`]. It differs from
/// the generic intake spec by the `custom_single_choice__governing_law`
/// question — the fillable governing-law clause every scoped letter now
/// carries (#363). Project-scoped letters vary only in their legal prose, so one
/// spec covers all of them rather than a per-letter copy.
pub const RETAINER_SCOPED_SPEC_YAML: &str = include_str!("../specs/onboarding__letter_scoped.yaml");

/// Welcome-email workflow spec. Lives outside [`BUNDLED_SPEC_YAML`]
/// because the welcome flow is a notification, not a legal-document
/// notation — the N-family lint rules (lawyer_review required, state
/// names map to question codes) assume the latter and don't apply.
/// The worker reads this constant directly when handling the
/// `onboarding__welcome` notation.
pub const WELCOME_SPEC_YAML: &str = include_str!("../specs/onboarding__welcome.yaml");

/// Parsed welcome workflow spec.
#[must_use]
pub fn welcome_spec() -> WorkflowSpec {
    workflow_spec_from_yaml(WELCOME_SPEC_YAML)
        .expect("welcome spec is bundled; its workflow block must parse")
}

/// Workshop completion certificate workflow spec. Like the welcome flow
/// it lives outside [`BUNDLED_SPEC_YAML`] — it's a notification, not a
/// legal-document notation, so the N-family lint rules don't apply.
/// `BEGIN --requested--> email_send__certificate --email_sent--> END`.
pub const WORKSHOP_CERTIFICATE_SPEC_YAML: &str =
    include_str!("../specs/workshop__certificate.yaml");

/// Parsed workshop-certificate workflow spec.
#[must_use]
pub fn workshop_certificate_spec() -> WorkflowSpec {
    workflow_spec_from_yaml(WORKSHOP_CERTIFICATE_SPEC_YAML)
        .expect("workshop certificate spec is bundled; its workflow block must parse")
}

/// Every bundled spec keyed by its template `code`. Wired up so
/// callers (and `cli scaffold`) can locate the YAML by code without
/// reaching into the filesystem.
pub const BUNDLED_SPEC_YAML: &[(&str, &str)] = &[
    ("mutual_nda", include_str!("../specs/mutual_nda.yaml")),
    ("one_way_nda", include_str!("../specs/one_way_nda.yaml")),
    (
        "advisor_agreement",
        include_str!("../specs/advisor_agreement.yaml"),
    ),
    (
        "master_services_agreement",
        include_str!("../specs/master_services_agreement.yaml"),
    ),
    (
        "employee_offer_letter",
        include_str!("../specs/employee_offer_letter.yaml"),
    ),
    (
        "business_associate_agreement",
        include_str!("../specs/business_associate_agreement.yaml"),
    ),
    ("dpa_us", include_str!("../specs/dpa_us.yaml")),
    ("dpa_global", include_str!("../specs/dpa_global.yaml")),
    (
        "privacy_policy",
        include_str!("../specs/privacy_policy.yaml"),
    ),
    ("basic_will", include_str!("../specs/basic_will.yaml")),
    ("onboarding__letter", RETAINER_INTAKE_SPEC_YAML),
    (
        "nv__llc_formation",
        include_str!("../specs/nv__llc_formation.yaml"),
    ),
    (
        "nv__profit_corp_formation",
        include_str!("../specs/nv__profit_corp_formation.yaml"),
    ),
    (
        "nv__business_trust_formation",
        include_str!("../specs/nv__business_trust_formation.yaml"),
    ),
    (
        "offboarding__letter",
        include_str!("../specs/offboarding__letter.yaml"),
    ),
    (
        "memo__contract_review",
        include_str!("../specs/memo__contract_review.yaml"),
    ),
    (
        "nv__dissolution",
        include_str!("../specs/nv__dissolution.yaml"),
    ),
    (
        "nv__annual_report",
        include_str!("../specs/nv__annual_report.yaml"),
    ),
    (
        "nv__modified_business_tax",
        include_str!("../specs/nv__modified_business_tax.yaml"),
    ),
    (
        "nv__nonprofit_501c3_formation",
        include_str!("../specs/nv__nonprofit_501c3_formation.yaml"),
    ),
    ("us__form_990", include_str!("../specs/us__form_990.yaml")),
    (
        "nv__charitable_solicitation_registration",
        include_str!("../specs/nv__charitable_solicitation_registration.yaml"),
    ),
    (
        "us__naturalization",
        include_str!("../specs/us__naturalization.yaml"),
    ),
    (
        "us__h1b_petition",
        include_str!("../specs/us__h1b_petition.yaml"),
    ),
    (
        "ca__name_change_petition",
        include_str!("../specs/ca__name_change_petition.yaml"),
    ),
    (
        "ca__name_change_attachment",
        include_str!("../specs/ca__name_change_attachment.yaml"),
    ),
    (
        "ca__name_change_order_to_show_cause",
        include_str!("../specs/ca__name_change_order_to_show_cause.yaml"),
    ),
    (
        "ca__name_change_decree",
        include_str!("../specs/ca__name_change_decree.yaml"),
    ),
    (
        "ca__civil_case_cover_sheet",
        include_str!("../specs/ca__civil_case_cover_sheet.yaml"),
    ),
    (
        "ca__gender_identity_name_change_petition",
        include_str!("../specs/ca__gender_identity_name_change_petition.yaml"),
    ),
    (
        "ca__gender_identity_name_change_order_to_show_cause",
        include_str!("../specs/ca__gender_identity_name_change_order_to_show_cause.yaml"),
    ),
    (
        "ca__gender_identity_name_change_decree",
        include_str!("../specs/ca__gender_identity_name_change_decree.yaml"),
    ),
    (
        "ca__gender_recognition_petition",
        include_str!("../specs/ca__gender_recognition_petition.yaml"),
    ),
    (
        "ca__gender_recognition_order",
        include_str!("../specs/ca__gender_recognition_order.yaml"),
    ),
    (
        "nv__adult_name_change_petition",
        include_str!("../specs/nv__adult_name_change_petition.yaml"),
    ),
    (
        "nv__dv_protection_order_application",
        include_str!("../specs/nv__dv_protection_order_application.yaml"),
    ),
    (
        "wa__benton_county_declaration",
        include_str!("../specs/wa__benton_county_declaration.yaml"),
    ),
];

/// Look up the bundled standalone YAML for `code`. Returns `None`
/// if no bundled spec carries that code.
#[must_use]
pub fn bundled_spec_yaml(code: &str) -> Option<&'static str> {
    BUNDLED_SPEC_YAML
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, y)| *y)
}

/// Resolve the questionnaire/workflow spec for a template in the seeded
/// catalog.
///
/// Most templates have their own standalone YAML in [`BUNDLED_SPEC_YAML`].
/// Seeded templates can also carry their spec in their Markdown frontmatter.
/// A project-scoped onboarding-letter variant (`onboarding__letter_<something>`)
/// intentionally shares the [`RETAINER_SCOPED_SPEC_YAML`]
/// questionnaire/workflow: its legal prose varies per matter, but the intake,
/// fillable governing-law question, and review/signature path stay the same
/// until one needs a distinct questionnaire.
#[must_use]
pub fn catalog_spec_yaml(code: &str) -> Option<&'static str> {
    bundled_spec_yaml(code)
        .or_else(|| store::seed::seeded_template_markdown(code).and_then(extract_frontmatter))
        .or_else(|| {
            code.strip_prefix("onboarding__letter_")
                .map(|_| RETAINER_SCOPED_SPEC_YAML)
        })
}

/// Parsed `retainer_intake` workflow spec, sourced from the
/// standalone YAML.
#[must_use]
pub fn retainer_intake_spec() -> WorkflowSpec {
    workflow_spec_from_yaml(RETAINER_INTAKE_SPEC_YAML)
        .expect("retainer spec is bundled; its workflow block must parse")
}

/// Parsed `retainer_intake` questionnaire spec, sourced from the
/// standalone YAML.
#[must_use]
pub fn retainer_intake_questionnaire() -> QuestionnaireSpec {
    questionnaire_spec_from_yaml(RETAINER_INTAKE_SPEC_YAML)
        .expect("retainer spec is bundled; its questionnaire block must parse")
}

/// Parse a standalone spec YAML (containing `workflow:` and
/// optionally `questionnaire:`) and return the workflow spec.
pub fn workflow_spec_from_yaml(yaml: &str) -> Result<WorkflowSpec, WorkflowSpecError> {
    let wrapper: WorkflowFrontmatter = serde_yaml::from_value(normalized_yaml(yaml)?)
        .map_err(|error| WorkflowSpecError::Yaml(error.to_string()))?;
    wrapper.workflow.validate()?;
    Ok(wrapper.workflow)
}

/// Normalize authored frontmatter, including the empty terminal END rows.
fn normalized_yaml(yaml: &str) -> Result<serde_yaml::Value, WorkflowSpecError> {
    let mut value: serde_yaml::Value =
        serde_yaml::from_str(yaml).map_err(|error| WorkflowSpecError::Yaml(error.to_string()))?;
    rules::normalize_value(&mut value).map_err(WorkflowSpecError::Yaml)?;
    // Authored maps may name END as a target without spelling out its empty
    // terminal row. Supply that row before the strict runtime-spec validation;
    // every other transition target must still be explicitly declared.
    for block in ["questionnaire", "workflow"] {
        if let Some(states) = value
            .get_mut(block)
            .and_then(serde_yaml::Value::as_mapping_mut)
        {
            states
                .entry(serde_yaml::Value::String(StateName::END.into()))
                .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
        }
    }
    Ok(value)
}

/// Parse an authored questionnaire and validate its complete linear `_` chain.
pub fn questionnaire_spec_from_yaml(yaml: &str) -> Result<QuestionnaireSpec, WorkflowSpecError> {
    let wrapper: QuestionnaireFrontmatter = serde_yaml::from_value(normalized_yaml(yaml)?)
        .map_err(|error| WorkflowSpecError::Yaml(error.to_string()))?;
    wrapper.questionnaire.validate()?;
    Ok(wrapper.questionnaire)
}

/// Parse the optional `prompts:` map from a standalone spec YAML.
pub fn prompt_overrides_from_yaml(
    yaml: &str,
) -> Result<BTreeMap<String, String>, WorkflowSpecError> {
    let wrapper: PromptFrontmatter = serde_yaml::from_value(normalized_yaml(yaml)?)
        .map_err(|error| WorkflowSpecError::Yaml(error.to_string()))?;
    Ok(wrapper.prompts)
}

/// Parse the optional `audiences:` map from a standalone spec YAML.
pub fn audiences_from_yaml(yaml: &str) -> Result<BTreeMap<String, String>, WorkflowSpecError> {
    let wrapper: AudienceFrontmatter = serde_yaml::from_value(normalized_yaml(yaml)?)
        .map_err(|error| WorkflowSpecError::Yaml(error.to_string()))?;
    Ok(wrapper.audiences)
}

/// Parse the optional `choices:` map from a standalone spec YAML.
pub fn choices_from_yaml(
    yaml: &str,
) -> Result<BTreeMap<String, BTreeMap<String, String>>, WorkflowSpecError> {
    store::question_registry::choice_labels_from_yaml(yaml).map_err(WorkflowSpecError::Yaml)
}

/// Extract the `workflow:` block from a notation template's YAML
/// frontmatter and parse it as a [`WorkflowSpec`]. Used by the
/// integrity / shape-lock tests, which validate that every template's
/// frontmatter is structurally coherent regardless of whether
/// production code reads from the markdown or the standalone YAML.
pub fn workflow_spec_from_template(markdown: &str) -> Result<WorkflowSpec, WorkflowSpecError> {
    let frontmatter = extract_frontmatter(markdown)
        .ok_or_else(|| WorkflowSpecError::Yaml("template has no YAML frontmatter".into()))?;
    workflow_spec_from_yaml(frontmatter)
}

/// Whether a notation template's markdown frontmatter carries a
/// `questionnaire:` block at all — distinct from whether that block is
/// *valid*. A project-scoped template may override only the document body
/// (frontmatter with no `questionnaire:`, or no frontmatter), in which case
/// the bundled questionnaire still drives intake; a scoped template that does
/// carry a `questionnaire:` block owns its own intake, and a malformed one
/// still surfaces its parse error rather than silently falling back.
#[must_use]
pub fn template_has_questionnaire(markdown: &str) -> bool {
    let Some(frontmatter) = extract_frontmatter(markdown) else {
        return false;
    };
    serde_yaml::from_str::<serde_yaml::Value>(frontmatter)
        .is_ok_and(|value| value.get("questionnaire").is_some())
}

/// Extract the `questionnaire:` block from a notation template's
/// YAML frontmatter and parse it as a [`QuestionnaireSpec`].
pub fn questionnaire_spec_from_template(
    markdown: &str,
) -> Result<QuestionnaireSpec, WorkflowSpecError> {
    let frontmatter = extract_frontmatter(markdown)
        .ok_or_else(|| WorkflowSpecError::Yaml("template has no YAML frontmatter".into()))?;
    questionnaire_spec_from_yaml(frontmatter)
}

/// Extract the optional `prompts:` map from a notation template's
/// YAML frontmatter.
pub fn prompt_overrides_from_template(
    markdown: &str,
) -> Result<BTreeMap<String, String>, WorkflowSpecError> {
    let frontmatter = extract_frontmatter(markdown)
        .ok_or_else(|| WorkflowSpecError::Yaml("template has no YAML frontmatter".into()))?;
    prompt_overrides_from_yaml(frontmatter)
}

/// Extract the optional `audiences:` map from a notation template's
/// YAML frontmatter.
pub fn audiences_from_template(
    markdown: &str,
) -> Result<BTreeMap<String, String>, WorkflowSpecError> {
    let frontmatter = extract_frontmatter(markdown)
        .ok_or_else(|| WorkflowSpecError::Yaml("template has no YAML frontmatter".into()))?;
    audiences_from_yaml(frontmatter)
}

/// Extract the optional `choices:` map from a notation template's YAML
/// frontmatter.
pub fn choices_from_template(
    markdown: &str,
) -> Result<BTreeMap<String, BTreeMap<String, String>>, WorkflowSpecError> {
    let frontmatter = extract_frontmatter(markdown)
        .ok_or_else(|| WorkflowSpecError::Yaml("template has no YAML frontmatter".into()))?;
    choices_from_yaml(frontmatter)
}

#[derive(Deserialize)]
struct WorkflowFrontmatter {
    workflow: WorkflowSpec,
}

#[derive(Deserialize)]
struct QuestionnaireFrontmatter {
    questionnaire: QuestionnaireSpec,
}

#[derive(Deserialize)]
struct PromptFrontmatter {
    #[serde(default)]
    prompts: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct AudienceFrontmatter {
    #[serde(default)]
    audiences: BTreeMap<String, String>,
}

fn extract_frontmatter(contents: &str) -> Option<&str> {
    let after_open = contents.strip_prefix("---\n")?;
    if let Some(end) = after_open.find("\n---\n") {
        return Some(&after_open[..end]);
    }
    after_open.strip_suffix("\n---")
}

#[cfg(test)]
mod tests {
    use super::{
        bundled_spec_yaml, catalog_spec_yaml, choices_from_template, choices_from_yaml,
        prompt_overrides_from_template, prompt_overrides_from_yaml,
        questionnaire_spec_from_template, questionnaire_spec_from_yaml,
        retainer_intake_questionnaire, retainer_intake_spec, template_has_questionnaire,
        workflow_spec_from_template, workflow_spec_from_yaml, RETAINER_INTAKE_SPEC_YAML,
        RETAINER_INTAKE_TEMPLATE, RETAINER_SCOPED_SPEC_YAML,
    };
    use crate::spec::StateName;

    const GOVERNING_LAW_PROMPT: &str = "Which state's law governs this engagement? Nevada, unless the Firm has agreed otherwise; California and Washington are the alternatives available.";

    #[test]
    fn audiences_read_from_frontmatter_closed_at_the_end_of_the_file() {
        let audiences =
            super::audiences_from_template("---\naudiences:\n  client_review__trust: client\n---")
                .unwrap();
        assert_eq!(audiences["client_review__trust"], "client");
        assert!(
            super::audiences_from_template("---\ntitle: Synthetic\n---\nBody")
                .unwrap()
                .is_empty()
        );
        for missing in [
            super::audiences_from_template("No frontmatter").map(|_| ()),
            questionnaire_spec_from_template("No frontmatter").map(|_| ()),
        ] {
            assert!(missing
                .unwrap_err()
                .to_string()
                .contains("template has no YAML frontmatter"));
        }
        assert!(super::audiences_from_yaml("audiences: [not, a, map]").is_err());
    }

    #[test]
    fn mutual_nda_renders_after_lawyer_review_and_waits_for_signatures() {
        let template = include_str!("../../templates/notations/neon_law/mutual_nda.md");
        let catalog = bundled_spec_yaml("mutual_nda").expect("bundled mutual NDA");
        let template_workflow = workflow_spec_from_template(template).expect("template workflow");
        let catalog_workflow = workflow_spec_from_yaml(catalog).expect("catalog workflow");
        for workflow in [template_workflow, catalog_workflow] {
            for (state, event, expected) in [
                ("lawyer_review", "approved", "generate_pdf__mutual_nda_pdf"),
                (
                    "generate_pdf__mutual_nda_pdf",
                    "pdf_persisted",
                    "sent_for_signature__pending",
                ),
                ("sent_for_signature__pending", "signature_received", "END"),
                ("sent_for_signature__pending", "signature_declined", "END"),
            ] {
                assert_eq!(
                    workflow
                        .transitions_from(&StateName::from(state))
                        .and_then(|transitions| transitions.lookup(event))
                        .map(StateName::as_str),
                    Some(expected)
                );
            }
        }
    }

    #[test]
    fn a_linear_list_becomes_the_runtime_chain() {
        let spec = questionnaire_spec_from_yaml(
            "questionnaire:\n  - entity__company\n  - person__client\n",
        )
        .expect("list");
        let begin = spec.0.transitions_from(&StateName::begin()).expect("BEGIN");
        assert_eq!(
            begin.lookup("_").map(StateName::as_str),
            Some("entity__company")
        );
    }

    #[test]
    fn authored_maps_supply_the_implicit_terminal_end() {
        let yaml = "questionnaire:\n  BEGIN: { _: jurisdiction__law }\n  jurisdiction__law: { _: END }\nworkflow:\n  BEGIN: { created: lawyer_review }\n  lawyer_review: { approved: END }\n";
        assert!(questionnaire_spec_from_yaml(yaml)
            .unwrap()
            .is_terminal(&StateName::end()));
        assert!(workflow_spec_from_yaml(yaml)
            .unwrap()
            .is_terminal(&StateName::end()));
    }

    #[test]
    fn implicit_end_does_not_repair_dangling_authored_states() {
        let yaml = "questionnaire:\n  BEGIN: { _: jurisdiction__missing }\nworkflow:\n  BEGIN: { created: lawyer_review__missing }\n";
        assert!(matches!(
            questionnaire_spec_from_yaml(yaml),
            Err(crate::spec::WorkflowSpecError::DanglingTransition { .. })
        ));
        assert!(matches!(
            workflow_spec_from_yaml(yaml),
            Err(crate::spec::WorkflowSpecError::DanglingTransition { .. })
        ));
    }

    #[test]
    fn an_authored_state_map_still_parses() {
        questionnaire_spec_from_yaml(
            "questionnaire:\n  BEGIN:\n    _: entity__company\n  entity__company:\n    _: END\n  END: {}\n",
        )
        .expect("legacy map");
    }

    #[test]
    fn governing_law_prompt_names_firm_choice_not_client_location() {
        let sources = [
            prompt_overrides_from_template(RETAINER_INTAKE_TEMPLATE)
                .expect("onboarding letter frontmatter"),
            prompt_overrides_from_yaml(RETAINER_INTAKE_SPEC_YAML).expect("onboarding letter spec"),
            prompt_overrides_from_yaml(RETAINER_SCOPED_SPEC_YAML).expect("scoped letter spec"),
        ];
        for cq in sources {
            let question = cq
                .get("governing_law")
                .expect("governing_law custom question");
            assert_eq!(question, GOVERNING_LAW_PROMPT);
            assert!(
                !question.contains("Client is located"),
                "prompt must not make governing law a function of Client location"
            );
        }
        for choices in [
            choices_from_template(RETAINER_INTAKE_TEMPLATE).expect("template choices"),
            choices_from_yaml(RETAINER_INTAKE_SPEC_YAML).expect("spec choices"),
            choices_from_yaml(RETAINER_SCOPED_SPEC_YAML).expect("scoped choices"),
        ] {
            let keys: Vec<_> = choices["governing_law"].keys().cloned().collect();
            assert_eq!(keys, ["california", "nevada", "washington"]);
        }
        let teaching = include_str!("../../docs/frontmatter.md");
        let teaching_folded: String = teaching.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            teaching_folded.contains(GOVERNING_LAW_PROMPT),
            "frontmatter teaching copy must carry the same prompt"
        );
        assert!(
            !teaching.contains("Client is located"),
            "frontmatter teaching copy must not make governing law a function of Client location"
        );
    }

    #[test]
    fn prompts_and_choices_are_keyed_by_question_code() {
        let yaml = "prompts:\n  delivery: How should it arrive?\nchoices:\n  delivery:\n    email: By email\n";
        assert_eq!(
            prompt_overrides_from_yaml(yaml).expect("prompts")["delivery"],
            "How should it arrive?"
        );
        assert_eq!(
            choices_from_yaml(yaml).expect("choices")["delivery"]["email"],
            "By email"
        );
        assert!(choices_from_yaml("prompts: {}\n")
            .expect("absent choices")
            .is_empty());
    }

    #[test]
    fn template_has_questionnaire_detects_the_block_not_its_validity() {
        // Frontmatter with a `questionnaire:` block → present.
        assert!(template_has_questionnaire(
            "---\nquestionnaire:\n  BEGIN:\n    _: END\n  END: {}\n---\nBody.\n"
        ));
        // A `questionnaire:` block that is present but malformed still reads as
        // present — so the caller surfaces the parse error rather than silently
        // falling back.
        assert!(template_has_questionnaire(
            "---\nquestionnaire: not-a-map\n---\nBody.\n"
        ));
        // Frontmatter overriding only the body (no `questionnaire:`) → absent.
        assert!(!template_has_questionnaire(
            "---\ntitle: Scoped\n---\n# Body only\n"
        ));
        // No frontmatter at all → absent.
        assert!(!template_has_questionnaire("# Just a body\n"));
    }

    #[test]
    fn retainer_intake_spec_parses_from_bundled_yaml() {
        let spec = retainer_intake_spec();
        assert!(spec
            .transitions_from(&StateName::begin())
            .and_then(|t| t.lookup("intake_submitted"))
            .is_some());
    }

    #[test]
    fn retainer_intake_questionnaire_walks_client_to_project_engagement() {
        let q = retainer_intake_questionnaire();
        // BEGIN → entity → principal office → client →
        // engagement → start date → scope → governing law → END. Walk via
        // the `_` condition.
        let mut here = StateName::begin();
        let order = [
            "entity",
            "address__principal_office",
            "person__client",
            "project__engagement",
            "custom_datetime__engagement_start_date",
            "custom_text__engagement_scope",
            "custom_single_choice__governing_law",
            "END",
        ];
        for expected in order {
            let next = q
                .transitions_from(&here)
                .and_then(|t| t.lookup("_"))
                .cloned()
                .expect("each non-terminal state must have an `_` transition");
            assert_eq!(next.as_str(), expected, "from {here:?}");
            here = next;
        }
        assert!(q.is_terminal(&StateName::end()));
    }

    #[test]
    fn retainer_lawyer_review_reask_loop_never_dead_ends() {
        // A rejected review does not terminate the matter: lawyer_review
        // routes `changes_requested` to a `reask__client` state that
        // re-collects the flagged answers and loops `intake_resubmitted`
        // back to review. `rejected -> END` remains only for a genuine
        // withdrawal. The signature gate (N116) holds because the loop
        // passes back through lawyer_review before any binding step.
        let spec = retainer_intake_spec();
        let review = StateName::from("lawyer_review");
        let reask = spec
            .transitions_from(&review)
            .and_then(|t| t.lookup("changes_requested"))
            .cloned()
            .expect("lawyer_review must offer changes_requested");
        assert_eq!(reask.as_str(), "reask__client");
        let back_to_review = spec
            .transitions_from(&reask)
            .and_then(|t| t.lookup("intake_resubmitted"))
            .cloned()
            .expect("reask__client must resubmit for review");
        assert_eq!(back_to_review, review);
        // rejected still ends the matter (genuine withdrawal only).
        assert_eq!(
            spec.transitions_from(&review)
                .and_then(|t| t.lookup("rejected"))
                .map(StateName::as_str),
            Some("END"),
        );
        // The re-ask loop does not weaken the signature gate.
        assert!(crate::guardrail::lawyer_review_precedes_signature(&spec).is_ok());
    }

    #[test]
    fn retainer_signature_wait_ends_on_both_received_and_declined() {
        // A signed envelope and a declined/voided one both leave the
        // wait state for END; the journal records which condition fired.
        let spec = retainer_intake_spec();
        let wait = StateName::from("sent_for_signature__pending");
        let received = spec
            .transitions_from(&wait)
            .and_then(|t| t.lookup("signature_received"))
            .expect("signature_received edge exists");
        let declined = spec
            .transitions_from(&wait)
            .and_then(|t| t.lookup("signature_declined"))
            .expect("signature_declined edge exists");
        assert_eq!(received.as_str(), "END");
        assert_eq!(declined.as_str(), "END");
    }

    #[test]
    fn seeded_catalog_template_codes_resolve_to_walkable_questionnaires() {
        let codes = store::seed::seeded_template_codes().expect("seeded template codes");
        // A floor, not a comparison against `BUNDLED_SPEC_YAML`: the product-letter
        // fallback spec is bundled with no seeded template of its own, because it
        // serves project-scoped variants rather than a catalog row. The loop below
        // is the real assertion — every seeded code resolves to a walkable spec.
        assert!(
            codes.len() >= 10,
            "expected the seeded catalog, got {} codes",
            codes.len()
        );
        for code in codes {
            let yaml = catalog_spec_yaml(&code)
                .unwrap_or_else(|| panic!("seeded template `{code}` has no catalog spec"));
            questionnaire_spec_from_yaml(yaml)
                .unwrap_or_else(|e| panic!("catalog spec for `{code}` must parse: {e}"));
        }
    }

    #[test]
    fn bundled_spec_yaml_returns_none_for_unknown_code() {
        assert!(bundled_spec_yaml("does__not_exist").is_none());
    }

    #[test]
    fn catalog_spec_yaml_reuses_the_shared_retainer_for_retainer_variants() {
        // A retainer variant rides the shared spec (fillable governing law)
        // rather than needing a registered copy of its own. The seeded
        // catalog carries no such variant now that the twelve
        // service-specific retainers are retired, but a project-scoped
        // template may still be saved under the prefix — that is what this
        // fallback serves.
        assert_eq!(
            catalog_spec_yaml("onboarding__letter_transcript"),
            Some(RETAINER_SCOPED_SPEC_YAML)
        );
        assert_eq!(
            catalog_spec_yaml("onboarding__letter_anything"),
            Some(RETAINER_SCOPED_SPEC_YAML)
        );
        assert!(catalog_spec_yaml("does__not_exist").is_none());
        // The generic onboarding letter resolves to its own registered spec, not the
        // fallback.
        assert_eq!(
            catalog_spec_yaml("onboarding__letter"),
            Some(RETAINER_INTAKE_SPEC_YAML)
        );
    }

    #[test]
    fn product_retainer_fallback_matches_seeded_frontmatter() {
        let shared_questionnaire = questionnaire_spec_from_yaml(RETAINER_SCOPED_SPEC_YAML)
            .expect("shared product retainer questionnaire");
        let shared_workflow = workflow_spec_from_yaml(RETAINER_SCOPED_SPEC_YAML)
            .expect("shared product retainer workflow");
        let mut fallback_variants = 0;

        for template in store::seed::SEEDED_TEMPLATES {
            let frontmatter = super::extract_frontmatter(template.markdown)
                .unwrap_or_else(|| panic!("{} has no frontmatter", template.label));
            let _yaml = serde_yaml::from_str::<serde_yaml::Value>(frontmatter)
                .unwrap_or_else(|e| panic!("{} frontmatter parses: {e}", template.label));
            let code = std::path::Path::new(template.label)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_else(|| panic!("{} has no filename stem", template.label));

            if !code.starts_with("onboarding__letter_") || bundled_spec_yaml(code).is_some() {
                continue;
            }

            fallback_variants += 1;
            assert_eq!(catalog_spec_yaml(code), Some(RETAINER_SCOPED_SPEC_YAML));
            assert_eq!(
                questionnaire_spec_from_template(template.markdown)
                    .unwrap_or_else(|e| panic!("{code} questionnaire parses: {e}")),
                shared_questionnaire,
                "{code} changed its seeded questionnaire; register a standalone spec instead of using the shared retainer fallback"
            );
            assert_eq!(
                workflow_spec_from_template(template.markdown)
                    .unwrap_or_else(|e| panic!("{code} workflow parses: {e}")),
                shared_workflow,
                "{code} changed its seeded workflow; register a standalone spec instead of using the shared retainer fallback"
            );
            // Every product retainer carries the fillable governing-law
            // question the shared product spec declares (#363).
            assert_eq!(
                prompt_overrides_from_template(template.markdown)
                    .unwrap_or_else(|e| panic!("{code} prompts parse: {e}")),
                prompt_overrides_from_yaml(RETAINER_SCOPED_SPEC_YAML)
                    .expect("shared product prompts"),
                "{code} must carry the shared governing_law question"
            );
        }

        // The seeded catalog carries no `onboarding__letter_*` variant, so this
        // loop legitimately covers nothing. It stays because the fallback
        // still serves project-scoped variants, and a future seeded one must
        // match the shared spec rather than quietly diverging from it.
        assert_eq!(
            fallback_variants, 0,
            "no seeded retainer variant is expected; if one is added it must match the shared spec"
        );
    }

    #[test]
    fn welcome_spec_drives_signup_through_email_send_to_end() {
        let spec = super::welcome_spec();
        // BEGIN --signup_recorded--> email_send__welcome --email_sent--> END
        let after_begin = spec
            .transitions_from(&StateName::begin())
            .and_then(|t| t.lookup("signup_recorded"))
            .cloned()
            .expect("BEGIN must transition on signup_recorded");
        assert_eq!(after_begin.as_str(), "email_send__welcome");
        let after_send = spec
            .transitions_from(&after_begin)
            .and_then(|t| t.lookup("email_sent"))
            .cloned()
            .expect("email_send state must transition on email_sent");
        assert_eq!(after_send.as_str(), "END");
    }
}
