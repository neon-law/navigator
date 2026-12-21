//! `N117` — every `custom_text__*` state must be explicitly allowlisted.
//!
//! `custom_text` is an escape hatch for document-specific narrative prose,
//! not a way to model durable people, contact facts, legal actors,
//! countries, projects, or product scope outside the glossary-backed typed
//! states. The rule is a strict allowlist: a `custom_text__<role>` not in
//! [`ALLOWED_CUSTOM_TEXT_ROLES`] is an error, so a new free-text state
//! fails closed and forces the adjudication (type it, or allowlist it here
//! with its rationale) at authoring time. Roles that name a glossary-backed
//! noun (a person's name/email, a legal actor, a country, a phone) get a
//! pointed message and can never be allowlisted — a meta-test bars the
//! tokens from the allowlist itself.
//!
//! The allowlist is adjudicated around instruments, and it carries nothing
//! for the sections an advice memorandum is made of — a question presented,
//! a short answer, an analysis, open questions. That is deliberate. A
//! `kind: memo` blueprint collects durable typed inputs at intake and leaves
//! its substance to body prose the attorney writes at `lawyer_review`,
//! because the reasoning is attorney work product and asking the client to
//! supply it at intake inverts what the memorandum is for. So an `N117`
//! failure on a memo means the section belongs in the body, not that the
//! list is short; see [`crate::Kind::Memo`].

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::{frontmatter, line_byte_range, Rule, SourceFile, Violation};

pub struct F117GlossaryBackedCustomText;

impl F117GlossaryBackedCustomText {
    pub const CODE: &'static str = "N117";
}

#[derive(Debug, Deserialize)]
struct FrontmatterShape {
    #[serde(default)]
    questionnaire: Option<BTreeMap<String, BTreeMap<String, String>>>,
    /// The Signer Boxes the normalizer lifted: a `custom_text` box collects
    /// no client fact at intake — the signer writes it by hand on paper —
    /// so the allowlist, which exists to keep client facts typed, does not
    /// hold it.
    #[serde(default)]
    signer_boxes: Vec<String>,
}

/// The adjudicated free-text primitives (issue #241). Each entry is a
/// role whose value is genuinely one-off narrative or a primitive the
/// registry has no better shape for — never a glossary noun.
pub const ALLOWED_CUSTOM_TEXT_ROLES: &[&str] = &[
    "w9_other_classification", // The taxpayer’s explanation when the official classification is Other.
    "w9_payee_exemption",      // The IRS exempt payee code, when one applies.
    "w9_fatca_exemption",      // The IRS reporting exemption code, when one applies.
    // Legal-plan kits (ENG-1271c): one-off narrative about a member's own
    // document or member-directed letter — no glossary noun has this shape.
    "demand",           // What a collection letter or notice demands of the member.
    "document_kind",    // The kind of document the member asks the Firm to review.
    "document_summary", // The member's summary of the document under review.
    "letter_subject",   // The one-clause subject of a member-directed plan letter.
    "business_forum",   // Negotiated courts; governing law remains a jurisdiction reference.
    // Plan retainer answers freeze the reviewed details in the signed letter.
    "plan_case_number", // Exact identifier copied from the Project's verified plan record.
    "plan_billing_terms", // Lawyer-approved timing for member billing, or no member charges.
    "plan_pass_through_costs", // Matter-specific expense allocation and approval threshold.
    // Traffic-citation intake: facts copied verbatim from the citation. No
    // registry seeds traffic courts (they sit below the county), and the
    // number, charge, and prior record are as printed or as the driver says.
    "traffic_citation_number", // The citation number, verbatim.
    "traffic_court",           // The court printed on the citation, verbatim.
    "traffic_prior_record", // The driver's own account of recent tickets, deferrals, or traffic school.
    "traffic_violation",    // The charge as printed, with speed and posted limit.
    // H-1B intake: the employer's own description of the position and the
    // employee's history. No glossary noun has these shapes; the attorney
    // tests each against the specialty-occupation rules at lawyer_review.
    "h1b_job_title",      // the position's title as the employer uses it
    "h1b_job_duties",     // day-to-day duties with the share of time for each
    "h1b_degree",         // degree, field of study, and granting school
    "h1b_status_history", // current status and prior H-1B or L-1 time
    // Business instruments: lawyer-authored schedules and negotiated provisions.
    // Parties, dates, notice addresses, and governing law use typed states.
    "business_acceptance", // Describe the actual notice and assent mechanism, including how changes are accepted.
    "business_accessibility", // Provide an accessibility help channel and available accommodations.
    "business_agreement",  // Identify the underlying customer agreement.
    "business_bases", // Map each processing purpose to its lawful basis, identifying legitimate interests and consent withdrawal methods.
    "business_benefits", // benefit eligibility, leave, and expense reimbursement.
    "business_charges", // fees, renewals, cancellation, refunds, and support, or clearly state that the service is free.
    "business_children", // intended ages, child-data practices, and parent contact process.
    "business_cookie_choices", // working preference-center instructions and URL, consent behavior, opt-out signals, and relevant browser controls.
    "business_classification", // Identify the exemption and confirm current salary and duties requirements, including any occupation-specific rules.
    "business_compensation", // cash fees, expense rules, and any proposed equity grant with vesting and required approvals.
    "business_conditions", // List only lawful offer conditions and the sequence for any screening.
    "business_content_license", // Define content processing, sharing settings, and the license needed to operate the service.
    "business_cure_period",     // the cure period for a curable material violation.
    "business_customer_role",   // Is Customer a covered entity or an upstream business associate?
    "business_data", // Inventory data categories, sensitive data, people, and specific sources.
    "business_deliverables", // Who owns commissioned deliverables, and what background-IP licenses apply?
    "business_eligibility",  // the audience, age limits, and organizational authority requirements.
    "business_exit",         // the account closure and data export procedure.
    "business_fees", // fees, currency, billing schedule, payment deadline, usage charges, and approved expenses.
    "business_incentives", // Describe bonus and proposed equity terms, or state none.
    "business_incident_deadline", // the outer incident reporting deadline; notice must still be without undue delay.
    "business_cookie_inventory", // List every cookie or tracker with provider, purpose, necessary/optional category, lifetime, and data recipients; reconcile against an actual scan.
    "business_liability", // a reasonable cap, measurement period, and exceptions appropriate to the service and applicable law.
    "business_local_notices", // Provide applicable state and consumer notices and current official complaint contacts.
    "business_order", // Describe the signed order, services, users, milestones, dependencies, and acceptance criteria.
    "business_permitted_use", // Describe permitted personal or business use.
    "business_prior_materials", // List retained pre-existing materials and their license terms, or state none.
    "business_privacy",         // the privacy and cookie notice URLs.
    "business_privacy_policy",  // the published privacy policy URL.
    "business_processing", // subject matter, duration, nature, purposes, individuals, data, sensitive data, frequency, retention, locations, and controller/processor roles.
    "business_purpose",    // What specific business purpose permits use of the information?
    "business_purposes", // Map each category to its actual purpose and disclose any automated decision-making.
    "business_representatives", // applicable DPO, EU/UK representative, and competent supervisory-authority details; explain any role that does not apply.
    "business_retention", // retention periods or criteria by category, security practices, and backup treatment.
    "business_rights", // working request methods, verification, authorized-agent, appeal, response, and marketing opt-out procedures.
    "business_role",   // title, actual duties, manager, California work location, and start date.
    "business_salary_basis", // Salary basis is an employment-term primitive.
    "business_paydays", // Regular payroll days are an employment-term primitive.
    "business_payroll_frequency", // Payroll frequency is an employment-term primitive.
    "business_security", // Specify the implemented security controls and any incorporated security schedule.
    "business_services", // Identify the website, app, and covered services.
    "business_sharing", // Map data categories to recipients and purposes; state actual sale, sharing, advertising, and opt-out practices.
    "business_state_disclosures", // Complete applicable state disclosures, including California collection/sale/sharing information for the required period and financial incentives, if any.
    "business_subprocessor_notice", // What advance notice period applies to subprocessor changes?
    "business_subprocessors", // List each subprocessor, function, location, and change-notice channel.
    "business_support", // support hours, availability commitments, service credits, and exclusions.
    "business_survival", // How long do confidentiality duties continue after termination (trade secrets remain protected while legally qualifying)?
    "business_term",     // term, renewal, cure period, and termination notice.
    "business_transfers", // Identify actual destinations, adequacy decisions or executed safeguards, and how people can obtain a copy.
    // Narrative free text — the answer is prose only a human can write.
    "alleged_account",    // creditor's account reference, verbatim
    "contractor_term",    // e.g. "until the project completes"
    "disputed_reason",    // client's own words for the dispute
    "dissolution_reason", // stated grounds for dissolution
    // MC-050 requires the literal caption lines, service address and identifiers as filed.
    "attorney_caption",
    "attorney_street",
    "attorney_city",
    "county",
    "court_street",
    "court_mail",
    "court_city",
    "branch",
    "caption",
    "case_number",
    "bar_number",
    "firm_address",
    "other_role",
    // Filing prose and composed labels that are authored for each case.
    "pleading_venue_facts", // Allegations establishing jurisdiction and venue.
    "pleading_allegations", // Material allegations supplied for the complaint.
    "pleading_cause_of_action", // Heading identifying the claim and the parties to it.
    "pleading_supporting_allegations", // Allegations supporting an individual claim.
    "pleading_relief",      // The prayer for relief.
    "motion_hearing_details", // The hearing's date, time, department, and location as noticed.
    "motion_moving_party",  // Moving parties as they are referred to in the caption.
    "motion_addressed_to",  // Other parties to whom the notice is addressed.
    "motion_order_requested", // The operative relief the court is asked to order.
    "motion_grounds",       // Summary of the bases for the requested order.
    "motion_facts",         // Material facts and evidence for the memorandum.
    "motion_argument",      // Counsel's reasoning and analysis of authority.
    // Court-form self-help blanks (the forms registry's court templates).
    // The typed states carry the people; the blanks also ask for geographic
    // facts the jurisdiction lookup does not seed (it carries states, not
    // counties) and for the petitioner's own reasons, which are prose only
    // the client can supply.
    "county_of_residence", // county name for the filing court; the jurisdiction lookup seeds states, not counties
    "place_of_birth", // birthplace as the form prints it (city/county and state); the country lookup covers country-level birthplaces
    "reason_for_change", // NC-110 item: the petitioner's own words for the requested name change
    "prior_petition_details", // the prior decree's date, place, court, and case number in the petitioner's words
    "best_interest_reasons", // the minor petition's best-interest statement, in the parents' own words
    "parent_1_consent_children", // NC-4 box: parent 1's narrative of the children affected by the name change
    "parent_1_consent_new_names", // NC-4 box: parent 1's account of each child's requested new name
    "parent_2_consent_children", // NC-4 box: parent 2's narrative of the children affected by the name change
    "parent_2_consent_new_names", // NC-4 box: parent 2's account of each child's requested new name
    "claim_facts", // the small-claims notice's statement of claim, in the plaintiff's own words
    "claim_other_description", // the small-claims notice's Other-claim-type explanation, in the plaintiff's own words
    "birthplace_city", // the NV name petition's separate city-of-birth field; no city lookup exists
    "felony_details",  // NC-110/NV petition: narrative about a past felony conviction, if any
    // State Bar of Nevada RPC 7.5A registration exhibits: firm-supplied narratives the Bar asks for as prose.
    "attorney_licensure", // Exhibit A: each attorney's licensing jurisdictions and good standing
    "pending_discipline", // Exhibit B: pending discipline or investigation, or a statement that there is none
    // Printed Washington family-law boxes answered with case-specific words.
    "item_1_petitioner_county",
    "item_1_respondent_county",
    "item_2_hearing_calendar",
    "item_2_hearing_department",
    "item_2_hearing_time",
    "item_2_immediate_harm",
    "item_2_marriage_location",
    "item_3_hearing_purpose",
    "item_3_notice_facts",
    "item_3_privacy_reason",
    "item_4_custodian",
    "item_5_unavailable_explanation",
    "item_filing_county",
    // Wave-two court blanks: composed caption and address lines, court and
    // collections-agency labels, and narrative detail boxes that the blanks
    // print as single lines but the intake keeps typed in the matter record.
    // Where a form prints a whole address in one box, the box is the form's
    // composition; the durable address stays a typed state.
    "plaintiff_caption", // the complaint caption's name-and-address line, as it should read
    "defendant_caption", // the defendant caption's name-and-address line
    "counterplaintiff_caption", // the counterclaim's plaintiff-caption line
    "counterdefendant_caption", // the counterclaim's defendant-caption line
    "current_address",   // a form's single composed address line (street/city/state/zip in one box)
    "minor_current_address", // the NC2 minor's composed address line
    "petitioner_address", // the NC2 petitioner's composed address line
    "parent_1_address",  // NC4: the first non-petitioning parent's composed address line
    "parent_2_address",  // NC4: the second non-petitioning parent's composed address line
    "child_support_court", // the court that issued the support order, as the filer states it
    "petitioner_child_support_court", // the NC2 petitioner's support-order court
    "minor_child_support_court", // the NC2 minor's support-order court
    "child_support_order_court", // NC5's support-order court label
    "child_support_collection_unit", // NC5's support collections unit handling the order
    "support_collections_unit", // the support collections unit's name, as the filer states it
    "petitioner_support_collections_unit", // the NC2 petitioner's collections unit
    "minor_support_collections_unit", // the NC2 minor's collections unit
    "spousal_support_court", // the spousal-support order's issuing court
    "petitioner_spousal_support_court", // the NC2 petitioner's spousal-support court
    "minor_spousal_support_court", // the NC2 minor's spousal-support court
    "spousal_support_order_court", // NC5's spousal-support order court
    "court_of_conviction", // NC5: the court that heard the conviction
    "crime_of_conviction", // NC5: the offense of conviction, as the filer states it
    "sealing_details", // the safety reasons supporting a sealing request, in the petitioner's words
    "supporting_documents_list", // the attachments the petitioner lists on the form itself
    "sex_designation_reasons", // the petition's sex-designation reasons, in the petitioner's own words
    "minor_sex_designation_reasons", // the NC2 minor's sex-designation reasons
    "prior_sex_designation_details", // narrative about a prior sex-designation change, if any
    "minor_prior_sex_designation_details", // the NC2 minor's prior sex-designation narrative
    "financial_matters_details", // NC1's financial-matters narrative the petitioner supplies
    "minor_financial_details", // the NC2 minor's financial narrative
    "petitioner_financial_details", // the NC2 petitioner's financial narrative
    "minor_felony_details",    // the NC2 minor's felony narrative
    "petitioner_felony_details", // the NC2 petitioner's felony narrative
    "member_disclosure_details", // NC5: the member's disclosure narrative for the checked disclosures
    "other_relation",            // NC2: the Other-relationship label for a household member
    "reason_owed", // the counterclaim's reason the debt is owed, in the defendant's words
    "reason_owed_2", // second counterclaim item's reason
    "reason_owed_3", // third counterclaim item's reason
    "reason_owed_4", // fourth counterclaim item's reason
    "reason_owed_5", // fifth counterclaim item's reason
    "reason_owed_6", // sixth counterclaim item's reason
    "account_one", // F-6: the first bank account's institution and identifier, as disclosed
    "account_two", // F-6: the second bank account's line
    "vehicle_one", // F-6: the first vehicle's description and value line
    "vehicle_two", // F-6: the second vehicle's line
    "real_estate_address", // F-6: the real property's location, as disclosed
    "expense_other_label", // F-6: the Other-expense line's label
    "hours_per_week", // F-6: the not-employed box's weekly hours, which intake may answer "varies"
    "no_income_explanation", // F-6: why the household shows no income
    "other_benefits_program", // F-6: the Other-benefits program's name
    "additional_information", // F-6's Anything-else box, in the applicant's words
    // New York Surrogate's Court probate intake and NYC Civil Court small
    // claims: geographic and identity facts the lookups do not seed (the
    // jurisdiction lookup carries states, not counties), and narrative
    // detail boxes the lawyer verifies against the underlying instruments
    // (the will, the codicils, the accident the claim arises from).
    "decedent_county", // the decedent's domicile county; no county lookup exists
    "filing_county",   // the filing county, as the petitioner states it
    "decedent_aka",    // the decedent's also-known-as names, verbatim
    "decedent_place_of_death", // where the decedent died, as the petitioner states it
    "decedent_citizenship", // the decedent's citizenship, as the petitioner states it
    "petitioner_citizenship", // the petitioner's citizenship, as the petitioner states it
    "petitioner_mailing_address", // the probate petition's composed mailing-address box; the durable address stays a typed state
    "will_witnesses", // the will's witness name lines, as the petitioner reads them; the lawyer verifies against the instrument
    "codicil_witnesses", // the first codicil's witness lines
    "codicil_witnesses_2", // the second codicil's witness lines
    "no_later_instruments", // narrative about instruments later than the last codicil, if any
    "other_testamentary_assets", // the Other testamentary-assets line, in the petitioner's words
    "other_petition_details", // the petition's Other-details box, in the petitioner's words
    "letters_wording", // the exact letters designation requested (e.g. "Letters Testamentary")
    "auto_accident_place", // CIV-SC-50: where the auto accident happened, as the claimant states it
    "identifying_numbers", // CIV-SC-50: contract or account numbers identifying the claim
    "household_age_1", // F-6 flat row: the household member's age (no numeric state exists)
    "household_age_2",
    "household_age_3",
    "household_age_4",
    "household_age_5",
    "household_age_6",
    "household_age_7",
    "household_relationship_1", // F-6 flat row: the filer's relationship to that member
    "household_relationship_2",
    "household_relationship_3",
    "household_relationship_4",
    "household_relationship_5",
    "household_relationship_6",
    "household_relationship_7",
    "household_person_1", // F-6 flat row: the member's name line — the row shape (age, relationship,
    "household_person_2", // contribution) cannot ride a people__ aggregate, whose parts carry
    "household_person_3", // contact fields only, so the table stays flat and the lawyer reviews it
    "household_person_4",
    "household_person_5",
    "household_person_6",
    "household_person_7",
    "incident_date", // the DV application's most-recent-incident date, which intake may answer "ongoing" — the lawyer confirms the field
    "incident_location", // where the most recent DV incident happened
    "what_happened", // the DV application's own-words incident narrative
    // Uncontested-divorce kit blanks (ENG-1271d, New York Supreme Court).
    // The typed states carry the parties; these are composed form lines
    // the lookups do not seed and narratives only the spouses can supply.
    "index_number", // the Supreme Court index number the clerk assigns, as the caption prints it
    "place_of_marriage", // where the parties married (city and state), as the certificate prints it
    "prior_proceedings", // prior matrimonial proceedings between the spouses, in the client's own words
    "presiding_justice", // the justice whose name prints on the proposed judgment, as the clerk's assignment records
    // The engagement letter's minimum scope — the one sentence saying what
    // the Firm is committing to right now. It cannot be typed: the Matter
    // does not exist as a record until this letter opens it, and the scope
    // is the lawyer's own prose about work, not a durable noun the registry
    // could carry. Everything else in that letter IS typed (the client
    // entity, its address, both DRIs, the project, the start date, the
    // governing law), which is what leaves this one field free.
    "engagement_scope",
    "file_retention",         // closing letter: how the file is handled
    "fundraising_activities", // narrative program description
    "matter_summary",         // closing letter: work performed
    "mission_statement",      // the nonprofit's own mission text
    "next_obligation",        // closing letter: what the client does next
    "disputed_item",          // report-specific item label, verbatim
    "report_error",           // client's description of the inaccuracy
    "reporting_agency",       // report issuer label, not a durable contact
    "revenue_strategy",       // Form 990 narrative synthesis
    "settlement_terms",       // negotiated terms, free-form
    "tradeline",              // credit-report line, verbatim
    "trust_property",         // schedule of trust corpus, free-form
    "worker_duties",          // duties description
    // Preservation-TRO narrative (Rule 65(d)(1)(C) specificity). Each is
    // prose the engineering custodian writes once for one motion; none
    // names a durable actor the registry could type.
    "custody_transfer",     // how control of the assets changed hands
    "protected_duties",     // enumerated duties and access an order preserves
    "repository_inventory", // per-repo name, host, owner, URL, commit range
    "threat_evidence",      // documents bearing on the risk of destruction
    // Primitives awaiting a better shape — counts and unit-carrying
    // amounts the registry has no numeric type for. The NV formation
    // pair is revisited by the #256 form re-authoring; they are charter
    // attributes of the articles, not `issuance` events.
    "annual_salary",           // amount + the client's format ("$85,000")
    "contractor_rate",         // amount + unit ("$95/hour")
    "par_value",               // per-share dollar figure (NV articles)
    "pay_schedule",            // single-choice once its client rendering ships
    "settlement_target",       // amount or formula ("50% of balance")
    "shares_authorized",       // count (NV articles)
    "termination_notice_days", // count of days
    "time_outside_us",         // approximate day count; the attorney
                               // verifies exact travel dates against the
                               // continuous-residence requirement
];

/// Role tokens that always denote a glossary-backed noun. A role
/// containing one gets the pointed "use a typed state" message, and the
/// meta-test bars these from [`ALLOWED_CUSTOM_TEXT_ROLES`] so the
/// allowlist can't erode the rule.
const GLOSSARY_BACKED_TOKENS: &[&str] = &[
    "agent",
    "beneficiary",
    "client",
    "country",
    "email",
    "executor",
    "guardian",
    "jurisdiction",
    "name",
    "phone",
    "testator",
    "trustee",
];

/// Whole roles that are glossary-backed without a matching token —
/// today, product scope belongs to the product/project render context.
const GLOSSARY_BACKED_ROLES: &[&str] = &["product_description"];

impl Rule for F117GlossaryBackedCustomText {
    fn code(&self) -> &'static str {
        Self::CODE
    }

    fn description(&self) -> &'static str {
        crate::description_for_code(Self::CODE)
    }

    fn lint(&self, file: &SourceFile) -> Vec<Violation> {
        let Some(fm) = frontmatter::extract(&file.contents) else {
            return Vec::new();
        };
        let Ok(parsed) = crate::questionnaire::deserialize_frontmatter::<FrontmatterShape>(fm)
        else {
            return Vec::new();
        };
        let Some(questionnaire) = parsed.questionnaire else {
            return Vec::new();
        };

        questionnaire
            .keys()
            .filter(|state| !parsed.signer_boxes.contains(state))
            .filter_map(|state| custom_text_role(state))
            .filter(|role| !ALLOWED_CUSTOM_TEXT_ROLES.contains(role))
            .map(|role| {
                let state = format!("custom_text__{role}");
                let line = questionnaire_state_line(&file.contents, &state);
                let message = if is_glossary_backed_role(role) {
                    format!(
                        "`{state}` models glossary-backed vocabulary through `custom_text`; \
                         use a typed questionnaire state such as `person__*`, `entity__*`, \
                         `country__*`, `custom_phone__*`, or product/project render context \
                         instead"
                    )
                } else {
                    format!(
                        "`{state}` is not an allowlisted free-text primitive; use a typed \
                         questionnaire state, or add the role to the rules crate's \
                         `ALLOWED_CUSTOM_TEXT_ROLES` with its rationale"
                    )
                };
                Violation {
                    code: Self::CODE,
                    path: file.path.clone(),
                    line,
                    range: line_byte_range(&file.contents, line),
                    message,
                }
            })
            .collect()
    }
}

fn custom_text_role(state: &str) -> Option<&str> {
    state.strip_prefix("custom_text__")
}

fn is_glossary_backed_role(role: &str) -> bool {
    GLOSSARY_BACKED_ROLES.contains(&role)
        || role
            .split('_')
            .any(|token| GLOSSARY_BACKED_TOKENS.contains(&token))
}

fn questionnaire_state_line(contents: &str, state: &str) -> usize {
    let key = format!("{state}:");
    for (idx, raw) in contents.lines().enumerate() {
        let trimmed = raw.trim_start();
        if trimmed.len() < raw.len() && trimmed == key {
            return idx + 1;
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::{is_glossary_backed_role, F117GlossaryBackedCustomText, ALLOWED_CUSTOM_TEXT_ROLES};
    use crate::{Rule, SourceFile};
    use std::path::PathBuf;

    fn file(body: &str) -> SourceFile {
        SourceFile {
            path: PathBuf::from("test.md"),
            contents: body.to_string(),
        }
    }

    #[test]
    fn flags_custom_text_name_and_email_shapes() {
        let body = "---
questionnaire:
  BEGIN:
    _: custom_text__client_name
  custom_text__client_name:
    _: custom_text__client_email
  custom_text__client_email:
    _: END
  END: {}
---
";
        let v = F117GlossaryBackedCustomText.lint(&file(body));
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v.iter().any(|v| v.message.contains("client_name")));
        assert!(v.iter().any(|v| v.message.contains("client_email")));
    }

    #[test]
    fn flags_country_and_phone_shapes_with_typed_state_guidance() {
        let body = "---
questionnaire:
  BEGIN:
    _: custom_text__country_of_birth
  custom_text__country_of_birth:
    _: custom_text__daytime_phone
  custom_text__daytime_phone:
    _: END
  END: {}
---
";
        let v = F117GlossaryBackedCustomText.lint(&file(body));
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v.iter().all(|v| v.message.contains("glossary-backed")));
        assert!(v.iter().any(|v| v.message.contains("country_of_birth")));
        assert!(v.iter().any(|v| v.message.contains("daytime_phone")));
    }

    /// LAW-141: a `custom_text` Signer Box collects nothing at intake, so
    /// its role needs no allowlist entry; a sibling the respondent answers
    /// still does.
    #[test]
    fn a_signer_box_role_needs_no_allowlist_entry() {
        let body = "---
questionnaire:
  - state: custom_text__initials_l
    prompt: Initial to grant (L).
    completed_by: signer
  - state: custom_text__favorite_color
    prompt: Favorite color.
---
";
        let v = F117GlossaryBackedCustomText.lint(&file(body));
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].message.contains("favorite_color"), "{v:?}");
    }

    #[test]
    fn flags_any_role_missing_from_the_allowlist() {
        let body = "---
questionnaire:
  BEGIN:
    _: custom_text__favorite_color
  custom_text__favorite_color:
    _: END
  END: {}
---
";
        let v = F117GlossaryBackedCustomText.lint(&file(body));
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].message.contains("not an allowlisted"), "{v:?}");
        assert!(v[0].message.contains("ALLOWED_CUSTOM_TEXT_ROLES"));
    }

    /// The memo lane's sections are refused like any other unadjudicated
    /// role, and that refusal is the design holding rather than an accident
    /// of an unfinished list — so it is pinned. Without this, the natural
    /// reading of a memo author's first `N117` failure is "add the four
    /// roles", which would put attorney work product into intake.
    #[test]
    fn refuses_memo_sections_so_analysis_is_not_collected_at_intake() {
        let body = "---
questionnaire:
  BEGIN:
    _: custom_text__question_presented
  custom_text__question_presented:
    _: custom_text__short_answer
  custom_text__short_answer:
    _: custom_text__analysis
  custom_text__analysis:
    _: custom_text__open_questions
  custom_text__open_questions:
    _: END
  END: {}
---
";
        let v = F117GlossaryBackedCustomText.lint(&file(body));
        assert_eq!(v.len(), 4, "{v:?}");
        assert!(v.iter().all(|v| v.message.contains("not an allowlisted")));
        for role in [
            "question_presented",
            "short_answer",
            "analysis",
            "open_questions",
        ] {
            assert!(
                !ALLOWED_CUSTOM_TEXT_ROLES.contains(&role),
                "`{role}` was allowlisted; a memo's substance belongs in the body it is \
                 written into at lawyer_review, not in the questionnaire"
            );
        }
    }

    #[test]
    fn flags_product_description_as_render_context() {
        let body = "---
questionnaire:
  BEGIN:
    _: custom_text__product_description
  custom_text__product_description:
    _: END
  END: {}
---
";
        let v = F117GlossaryBackedCustomText.lint(&file(body));
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].message.contains("product/project render context"));
    }

    #[test]
    fn allowlisted_free_text_primitives_pass() {
        let body = "---
questionnaire:
  BEGIN:
    _: custom_text__settlement_terms
  custom_text__settlement_terms:
    _: custom_text__disputed_reason
  custom_text__disputed_reason:
    _: END
  END: {}
---
";
        assert!(F117GlossaryBackedCustomText.lint(&file(body)).is_empty());
    }

    /// The allowlist can never erode the rule: no entry may contain a
    /// glossary-backed token, so a glossary noun can't be allowlisted.
    #[test]
    fn no_allowlist_entry_contains_a_glossary_backed_token() {
        for role in ALLOWED_CUSTOM_TEXT_ROLES {
            assert!(
                !is_glossary_backed_role(role),
                "`{role}` is glossary-backed and must not be allowlisted"
            );
        }
    }

    #[test]
    fn violation_points_at_the_offending_questionnaire_state_line() {
        let body = "---
questionnaire:
  BEGIN:
    _: custom_text__registered_agent
  custom_text__registered_agent:
    _: END
  END: {}
---
";
        let v = F117GlossaryBackedCustomText.lint(&file(body));
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].line, 5, "{v:?}");
    }

    #[test]
    fn no_frontmatter_or_questionnaire_means_no_violation() {
        assert!(F117GlossaryBackedCustomText
            .lint(&file("just body"))
            .is_empty());
        assert!(F117GlossaryBackedCustomText
            .lint(&file("---\ntitle: T\n---\nbody\n"))
            .is_empty());
    }

    #[test]
    fn a_document_body_custom_text_stays_rejected() {
        let body = "---
questionnaire:
  BEGIN:
    _: custom_text__exhibit_body
  custom_text__exhibit_body:
    _: END
  END: {}
---
";
        let v = F117GlossaryBackedCustomText.lint(&file(body));
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].message.contains("not an allowlisted"), "{v:?}");
    }

    #[test]
    fn is_error_severity() {
        use crate::{severity_for_code, Severity};
        assert_eq!(severity_for_code("N117"), Severity::Error);
    }
}
