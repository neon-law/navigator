//! The firm's public Dioxus SSR pages, and the content each one renders.
//!
//! Every firm page renders through the Dioxus port, so this module — not an
//! Axum route table — is where the firm's public surface actually lives. Copy
//! for pages a brand publishes is loaded per `BrandKey` and injected on the
//! request task (the same seam public chrome uses), so a house-brand host
//! never renders another brand's heading.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{from_fn, from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use portal::hosting::PublicRouter as Router;
use portal::{dioxus_app, secure_cookies, AppState, WorkshopIndex};
use views::brand::BrandKey;

use crate::firm_copy;
use crate::locales;

const PRESENTATION_INDEX_TITLE: &str = "Presentations";
const PRESENTATION_INDEX_LEDE: &str = "Presentations and workshops published by the firm.";

/// Build the `presentations` index: every material the manifest files under
/// that category, in manifest order.
///
/// The contact address is the firm's inbox — a reader on `neonlaw.com` who
/// wants us at their meetup writes to the firm.
fn presentation_index_content(
    workshops: &WorkshopIndex,
) -> webapp::catalog_index::CatalogIndexContent {
    catalog_index_content(
        workshops,
        &["presentations", "workshops"],
        PRESENTATION_INDEX_TITLE,
        PRESENTATION_INDEX_LEDE,
        true,
    )
}

/// One category index's Dioxus content: every material the manifest files
/// under `category`, in manifest order.
///
/// The contact address is the firm's on both catalogs — the firm gives the
/// talks and runs the classes, so a reader who wants either writes to it.
fn catalog_index_content(
    workshops: &WorkshopIndex,
    categories: &[&str],
    title: &str,
    lede: &str,
    include_testimonials: bool,
) -> webapp::catalog_index::CatalogIndexContent {
    webapp::catalog_index::CatalogIndexContent {
        title: title.to_string(),
        lede: lede.to_string(),
        materials: workshops
            .materials()
            .iter()
            .filter(|m| categories.contains(&m.category.as_str()))
            .map(|m| webapp::catalog_index::CatalogMaterial {
                href: format!("/{}/{}", m.category, m.slug),
                eyebrow: m.audience.clone(),
                title: m.title.clone(),
                summary: m.benefit.clone(),
                ..webapp::catalog_index::CatalogMaterial::default()
            })
            .collect(),
        contact_email: views::brand::firm_email().to_string(),
        footnote: String::new(),
        include_testimonials,
        brand_key: String::new(),
        about_href: String::new(),
    }
}

const NOTATIONS_INDEX_TITLE: &str = "Notations";
const NOTATIONS_BLOB_BASE: &str = "https://github.com/neon-law/navigator/blob/main/templates/";

// Every bundled notation's raw Markdown, hoisted to module scope so both
// `notation_preview_docs` (the show pages) and `notations_index_content`
// (the catalog cards) read the same bytes — the single source LAW-53 grounds
// each card's `kind:` facet in, rather than a hand-typed guess that can
// drift from what the template actually declares.
// Public business templates: slug, title, source path, review scope, and source.
const BUSINESS_NOTATIONS: &[(&str, &str, &str, &str, &str)] = &[
    (
        "mutual-nda",
        "Mutual Non-Disclosure Agreement",
        "notations/neon_law/mutual_nda.md",
        "Two-way confidentiality for a shared business discussion.",
        include_str!("../../templates/notations/neon_law/mutual_nda.md"),
    ),
    (
        "one-way-nda",
        "One-Way Non-Disclosure Agreement",
        "notations/neon_law/one_way_nda.md",
        "Confidentiality when your company shares information with another party.",
        include_str!("../../templates/notations/neon_law/one_way_nda.md"),
    ),
    (
        "advisor-agreement",
        "Advisor Agreement",
        "notations/neon_law/advisor_agreement.md",
        "Advisory services, compensation, and ownership of the work.",
        include_str!("../../templates/notations/neon_law/advisor_agreement.md"),
    ),
    (
        "master-services-agreement",
        "Master Services Agreement",
        "notations/neon_law/master_services_agreement.md",
        "Services, payment, intellectual property, and a clear way to exit.",
        include_str!("../../templates/notations/neon_law/master_services_agreement.md"),
    ),
    (
        "employee-offer-letter",
        "Employee Offer Letter",
        "notations/neon_law/employee_offer_letter.md",
        "An offer for any U.S. state with fillable role, pay, and benefit terms.",
        include_str!("../../templates/notations/neon_law/employee_offer_letter.md"),
    ),
    (
        "business-associate-agreement",
        "Business Associate Agreement",
        "notations/neon_law/business_associate_agreement.md",
        "HIPAA duties for services that handle protected health information.",
        include_str!("../../templates/notations/neon_law/business_associate_agreement.md"),
    ),
    (
        "dpa-us",
        "U.S. Data Processing Addendum",
        "notations/neon_law/dpa_us.md",
        "U.S. processing instructions, safeguards, and subprocessor terms.",
        include_str!("../../templates/notations/neon_law/dpa_us.md"),
    ),
    (
        "dpa-global",
        "Global Data Processing Addendum",
        "notations/neon_law/dpa_global.md",
        "U.S. and European processing, with required transfer-document review.",
        include_str!("../../templates/notations/neon_law/dpa_global.md"),
    ),
    (
        "privacy-policy",
        "Privacy Policy",
        "notations/neon_law/privacy_policy.md",
        "Data practices, cookies, and privacy requests, with U.S. state and GDPR clauses.",
        include_str!("../../templates/notations/neon_law/privacy_policy.md"),
    ),
    (
        "basic-will",
        "Basic Last Will and Testament",
        "notations/neon_law/basic_will.md",
        "A free basic will for California, Nevada, New York, or Washington, reviewed by the firm.",
        include_str!("../../templates/notations/neon_law/basic_will.md"),
    ),
];

const ONBOARDING: &str = include_str!("../../templates/notations/neon_law/onboarding__letter.md");
const OFFBOARDING: &str = include_str!("../../templates/notations/neon_law/offboarding__letter.md");
const RESCISSION_NOTICE: &str =
    include_str!("../../templates/notations/neon_law/rescission_notice__nevada.md");
const WITNESS_AFFIDAVIT: &str =
    include_str!("../../templates/notations/neon_law/witness_affidavit__nevada.md");
const ANSWER_TO_COUNTERCLAIM: &str =
    include_str!("../../templates/notations/neon_law/answer_to_counterclaim__nevada.md");
const ENGAGEMENT_LETTER: &str =
    include_str!("../../templates/notations/neon_law/engagement_letter__nevada.md");
const SUMMONS: &str = include_str!("../../templates/notations/neon_law/summons__nevada.md");
const ESTATE_SIGNING_PREPARATION: &str =
    include_str!("../../templates/notations/neon_law/estate_signing_preparation__letter.md");
const NY_SEVERANCE_REVIEW_MEMO: &str =
    include_str!("../../templates/notations/neon_law/severance_review_memo__new_york.md");
const NY_NON_COMPETE_ANALYSIS: &str =
    include_str!("../../templates/notations/neon_law/non_compete_analysis__new_york.md");
const NY_SEVERANCE_NEGOTIATION_LETTER: &str =
    include_str!("../../templates/notations/neon_law/severance_negotiation_letter__new_york.md");
const NY_UNEMPLOYMENT_APPEAL: &str =
    include_str!("../../templates/notations/neon_law/unemployment_appeal_letter__new_york.md");
const NY_LAYOFF_NEXT_STEPS: &str =
    include_str!("../../templates/notations/neon_law/layoff_next_steps__new_york.md");
const NY_DOCUMENT_REVIEW_MEMO: &str =
    include_str!("../../templates/notations/neon_law/document_review_memo__new_york.md");
const NY_PLAN_LETTER: &str =
    include_str!("../../templates/notations/neon_law/plan_letter__new_york.md");
const NV_DOCUMENT_REVIEW_MEMO: &str =
    include_str!("../../templates/notations/neon_law/document_review_memo__nevada.md");
const NV_PLAN_LETTER: &str =
    include_str!("../../templates/notations/neon_law/plan_letter__nevada.md");
const CA_DOCUMENT_REVIEW_MEMO: &str =
    include_str!("../../templates/notations/neon_law/document_review_memo__california.md");
const CA_PLAN_LETTER: &str =
    include_str!("../../templates/notations/neon_law/plan_letter__california.md");
const WA_DOCUMENT_REVIEW_MEMO: &str =
    include_str!("../../templates/notations/neon_law/document_review_memo__washington.md");
const WA_PLAN_LETTER: &str =
    include_str!("../../templates/notations/neon_law/plan_letter__washington.md");
const NV_TRAFFIC_CITATION_INTAKE: &str =
    include_str!("../../templates/notations/neon_law/traffic_citation_intake__nevada.md");
const WA_TRAFFIC_CITATION_INTAKE: &str =
    include_str!("../../templates/notations/neon_law/traffic_citation_intake__washington.md");
const CA_TRAFFIC_CITATION_INTAKE: &str =
    include_str!("../../templates/notations/neon_law/traffic_citation_intake__california.md");
const NY_TRAFFIC_CITATION_INTAKE: &str =
    include_str!("../../templates/notations/neon_law/traffic_citation_intake__new_york.md");
const NY_DIVORCE_FILING_CHECKLIST: &str =
    include_str!("../../templates/notations/neon_law/divorce_filing_checklist__new_york.md");
const NY_SUMMONS_WITH_NOTICE: &str =
    include_str!("../../templates/notations/neon_law/summons_with_notice__new_york.md");
const NY_VERIFIED_COMPLAINT: &str =
    include_str!("../../templates/notations/neon_law/verified_complaint__new_york.md");
const NY_AFFIDAVIT_OF_DEFENDANT: &str =
    include_str!("../../templates/notations/neon_law/affidavit_of_defendant__new_york.md");
const NY_SETTLEMENT_AGREEMENT: &str =
    include_str!("../../templates/notations/neon_law/settlement_agreement__new_york.md");
const NY_FINDINGS_OF_FACT: &str =
    include_str!("../../templates/notations/neon_law/findings_of_fact__new_york.md");
const NY_JUDGMENT_OF_DIVORCE: &str =
    include_str!("../../templates/notations/neon_law/judgment_of_divorce__new_york.md");
const FORM_990: &str =
    include_str!("../../templates/notations/forms/united_states/federal/irs/us__form_990.md");
const NATURALIZATION: &str = include_str!(
    "../../templates/notations/forms/united_states/federal/uscis/us__naturalization.md"
);
const NV_LLC: &str =
    include_str!("../../templates/notations/forms/united_states/nevada/state/nv__llc_formation.md");
const NV_PROFIT_CORP: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/state/nv__profit_corp_formation.md"
);
const NV_BUSINESS_TRUST: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/state/nv__business_trust_formation.md"
);
const NV_NONPROFIT: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/state/nv__nonprofit_501c3_formation.md"
);
const NV_ANNUAL_REPORT: &str =
    include_str!("../../templates/notations/forms/united_states/nevada/state/nv__annual_report.md");
const NV_DISSOLUTION: &str =
    include_str!("../../templates/notations/forms/united_states/nevada/state/nv__dissolution.md");
const NV_MODIFIED_BUSINESS_TAX: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/state/nv__modified_business_tax.md"
);
const NV_MJP_FIRM_REGISTRATION: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/state_bar/nv__mjp_firm_registration.md"
);
const NV_TRUST_ACCOUNT_CERTIFICATION: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/state_bar/nv__trust_account_certification.md"
);
const NV_IOLTA_ENROLLMENT: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/state_bar/nv__iolta_enrollment.md"
);
const CA_NAME_CHANGE_PETITION: &str = include_str!(
    "../../templates/notations/forms/united_states/california/california_superior_court/ca__name_change_petition.md"
);
const CA_NAME_CHANGE_ATTACHMENT: &str = include_str!(
    "../../templates/notations/forms/united_states/california/california_superior_court/ca__name_change_attachment.md"
);
const CA_NAME_CHANGE_ORDER_TO_SHOW_CAUSE: &str = include_str!(
    "../../templates/notations/forms/united_states/california/california_superior_court/ca__name_change_order_to_show_cause.md"
);
const CA_NAME_CHANGE_DECREE: &str = include_str!(
    "../../templates/notations/forms/united_states/california/california_superior_court/ca__name_change_decree.md"
);
const CA_CIVIL_CASE_COVER_SHEET: &str = include_str!(
    "../../templates/notations/forms/united_states/california/california_superior_court/ca__civil_case_cover_sheet.md"
);
const CA_SUBSTITUTION_OF_ATTORNEY: &str = include_str!(
    "../../templates/notations/forms/united_states/california/california_superior_court/mc050_review/ca__substitution_of_attorney.md"
);
const CA_GENDER_IDENTITY_NAME_CHANGE_PETITION: &str = include_str!(
    "../../templates/notations/forms/united_states/california/california_superior_court/ca__gender_identity_name_change_petition.md"
);
const CA_GENDER_IDENTITY_NAME_CHANGE_ORDER_TO_SHOW_CAUSE: &str = include_str!(
    "../../templates/notations/forms/united_states/california/california_superior_court/ca__gender_identity_name_change_order_to_show_cause.md"
);
const CA_GENDER_IDENTITY_NAME_CHANGE_DECREE: &str = include_str!(
    "../../templates/notations/forms/united_states/california/california_superior_court/ca__gender_identity_name_change_decree.md"
);
const CA_GENDER_RECOGNITION_PETITION: &str = include_str!(
    "../../templates/notations/forms/united_states/california/california_superior_court/ca__gender_recognition_petition.md"
);
const CA_GENDER_RECOGNITION_ORDER: &str = include_str!(
    "../../templates/notations/forms/united_states/california/california_superior_court/ca__gender_recognition_order.md"
);
const NV_ADULT_NAME_CHANGE_PETITION: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/nevada_supreme_court/nv__adult_name_change_petition.md"
);
const NV_DV_PROTECTION_ORDER_APPLICATION: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/nevada_supreme_court/nv__dv_protection_order_application.md"
);

const NV_CHARITABLE: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/state/nv__charitable_solicitation_registration.md"
);

/// A notation's card: the default link opens the show page at
/// `/notations/{slug}` (built from [`notation_preview_docs`]) — a letter's
/// paragraph-highlighted stage or a form's cover sheet — rather than the raw
/// GitHub source, which now lives as a link on that page instead. `slug`
/// names the document (`onboarding-letter`, `nevada-llc-formation`), not
/// just an eyebrow word, because it also becomes the URL's `{slug}` — and,
/// through the sitewide `stamp_document_title` path-derived tab title, the
/// words that title-case into the browser tab's title.
///
/// `eyebrow` names only the jurisdiction or authority (`"Nevada"`,
/// `"Federal"`, `"Firm"`) — LAW-53 moved the kind itself out of this
/// hand-typed line and into `kind`/`kind_label`/`category`, derived from
/// `src`'s own `kind:` frontmatter via [`views::kind_catalog::declared_kind`]
/// (the same classifier `S103` runs), so the card's kind can never drift
/// from what the template actually declares the way a hand-typed eyebrow
/// could (and had: a `kind: pleading` fixture once carried a `"Filing"`
/// eyebrow).
fn notation_card(
    eyebrow: &str,
    title: &str,
    slug: &str,
    summary: &str,
    src: &str,
) -> webapp::catalog_index::CatalogMaterial {
    let kind = views::kind_catalog::declared_kind(src).unwrap_or_default();
    let entry = views::kind_catalog::entries()
        .into_iter()
        .find(|entry| entry.kind == kind);
    webapp::catalog_index::CatalogMaterial {
        href: format!("/notations/{slug}"),
        eyebrow: eyebrow.to_string(),
        title: title.to_string(),
        summary: summary.to_string(),
        kind: kind.clone(),
        kind_label: entry.as_ref().map_or_else(String::new, |e| e.label.clone()),
        category: entry
            .as_ref()
            .map_or_else(String::new, |e| e.category.clone()),
        category_slug: entry.map_or_else(String::new, |e| e.category_slug.clone()),
    }
}

/// Every `kind:` value `S103` accepts (LAW-53), for `/notations`' kind
/// catalog section — a direct projection of `views::kind_catalog::entries()`,
/// itself built from `rules::kind::Kind`, so this list can never drift from
/// the gate.
fn kind_catalog_entries() -> Vec<webapp::notations_about::KindCatalogEntry> {
    views::kind_catalog::entries()
        .into_iter()
        .map(|entry| webapp::notations_about::KindCatalogEntry {
            kind: entry.kind,
            label: entry.label,
            category: entry.category,
            category_slug: entry.category_slug,
            definition: entry.definition,
            rules: entry
                .rules
                .into_iter()
                .map(|rule| webapp::notations_about::KindRule {
                    code: rule.code,
                    note: rule.note,
                })
                .collect(),
        })
        .collect()
}

/// One bundled notation's show-page content, projected from its own
/// Markdown by [`portal::notation_preview_doc`] — the same projection
/// `navigator notation preview` applies to a file on disk, so the local
/// preview and this published page cannot disagree.
fn preview_doc(slug: &str, source_path: &str, src: &str) -> webapp::notation_preview::PreviewDoc {
    portal::notation_preview_doc::from_markdown(
        slug,
        &format!("{NOTATIONS_BLOB_BASE}{source_path}"),
        src,
    )
}

const FORM_NV_LAS_VEGAS_SMALL_CLAIMS_COMPLAINT: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/las_vegas_justice_court/nv__las_vegas_small_claims_complaint.md"
);
const FORM_NV_LAS_VEGAS_SMALL_CLAIMS_COUNTERCLAIM: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/las_vegas_justice_court/nv__las_vegas_small_claims_counterclaim.md"
);
const FORM_NV_WASHOE_ADULT_NAME_CHANGE_PETITION: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/second_judicial_district_court/nv__washoe_adult_name_change_petition.md"
);
const FORM_NV_WASHOE_FEE_WAIVER_APPLICATION: &str = include_str!(
    "../../templates/notations/forms/united_states/nevada/second_judicial_district_court/nv__washoe_fee_waiver_application.md"
);
const FORM_NY_NC1_ADULT_NAME_CHANGE_PETITION: &str = include_str!(
    "../../templates/notations/forms/united_states/new_york/new_york_supreme_court/ny__nc1_adult_name_change_petition.md"
);
const FORM_NY_NC2_MINOR_NAME_CHANGE_PETITION: &str = include_str!(
    "../../templates/notations/forms/united_states/new_york/new_york_supreme_court/ny__nc2_minor_name_change_petition.md"
);
const FORM_NY_NC3_LIP_NAME_CHANGE_PETITION: &str = include_str!(
    "../../templates/notations/forms/united_states/new_york/new_york_supreme_court/ny__nc3_lip_name_change_petition.md"
);
const FORM_NY_NC4_FAMILY_NAME_CHANGE_PETITION: &str = include_str!(
    "../../templates/notations/forms/united_states/new_york/new_york_supreme_court/ny__nc4_family_name_change_petition.md"
);
const FORM_NY_NC5_FAMILY_NAME_CHANGE_SUPPLEMENT: &str = include_str!(
    "../../templates/notations/forms/united_states/new_york/new_york_supreme_court/ny__nc5_family_name_change_supplement.md"
);
const FORM_NY_PROBATE_PETITION: &str = include_str!(
    "../../templates/notations/forms/united_states/new_york/new_york_surrogates_court/ny__probate_petition.md"
);
const FORM_NY_CIV_SC50_STATEMENT_OF_CLAIM: &str = include_str!(
    "../../templates/notations/forms/united_states/new_york/nyc_civil_court/ny__civ_sc50_statement_of_claim.md"
);
const FORM_WA_ADULT_NAME_CHANGE_PETITION: &str = include_str!(
    "../../templates/notations/forms/united_states/washington/king_county_district_court/wa__adult_name_change_petition.md"
);
const FORM_WA_MINOR_NAME_CHANGE_PETITION: &str = include_str!(
    "../../templates/notations/forms/united_states/washington/king_county_district_court/wa__minor_name_change_petition.md"
);
const FORM_WA_SMALL_CLAIMS_NOTICE: &str = include_str!(
    "../../templates/notations/forms/united_states/washington/king_county_district_court/wa__small_claims_notice.md"
);
const FORM_WA_SMALL_CLAIMS_PLAINTIFF_PACKET: &str = include_str!(
    "../../templates/notations/forms/united_states/washington/king_county_district_court/wa__small_claims_plaintiff_packet.md"
);
const FORM_WA_BENTON_COUNTY_DECLARATION: &str = include_str!(
    "../../templates/notations/forms/united_states/washington/benton_county_superior_court/wa__benton_county_declaration.md"
);

/// Every published notation whose Workflow the start door may open intake
/// for: one per show page that declares a `workflow:`, keyed by its slug, with
/// the template code its source file names.
fn notation_start_offers() -> Vec<portal::start_door::NotationOffer> {
    notation_preview_docs()
        .into_iter()
        .filter(|doc| !doc.demo_workflow.is_empty())
        .filter_map(|doc| {
            let file = doc.source_href.rsplit('/').next()?;
            Some(portal::start_door::NotationOffer {
                template_code: file.strip_suffix(".md")?.to_string(),
                slug: doc.slug,
                title: doc.title,
            })
        })
        .collect()
}

/// Every bundled notation's show-page content — the sample letters, fixture
/// filings, and public government-form previews — the content
/// [`portal::dioxus_app::notation_preview_router`] serves at
/// `/notations/{slug}`.
#[allow(clippy::too_many_lines)]
// The literal source-to-preview inventory is reviewed as one catalog.
// large_stack_arrays: each PreviewDoc entry carries several strings, so the one
// catalog literal exceeds the stack-array threshold; keeping it a single reviewed
// literal is worth more than heap-lifting it.
#[allow(clippy::large_stack_arrays)]
fn notation_preview_docs() -> Vec<webapp::notation_preview::PreviewDoc> {
    let mut docs: Vec<_> = BUSINESS_NOTATIONS
        .iter()
        .map(|(slug, _, path, _, source)| preview_doc(slug, path, source))
        .collect();
    docs.extend([
        preview_doc(
            "onboarding-letter",
            "notations/neon_law/onboarding__letter.md",
            ONBOARDING,
        ),
        preview_doc(
            "offboarding-letter",
            "notations/neon_law/offboarding__letter.md",
            OFFBOARDING,
        ),
        preview_doc(
            "nevada-rescission-notice",
            "notations/neon_law/rescission_notice__nevada.md",
            RESCISSION_NOTICE,
        ),
        preview_doc(
            "nevada-witness-affidavit",
            "notations/neon_law/witness_affidavit__nevada.md",
            WITNESS_AFFIDAVIT,
        ),
        preview_doc(
            "nevada-answer-to-counterclaim",
            "notations/neon_law/answer_to_counterclaim__nevada.md",
            ANSWER_TO_COUNTERCLAIM,
        ),
        preview_doc(
            "nevada-engagement-letter",
            "notations/neon_law/engagement_letter__nevada.md",
            ENGAGEMENT_LETTER,
        ),
        preview_doc(
            "nevada-summons",
            "notations/neon_law/summons__nevada.md",
            SUMMONS,
        ),
        preview_doc(
            "nevada-estate-signing-preparation",
            "notations/neon_law/estate_signing_preparation__letter.md",
            ESTATE_SIGNING_PREPARATION,
        ),
        preview_doc(
            "new-york-severance-review-memo",
            "notations/neon_law/severance_review_memo__new_york.md",
            NY_SEVERANCE_REVIEW_MEMO,
        ),
        preview_doc(
            "new-york-non-compete-analysis",
            "notations/neon_law/non_compete_analysis__new_york.md",
            NY_NON_COMPETE_ANALYSIS,
        ),
        preview_doc(
            "new-york-severance-negotiation-letter",
            "notations/neon_law/severance_negotiation_letter__new_york.md",
            NY_SEVERANCE_NEGOTIATION_LETTER,
        ),
        preview_doc(
            "new-york-unemployment-appeal",
            "notations/neon_law/unemployment_appeal_letter__new_york.md",
            NY_UNEMPLOYMENT_APPEAL,
        ),
        preview_doc(
            "new-york-layoff-next-steps",
            "notations/neon_law/layoff_next_steps__new_york.md",
            NY_LAYOFF_NEXT_STEPS,
        ),
        preview_doc(
            "new-york-document-review-memo",
            "notations/neon_law/document_review_memo__new_york.md",
            NY_DOCUMENT_REVIEW_MEMO,
        ),
        preview_doc(
            "new-york-plan-letter",
            "notations/neon_law/plan_letter__new_york.md",
            NY_PLAN_LETTER,
        ),
        preview_doc(
            "nevada-document-review-memo",
            "notations/neon_law/document_review_memo__nevada.md",
            NV_DOCUMENT_REVIEW_MEMO,
        ),
        preview_doc(
            "nevada-plan-letter",
            "notations/neon_law/plan_letter__nevada.md",
            NV_PLAN_LETTER,
        ),
        preview_doc(
            "california-document-review-memo",
            "notations/neon_law/document_review_memo__california.md",
            CA_DOCUMENT_REVIEW_MEMO,
        ),
        preview_doc(
            "california-plan-letter",
            "notations/neon_law/plan_letter__california.md",
            CA_PLAN_LETTER,
        ),
        preview_doc(
            "washington-document-review-memo",
            "notations/neon_law/document_review_memo__washington.md",
            WA_DOCUMENT_REVIEW_MEMO,
        ),
        preview_doc(
            "washington-plan-letter",
            "notations/neon_law/plan_letter__washington.md",
            WA_PLAN_LETTER,
        ),
        preview_doc(
            "nevada-traffic-citation-intake",
            "notations/neon_law/traffic_citation_intake__nevada.md",
            NV_TRAFFIC_CITATION_INTAKE,
        ),
        preview_doc(
            "washington-traffic-citation-intake",
            "notations/neon_law/traffic_citation_intake__washington.md",
            WA_TRAFFIC_CITATION_INTAKE,
        ),
        preview_doc(
            "california-traffic-citation-intake",
            "notations/neon_law/traffic_citation_intake__california.md",
            CA_TRAFFIC_CITATION_INTAKE,
        ),
        preview_doc(
            "new-york-traffic-citation-intake",
            "notations/neon_law/traffic_citation_intake__new_york.md",
            NY_TRAFFIC_CITATION_INTAKE,
        ),
        preview_doc(
            "new-york-divorce-filing-checklist",
            "notations/neon_law/divorce_filing_checklist__new_york.md",
            NY_DIVORCE_FILING_CHECKLIST,
        ),
        preview_doc(
            "new-york-summons-with-notice",
            "notations/neon_law/summons_with_notice__new_york.md",
            NY_SUMMONS_WITH_NOTICE,
        ),
        preview_doc(
            "new-york-verified-complaint",
            "notations/neon_law/verified_complaint__new_york.md",
            NY_VERIFIED_COMPLAINT,
        ),
        preview_doc(
            "new-york-affidavit-of-defendant",
            "notations/neon_law/affidavit_of_defendant__new_york.md",
            NY_AFFIDAVIT_OF_DEFENDANT,
        ),
        preview_doc(
            "new-york-settlement-agreement",
            "notations/neon_law/settlement_agreement__new_york.md",
            NY_SETTLEMENT_AGREEMENT,
        ),
        preview_doc(
            "new-york-findings-of-fact",
            "notations/neon_law/findings_of_fact__new_york.md",
            NY_FINDINGS_OF_FACT,
        ),
        preview_doc(
            "new-york-judgment-of-divorce",
            "notations/neon_law/judgment_of_divorce__new_york.md",
            NY_JUDGMENT_OF_DIVORCE,
        ),
        preview_doc(
            "irs-form-990",
            "notations/forms/united_states/federal/irs/us__form_990.md",
            FORM_990,
        ),
        preview_doc(
            "application-for-naturalization",
            "notations/forms/united_states/federal/uscis/us__naturalization.md",
            NATURALIZATION,
        ),
        preview_doc(
            "nevada-llc-formation",
            "notations/forms/united_states/nevada/state/nv__llc_formation.md",
            NV_LLC,
        ),
        preview_doc(
            "nevada-profit-corporation-formation",
            "notations/forms/united_states/nevada/state/nv__profit_corp_formation.md",
            NV_PROFIT_CORP,
        ),
        preview_doc(
            "nevada-business-trust-formation",
            "notations/forms/united_states/nevada/state/nv__business_trust_formation.md",
            NV_BUSINESS_TRUST,
        ),
        preview_doc(
            "nevada-nonprofit-formation",
            "notations/forms/united_states/nevada/state/nv__nonprofit_501c3_formation.md",
            NV_NONPROFIT,
        ),
        preview_doc(
            "nevada-annual-list",
            "notations/forms/united_states/nevada/state/nv__annual_report.md",
            NV_ANNUAL_REPORT,
        ),
        preview_doc(
            "nevada-llc-dissolution",
            "notations/forms/united_states/nevada/state/nv__dissolution.md",
            NV_DISSOLUTION,
        ),
        preview_doc(
            "nevada-modified-business-tax",
            "notations/forms/united_states/nevada/state/nv__modified_business_tax.md",
            NV_MODIFIED_BUSINESS_TAX,
        ),
        preview_doc(
            "nevada-charitable-solicitation-registration",
            "notations/forms/united_states/nevada/state/nv__charitable_solicitation_registration.md",
            NV_CHARITABLE,
        ),
        preview_doc(
            "nevada-mjp-firm-registration",
            "notations/forms/united_states/nevada/state_bar/nv__mjp_firm_registration.md",
            NV_MJP_FIRM_REGISTRATION,
        ),
        preview_doc(
            "nevada-trust-account-certification",
            "notations/forms/united_states/nevada/state_bar/nv__trust_account_certification.md",
            NV_TRUST_ACCOUNT_CERTIFICATION,
        ),
        preview_doc(
            "nevada-iolta-enrollment",
            "notations/forms/united_states/nevada/state_bar/nv__iolta_enrollment.md",
            NV_IOLTA_ENROLLMENT,
        ),
        preview_doc(
            "california-name-change-petition",
            "notations/forms/united_states/california/california_superior_court/ca__name_change_petition.md",
            CA_NAME_CHANGE_PETITION,
        ),
        preview_doc(
            "california-name-change-attachment",
            "notations/forms/united_states/california/california_superior_court/ca__name_change_attachment.md",
            CA_NAME_CHANGE_ATTACHMENT,
        ),
        preview_doc(
            "california-name-change-order-to-show-cause",
            "notations/forms/united_states/california/california_superior_court/ca__name_change_order_to_show_cause.md",
            CA_NAME_CHANGE_ORDER_TO_SHOW_CAUSE,
        ),
        preview_doc(
            "california-name-change-decree",
            "notations/forms/united_states/california/california_superior_court/ca__name_change_decree.md",
            CA_NAME_CHANGE_DECREE,
        ),
        preview_doc(
            "california-civil-case-cover-sheet",
            "notations/forms/united_states/california/california_superior_court/ca__civil_case_cover_sheet.md",
            CA_CIVIL_CASE_COVER_SHEET,
        ),
        preview_doc(
            "california-substitution-of-attorney",
            "notations/forms/united_states/california/california_superior_court/mc050_review/ca__substitution_of_attorney.md",
            CA_SUBSTITUTION_OF_ATTORNEY,
        ),
        preview_doc(
            "california-gender-identity-name-change-petition",
            "notations/forms/united_states/california/california_superior_court/ca__gender_identity_name_change_petition.md",
            CA_GENDER_IDENTITY_NAME_CHANGE_PETITION,
        ),
        preview_doc(
            "california-gender-identity-name-change-order-to-show-cause",
            "notations/forms/united_states/california/california_superior_court/ca__gender_identity_name_change_order_to_show_cause.md",
            CA_GENDER_IDENTITY_NAME_CHANGE_ORDER_TO_SHOW_CAUSE,
        ),
        preview_doc(
            "california-gender-identity-name-change-decree",
            "notations/forms/united_states/california/california_superior_court/ca__gender_identity_name_change_decree.md",
            CA_GENDER_IDENTITY_NAME_CHANGE_DECREE,
        ),
        preview_doc(
            "california-gender-recognition-petition",
            "notations/forms/united_states/california/california_superior_court/ca__gender_recognition_petition.md",
            CA_GENDER_RECOGNITION_PETITION,
        ),
        preview_doc(
            "california-gender-recognition-order",
            "notations/forms/united_states/california/california_superior_court/ca__gender_recognition_order.md",
            CA_GENDER_RECOGNITION_ORDER,
        ),
        preview_doc(
            "nevada-adult-name-change-petition",
            "notations/forms/united_states/nevada/nevada_supreme_court/nv__adult_name_change_petition.md",
            NV_ADULT_NAME_CHANGE_PETITION,
        ),
        preview_doc(
            "nevada-dv-protection-order-application",
            "notations/forms/united_states/nevada/nevada_supreme_court/nv__dv_protection_order_application.md",
            NV_DV_PROTECTION_ORDER_APPLICATION,
        ),
        preview_doc(
            "nv-las-vegas-small-claims-complaint",
            "notations/forms/united_states/nevada/las_vegas_justice_court/nv__las_vegas_small_claims_complaint.md",
            FORM_NV_LAS_VEGAS_SMALL_CLAIMS_COMPLAINT,
        ),
        preview_doc(
            "nv-las-vegas-small-claims-counterclaim",
            "notations/forms/united_states/nevada/las_vegas_justice_court/nv__las_vegas_small_claims_counterclaim.md",
            FORM_NV_LAS_VEGAS_SMALL_CLAIMS_COUNTERCLAIM,
        ),
        preview_doc(
            "nv-washoe-adult-name-change-petition",
            "notations/forms/united_states/nevada/second_judicial_district_court/nv__washoe_adult_name_change_petition.md",
            FORM_NV_WASHOE_ADULT_NAME_CHANGE_PETITION,
        ),
        preview_doc(
            "nv-washoe-fee-waiver-application",
            "notations/forms/united_states/nevada/second_judicial_district_court/nv__washoe_fee_waiver_application.md",
            FORM_NV_WASHOE_FEE_WAIVER_APPLICATION,
        ),
        preview_doc(
            "ny-nc1-adult-name-change-petition",
            "notations/forms/united_states/new_york/new_york_supreme_court/ny__nc1_adult_name_change_petition.md",
            FORM_NY_NC1_ADULT_NAME_CHANGE_PETITION,
        ),
        preview_doc(
            "ny-nc2-minor-name-change-petition",
            "notations/forms/united_states/new_york/new_york_supreme_court/ny__nc2_minor_name_change_petition.md",
            FORM_NY_NC2_MINOR_NAME_CHANGE_PETITION,
        ),
        preview_doc(
            "ny-nc3-lip-name-change-petition",
            "notations/forms/united_states/new_york/new_york_supreme_court/ny__nc3_lip_name_change_petition.md",
            FORM_NY_NC3_LIP_NAME_CHANGE_PETITION,
        ),
        preview_doc(
            "ny-nc4-family-name-change-petition",
            "notations/forms/united_states/new_york/new_york_supreme_court/ny__nc4_family_name_change_petition.md",
            FORM_NY_NC4_FAMILY_NAME_CHANGE_PETITION,
        ),
        preview_doc(
            "ny-nc5-family-name-change-supplement",
            "notations/forms/united_states/new_york/new_york_supreme_court/ny__nc5_family_name_change_supplement.md",
            FORM_NY_NC5_FAMILY_NAME_CHANGE_SUPPLEMENT,
        ),
        preview_doc(
            "ny-probate-petition",
            "notations/forms/united_states/new_york/new_york_surrogates_court/ny__probate_petition.md",
            FORM_NY_PROBATE_PETITION,
        ),
        preview_doc(
            "ny-civ-sc50-statement-of-claim",
            "notations/forms/united_states/new_york/nyc_civil_court/ny__civ_sc50_statement_of_claim.md",
            FORM_NY_CIV_SC50_STATEMENT_OF_CLAIM,
        ),
        preview_doc(
            "wa-adult-name-change-petition",
            "notations/forms/united_states/washington/king_county_district_court/wa__adult_name_change_petition.md",
            FORM_WA_ADULT_NAME_CHANGE_PETITION,
        ),
        preview_doc(
            "wa-minor-name-change-petition",
            "notations/forms/united_states/washington/king_county_district_court/wa__minor_name_change_petition.md",
            FORM_WA_MINOR_NAME_CHANGE_PETITION,
        ),
        preview_doc(
            "wa-small-claims-notice",
            "notations/forms/united_states/washington/king_county_district_court/wa__small_claims_notice.md",
            FORM_WA_SMALL_CLAIMS_NOTICE,
        ),
        preview_doc(
            "wa-small-claims-plaintiff-packet",
            "notations/forms/united_states/washington/king_county_district_court/wa__small_claims_plaintiff_packet.md",
            FORM_WA_SMALL_CLAIMS_PLAINTIFF_PACKET,
        ),
        preview_doc(
            "wa-benton-county-declaration",
            "notations/forms/united_states/washington/benton_county_superior_court/wa__benton_county_declaration.md",
            FORM_WA_BENTON_COUNTY_DECLARATION,
        ),
    ]);
    docs.retain(|doc| views::notations::allows_public_preview(&doc.source));
    docs
}

/// The `/notations/about` story: the format's four slides from the English
/// catalog and the kind catalog `S103` validates against.
fn notations_about_content() -> webapp::notations_about::NotationsAboutContent {
    webapp::notations_about::NotationsAboutContent {
        introduction: crate::locales::notations_content(),
        kinds: kind_catalog_entries(),
    }
}

/// The public `/notations` catalog: the bundled letters and filings, plus
/// the public preview templates from `templates/notations/forms/`.
#[allow(clippy::too_many_lines)] // The literal public inventory stays aligned with the preview catalog above.
fn notations_index_content() -> webapp::catalog_index::CatalogIndexContent {
    let mut content = webapp::catalog_index::CatalogIndexContent {
        title: NOTATIONS_INDEX_TITLE.to_string(),
        lede: crate::locales::notations_content().meta_description,
        about_href: portal::dioxus_app::NOTATIONS_ABOUT_PATH.to_string(),
        materials: vec![
            notation_card(
                "Firm",
                "Onboarding Letter",
                "onboarding-letter",
                "The sample letter that opens a matter (`onboarding__letter`).",
                ONBOARDING,
            ),
            notation_card(
                "Firm",
                "Closing Letter",
                "offboarding-letter",
                "The sample letter that closes a matter (`offboarding__letter`).",
                OFFBOARDING,
            ),
            notation_card(
                "Nevada",
                "Notice of Rescission",
                "nevada-rescission-notice",
                "Fixture notice of rescission for a Nevada matter.",
                RESCISSION_NOTICE,
            ),
            notation_card(
                "Nevada",
                "Affidavit of Percipient Witness",
                "nevada-witness-affidavit",
                "Fixture affidavit of a percipient witness for a Nevada matter.",
                WITNESS_AFFIDAVIT,
            ),
            notation_card(
                "Nevada",
                "Answer to Counterclaim",
                "nevada-answer-to-counterclaim",
                "Fixture answer to a counterclaim in Nevada.",
                ANSWER_TO_COUNTERCLAIM,
            ),
            notation_card(
                "Nevada",
                "Engagement Letter — Arbitration",
                "nevada-engagement-letter",
                "Fixture arbitration engagement letter for a Nevada matter.",
                ENGAGEMENT_LETTER,
            ),
            notation_card(
                "Nevada",
                "Summons",
                "nevada-summons",
                "Fixture civil summons for a Nevada matter.",
                SUMMONS,
            ),
            notation_card(
                "Nevada",
                "Prepare for Your Signing",
                "nevada-estate-signing-preparation",
                "The client email sent ahead of an estate-plan signing ceremony (`estate_signing_preparation__letter`).",
                ESTATE_SIGNING_PREPARATION,
            ),
            notation_card(
                "New York",
                "Severance Review Memo",
                "new-york-severance-review-memo",
                "The memo reviewing a New York separation agreement against the OWBPA windows (`severance_review_memo__new_york`).",
                NY_SEVERANCE_REVIEW_MEMO,
            ),
            notation_card(
                "New York",
                "Non-Compete Analysis",
                "new-york-non-compete-analysis",
                "The analysis of whether a New York restrictive covenant binds the client (`non_compete_analysis__new_york`).",
                NY_NON_COMPETE_ANALYSIS,
            ),
            notation_card(
                "New York",
                "Severance Negotiation Letter",
                "new-york-severance-negotiation-letter",
                "The letter answering a severance offer and opening the negotiation (`severance_negotiation_letter__new_york`).",
                NY_SEVERANCE_NEGOTIATION_LETTER,
            ),
            notation_card(
                "New York",
                "Unemployment Appeal Letter",
                "new-york-unemployment-appeal",
                "The appeal of a denied New York unemployment claim, filed inside the thirty-day window (`unemployment_appeal_letter__new_york`).",
                NY_UNEMPLOYMENT_APPEAL,
            ),
            notation_card(
                "New York",
                "Layoff Next Steps",
                "new-york-layoff-next-steps",
                "The client one-pager for the days after a layoff (`layoff_next_steps__new_york`).",
                NY_LAYOFF_NEXT_STEPS,
            ),
            notation_card(
                "New York",
                "Document Review Memo",
                "new-york-document-review-memo",
                "The plan memo reviewing one New York document against the rights in play (`document_review_memo__new_york`).",
                NY_DOCUMENT_REVIEW_MEMO,
            ),
            notation_card(
                "New York",
                "Plan Letter",
                "new-york-plan-letter",
                "The letter the Firm drafts at a member's direction under a New York plan (`plan_letter__new_york`).",
                NY_PLAN_LETTER,
            ),
            notation_card(
                "Nevada",
                "Document Review Memo",
                "nevada-document-review-memo",
                "The plan memo reviewing one Nevada document against the rights in play (`document_review_memo__nevada`).",
                NV_DOCUMENT_REVIEW_MEMO,
            ),
            notation_card(
                "Nevada",
                "Plan Letter",
                "nevada-plan-letter",
                "The letter the Firm drafts at a member's direction under a Nevada plan (`plan_letter__nevada`).",
                NV_PLAN_LETTER,
            ),
            notation_card(
                "California",
                "Document Review Memo",
                "california-document-review-memo",
                "The plan memo reviewing one California document against the rights in play (`document_review_memo__california`).",
                CA_DOCUMENT_REVIEW_MEMO,
            ),
            notation_card(
                "California",
                "Plan Letter",
                "california-plan-letter",
                "The letter the Firm drafts at a member's direction under a California plan (`plan_letter__california`).",
                CA_PLAN_LETTER,
            ),
            notation_card(
                "Washington",
                "Document Review Memo",
                "washington-document-review-memo",
                "The plan memo reviewing one Washington document against the rights in play (`document_review_memo__washington`).",
                WA_DOCUMENT_REVIEW_MEMO,
            ),
            notation_card(
                "Washington",
                "Plan Letter",
                "washington-plan-letter",
                "The letter the Firm drafts at a member's direction under a Washington plan (`plan_letter__washington`).",
                WA_PLAN_LETTER,
            ),
            notation_card(
                "Nevada",
                "Traffic Citation Intake",
                "nevada-traffic-citation-intake",
                "The intake questionnaire for a Nevada traffic citation, by county (`traffic_citation_intake__nevada`).",
                NV_TRAFFIC_CITATION_INTAKE,
            ),
            notation_card(
                "Washington",
                "Traffic Citation Intake",
                "washington-traffic-citation-intake",
                "The intake questionnaire for a Washington traffic citation, by county (`traffic_citation_intake__washington`).",
                WA_TRAFFIC_CITATION_INTAKE,
            ),
            notation_card(
                "California",
                "Traffic Citation Intake",
                "california-traffic-citation-intake",
                "The intake questionnaire for a California traffic citation, by county (`traffic_citation_intake__california`).",
                CA_TRAFFIC_CITATION_INTAKE,
            ),
            notation_card(
                "New York",
                "Traffic Citation Intake",
                "new-york-traffic-citation-intake",
                "The intake questionnaire for a New York traffic citation, by county (`traffic_citation_intake__new_york`).",
                NY_TRAFFIC_CITATION_INTAKE,
        ),
            notation_card(
                "New York",
                "Uncontested Divorce Filing Checklist",
                "new-york-divorce-filing-checklist",
                "The Firm's ordered filing steps, from the index number to the certificate of dissolution (`divorce_filing_checklist__new_york`).",
                NY_DIVORCE_FILING_CHECKLIST,
            ),
            notation_card(
                "New York",
                "Summons with Notice",
                "new-york-summons-with-notice",
                "The first filing route: a summons that states the divorce action without a complaint (`summons_with_notice__new_york`).",
                NY_SUMMONS_WITH_NOTICE,
            ),
            notation_card(
                "New York",
                "Verified Complaint",
                "new-york-verified-complaint",
                "The second filing route: the complaint the plaintiff-spouse verifies (`verified_complaint__new_york`).",
                NY_VERIFIED_COMPLAINT,
            ),
            notation_card(
                "New York",
                "Affidavit of Defendant",
                "new-york-affidavit-of-defendant",
                "The defendant-spouse's acknowledgment that service arrived and the action is not contested (`affidavit_of_defendant__new_york`).",
                NY_AFFIDAVIT_OF_DEFENDANT,
            ),
            notation_card(
                "New York",
                "Settlement Agreement",
                "new-york-settlement-agreement",
                "The couple's agreed terms, assembled from the Clause library (`settlement_agreement__new_york`).",
                NY_SETTLEMENT_AGREEMENT,
            ),
            notation_card(
                "New York",
                "Findings of Fact and Conclusions of Law",
                "new-york-findings-of-fact",
                "The findings supporting the judgment of divorce (`findings_of_fact__new_york`).",
                NY_FINDINGS_OF_FACT,
            ),
            notation_card(
                "New York",
                "Judgment of Divorce",
                "new-york-judgment-of-divorce",
                "The decree the court signs, incorporating the agreement without merging it (`judgment_of_divorce__new_york`).",
                NY_JUDGMENT_OF_DIVORCE,
            ),
            notation_card(
                "Federal",
                "IRS Form 990",
                "irs-form-990",
                "Return of Organization Exempt From Income Tax.",
                FORM_990,
            ),
            notation_card(
                "Federal",
                "Application for Naturalization (N-400)",
                "application-for-naturalization",
                "Intake summary for Form N-400.",
                NATURALIZATION,
            ),
            notation_card(
                "Nevada",
                "Nevada LLC Formation",
                "nevada-llc-formation",
                "Articles of organization for a Nevada limited-liability company.",
                NV_LLC,
            ),
            notation_card(
                "Nevada",
                "Nevada Profit Corporation Formation",
                "nevada-profit-corporation-formation",
                "Articles of incorporation for a Nevada profit corporation.",
                NV_PROFIT_CORP,
            ),
            notation_card(
                "Nevada",
                "Nevada Business Trust Formation",
                "nevada-business-trust-formation",
                "Certificate of business trust for Nevada.",
                NV_BUSINESS_TRUST,
            ),
            notation_card(
                "Nevada",
                "Nevada Nonprofit Articles of Incorporation (501(c)(3))",
                "nevada-nonprofit-formation",
                "Articles that form a Nevada nonprofit seeking 501(c)(3) status.",
                NV_NONPROFIT,
            ),
            notation_card(
                "Nevada",
                "Nevada Annual List",
                "nevada-annual-list",
                "Annual list of managers, members, and registered agent.",
                NV_ANNUAL_REPORT,
            ),
            notation_card(
                "Nevada",
                "Nevada LLC Articles of Dissolution",
                "nevada-llc-dissolution",
                "The filing that dissolves a Nevada LLC.",
                NV_DISSOLUTION,
            ),
            notation_card(
                "Nevada",
                "Nevada Modified Business Tax Return",
                "nevada-modified-business-tax",
                "Nevada Modified Business Tax return.",
                NV_MODIFIED_BUSINESS_TAX,
            ),
            notation_card(
                "Nevada",
                "Nevada Charitable Solicitation Registration",
                "nevada-charitable-solicitation-registration",
                "Registration before soliciting donations in Nevada.",
                NV_CHARITABLE,
            ),
            notation_card(
                "Nevada",
                "Nevada Multijurisdictional Law Firm Registration (RPC 7.5A)",
                "nevada-mjp-firm-registration",
                "State Bar of Nevada registration for a firm with offices in Nevada and elsewhere.",
                NV_MJP_FIRM_REGISTRATION,
            ),
            notation_card(
                "Nevada",
                "Nevada Trust Account Certification (SCR 78 and 217)",
                "nevada-trust-account-certification",
                "A State Bar of Nevada member's trust-account certification of compliance and consent.",
                NV_TRUST_ACCOUNT_CERTIFICATION,
            ),
            notation_card(
                "Nevada",
                "Nevada IOLTA Enrollment",
                "nevada-iolta-enrollment",
                "Tells a Nevada bank to open a trust account as an IOLTA.",
                NV_IOLTA_ENROLLMENT,
            ),
            notation_card(
                "California",
                "Petition for Change of Name (NC-100)",
                "california-name-change-petition",
                "The petition that opens a California name-change case.",
                CA_NAME_CHANGE_PETITION,
            ),
            notation_card(
                "California",
                "Name and Information About the Person Whose Name is to be Changed (NC-110)",
                "california-name-change-attachment",
                "The NC-110 attachment carrying birthplace, reason, and other petition detail.",
                CA_NAME_CHANGE_ATTACHMENT,
            ),
            notation_card(
                "California",
                "Order to Show Cause—Change of Name (NC-120)",
                "california-name-change-order-to-show-cause",
                "The order setting the hearing on a California name change.",
                CA_NAME_CHANGE_ORDER_TO_SHOW_CAUSE,
            ),
            notation_card(
                "California",
                "Decree Changing Name (NC-130)",
                "california-name-change-decree",
                "The court order that finalizes a California name change.",
                CA_NAME_CHANGE_DECREE,
            ),
            notation_card(
                "California",
                "Civil Case Cover Sheet (CM-010)",
                "california-civil-case-cover-sheet",
                "The cover sheet that opens a California civil case.",
                CA_CIVIL_CASE_COVER_SHEET,
            ),
            notation_card(
                "California",
                "Substitution of Attorney—Civil (MC-050)",
                "california-substitution-of-attorney",
                "Replaces one attorney with another by consent in a California civil case.",
                CA_SUBSTITUTION_OF_ATTORNEY,
            ),
            notation_card(
                "California",
                "Petition for Change of Name to Conform to Gender Identity (NC-200)",
                "california-gender-identity-name-change-petition",
                "Asks a California court for a name change that conforms to gender identity.",
                CA_GENDER_IDENTITY_NAME_CHANGE_PETITION,
            ),
            notation_card(
                "California",
                "Order to Show Cause—Change of Name to Conform to Gender Identity (NC-225)",
                "california-gender-identity-name-change-order-to-show-cause",
                "The order setting the hearing on a gender-identity name change.",
                CA_GENDER_IDENTITY_NAME_CHANGE_ORDER_TO_SHOW_CAUSE,
            ),
            notation_card(
                "California",
                "Decree Changing Name to Conform to Gender Identity (NC-230)",
                "california-gender-identity-name-change-decree",
                "The court order finalizing a gender-identity name change.",
                CA_GENDER_IDENTITY_NAME_CHANGE_DECREE,
            ),
            notation_card(
                "California",
                "Petition for Recognition of Gender Change (NC-300)",
                "california-gender-recognition-petition",
                "Asks a California court to recognize a gender change and order new certificates.",
                CA_GENDER_RECOGNITION_PETITION,
            ),
            notation_card(
                "California",
                "Order Recognizing Gender Change (NC-330)",
                "california-gender-recognition-order",
                "The court order recognizing a gender change and directing new certificates.",
                CA_GENDER_RECOGNITION_ORDER,
            ),
            notation_card(
                "Nevada",
                "Petition for Adult Name Change",
                "nevada-adult-name-change-petition",
                "The statewide petition for an adult to change their name in Nevada.",
                NV_ADULT_NAME_CHANGE_PETITION,
            ),
            notation_card(
                "Nevada",
                "Application for Protection Order Against Domestic Violence",
                "nevada-dv-protection-order-application",
                "The statewide application for a Nevada domestic-violence protection order.",
                NV_DV_PROTECTION_ORDER_APPLICATION,
            ),
        ],
        contact_email: views::brand::firm_email().to_string(),
        footnote: String::new(),
        include_testimonials: false,
        brand_key: String::new(),
    };
    content.materials.push(notation_card(
        "Nevada",
        "Small Claims Complaint (Las Vegas)",
        "nv-las-vegas-small-claims-complaint",
        "Bundled court-form notation.",
        FORM_NV_LAS_VEGAS_SMALL_CLAIMS_COMPLAINT,
    ));
    content.materials.push(notation_card(
        "Nevada",
        "Small Claims Counterclaim (Las Vegas)",
        "nv-las-vegas-small-claims-counterclaim",
        "Bundled court-form notation.",
        FORM_NV_LAS_VEGAS_SMALL_CLAIMS_COUNTERCLAIM,
    ));
    content.materials.push(notation_card(
        "Nevada",
        "Petition for Adult Name Change (Washoe)",
        "nv-washoe-adult-name-change-petition",
        "Bundled court-form notation.",
        FORM_NV_WASHOE_ADULT_NAME_CHANGE_PETITION,
    ));
    content.materials.push(notation_card(
        "Nevada",
        "Application for Waiver of Fees and Costs (Washoe)",
        "nv-washoe-fee-waiver-application",
        "Bundled court-form notation.",
        FORM_NV_WASHOE_FEE_WAIVER_APPLICATION,
    ));
    content.materials.push(notation_card(
        "New York",
        "Name Change and/or Sex Designation Change Petition — Individual Adult (New York)",
        "ny-nc1-adult-name-change-petition",
        "Bundled court-form notation.",
        FORM_NY_NC1_ADULT_NAME_CHANGE_PETITION,
    ));
    content.materials.push(notation_card(
        "New York",
        "Name Change and/or Sex Designation Change Petition for an Individual Minor (New York)",
        "ny-nc2-minor-name-change-petition",
        "Bundled court-form notation.",
        FORM_NY_NC2_MINOR_NAME_CHANGE_PETITION,
    ));
    content.materials.push(notation_card(
        "New York",
        "Name Change and/or Sex Designation Change Petition for a Legally Incapacitated Person (New York)",
        "ny-nc3-lip-name-change-petition",
        "Bundled court-form notation.",
        FORM_NY_NC3_LIP_NAME_CHANGE_PETITION,
    ));
    content.materials.push(notation_card(
        "New York",
        "Family Name Change Petition (New York)",
        "ny-nc4-family-name-change-petition",
        "Bundled court-form notation.",
        FORM_NY_NC4_FAMILY_NAME_CHANGE_PETITION,
    ));
    content.materials.push(notation_card(
        "New York",
        "Family Name Change Supplement (New York)",
        "ny-nc5-family-name-change-supplement",
        "Bundled court-form notation.",
        FORM_NY_NC5_FAMILY_NAME_CHANGE_SUPPLEMENT,
    ));
    content.materials.push(notation_card(
        "New York",
        "Petition for Probate and Letters Testamentary (New York)",
        "ny-probate-petition",
        "Bundled court-form notation.",
        FORM_NY_PROBATE_PETITION,
    ));
    content.materials.push(notation_card(
        "New York",
        "Statement of Claim (Small Claims)",
        "ny-civ-sc50-statement-of-claim",
        "New York City Civil Court small claims form CIV-SC-50.",
        FORM_NY_CIV_SC50_STATEMENT_OF_CLAIM,
    ));
    content.materials.push(notation_card(
        "Washington",
        "Petition for Name Change (Individual)",
        "wa-adult-name-change-petition",
        "Bundled court-form notation.",
        FORM_WA_ADULT_NAME_CHANGE_PETITION,
    ));
    content.materials.push(notation_card(
        "Washington",
        "Petition for Minor Child Name Change",
        "wa-minor-name-change-petition",
        "Bundled court-form notation.",
        FORM_WA_MINOR_NAME_CHANGE_PETITION,
    ));
    content.materials.push(notation_card(
        "Washington",
        "Notice of Small Claim",
        "wa-small-claims-notice",
        "Bundled court-form notation.",
        FORM_WA_SMALL_CLAIMS_NOTICE,
    ));
    content.materials.push(notation_card(
        "Washington",
        "Small Claims Packet — Plaintiff",
        "wa-small-claims-plaintiff-packet",
        "Bundled court-form notation.",
        FORM_WA_SMALL_CLAIMS_PLAINTIFF_PACKET,
    ));
    content.materials.push(notation_card(
        "Washington",
        "Client Declaration — Benton County Superior Court",
        "wa-benton-county-declaration",
        "Bundled court-form notation.",
        FORM_WA_BENTON_COUNTY_DECLARATION,
    ));
    let business = BUSINESS_NOTATIONS
        .iter()
        .map(|(slug, title, _, summary, source)| {
            let jurisdiction = if matches!(*slug, "employee-offer-letter" | "basic-will") {
                "United States"
            } else {
                "Business · lawyer review"
            };
            notation_card(jurisdiction, title, slug, summary, source)
        });
    content.materials.splice(0..0, business);
    content
}

fn vesta_private_plan_routes(
    state: &AppState,
    invitation: Option<&str>,
    apple_invitation: Option<&str>,
) -> Router {
    portal::lead_capture::private_estate_plan_router(
        state,
        views::brand::VESTA_PLAN_PATH,
        invitation,
        locales::private_estate_plan,
    )
    .merge(portal::lead_capture::private_estate_plan_router(
        state,
        views::brand::VESTA_APPLE_PLAN_PATH,
        apple_invitation,
        locales::private_estate_plan,
    ))
}

/// The firm host's public Dioxus SSR pages, as raw routers for
/// [`portal::bootstrap`]'s `host_dioxus` argument. `bootstrap` wraps each in
/// the anonymous-access session boundary and the shared layer stack, exactly as
/// it does the built-in Dioxus routes.
///
/// Takes `state` because the content-backed pages (e.g. `/blog`) read request
/// state (the database handle) the router injects into the render context; the
/// brand-only pages ignore it.
#[must_use]
#[allow(clippy::too_many_lines)] // A flat list of the firm's public page routers.
pub fn firm_public_dioxus_routers(state: &AppState) -> Vec<Router> {
    let mut routers = vec![
        dioxus_app::blog_index_router(state.application_store.clone()),
        dioxus_app::blog_post_router(state.application_store.clone()),
    ];
    // Resolve the branding from `state.brand_bundle` (mirroring `bootstrap`)
    // rather than the ambient `current()`: this content is baked at
    // router-build time, before any request scopes branding.
    let branding = state
        .brand_bundle
        .as_ref()
        .map_or(&views::brand::DEFAULT_BRANDING, |bundle| {
            views::brand::Branding::from_manifest(&bundle.manifest)
        });
    routers.push(dioxus_app::catalog_index_router(
        dioxus_app::NOTATIONS_INDEX_PATH,
        notations_index_content(),
        state.application_store.clone(),
    ));
    routers.push(dioxus_app::notations_about_router(notations_about_content()));
    // Also carries `navigator notation preview`'s draft door (LAW-29): a
    // pushed template, stored and addressable but explicitly not run. Both
    // mounts share one `FullstackState` deliberately — see the function's
    // own doc comment.
    routers.push(dioxus_app::notation_preview_router(
        notation_preview_docs(),
        webapp::notation_preview::NotationPreviewMode::Published,
        Some(state.application_store.clone()),
    ));
    let alternate = crate::guieb_shook::shared_routes(branding, state);
    let with_guieb_shook = |router: Router| {
        router.layer(from_fn_with_state(
            alternate.clone(),
            dioxus_app::guieb_shook_public_override,
        ))
    };
    let contact_copy = branded_map(branding, "/contact", |resolved| {
        webapp::contact_page::InjectedContact(resolve_firm_contact_content(resolved))
    });
    let contact = with_guieb_shook(with_branded(
        dioxus_app::contact_router(
            "/contact",
            resolve_firm_contact_content(branding),
            state.sessions.clone(),
            portal::secure_cookies(state),
        ),
        contact_copy,
    ));
    routers.push(if branding.firm_family.is_empty() {
        contact
    } else {
        contact.layer(from_fn(redirect_neon_contact))
    });
    routers.push(with_guieb_shook(with_branded(
        dioxus_app::contact_sent_router("/contact/sent", resolve_firm_contact_content(branding)),
        branded_map(branding, "/contact/sent", |resolved| {
            webapp::contact_page::InjectedContact(resolve_firm_contact_content(resolved))
        }),
    )));
    // The team's public copy is a small static catalog on Guieb & Shook; the
    // public roster never reads person records or client data. Other hosts
    // 404 the path and link the directory on this host.
    let team_branding = views::brand::BrandKey::GuiebShook.resolve_branding(branding);
    let team = locales::team(team_branding);
    routers.push(dioxus_app::team_index_router(
        "/team",
        webapp::team_page::TeamIndexContent {
            head_title: team.head_title.clone(),
            meta_description: team.meta_description.clone(),
            og_description: team.og_description.clone(),
            page_title: team.page_title,
            members: team
                .members
                .iter()
                .map(|member| webapp::team_page::TeamMemberSummary {
                    name: member.name.clone(),
                    href: member.href.clone(),
                })
                .collect(),
        },
    ));
    for (path, profile) in team.profiles {
        routers.push(dioxus_app::team_profile_router(
            &path,
            webapp::team_page::TeamProfileContent {
                head_title: format!("{} | {}", team_branding.firm.site_name, profile.name),
                meta_description: profile.biography.clone(),
                og_description: None,
                name: profile.name,
                biography: profile.biography,
                linkedin_url: profile.linkedin_url,
            },
        ));
    }
    // The Vesta `/world` calculated astrocartography page: brand-specific
    // content (title, Aster artwork, country options) baked per brand here,
    // the route itself 404'd off Vesta by `reject_unpublished_firm_path`.
    // The country options resolve from the bundled GeoNames index at
    // router-build time; they carry no visitor data.
    let world_copy = branded_map(branding, "/world", |resolved| {
        webapp::world_page::InjectedWorld(resolve_world_content(resolved))
    });
    routers.push(with_branded(
        dioxus_app::world_router("/world", resolve_world_content(branding)),
        world_copy,
    ));
    routers.push(vesta_private_plan_routes(
        state,
        std::env::var("NAVIGATOR_VESTA_PLAN_INVITATION")
            .ok()
            .as_deref(),
        std::env::var("NAVIGATOR_VESTA_APPLE_PLAN_INVITATION")
            .ok()
            .as_deref(),
    ));
    let deployment_host = state.canonical_host.host();
    let home = resolve_firm_home_content(branding, deployment_host);
    // The home page (`/`): static copy plus the store's approved testimonials.
    // The practice boxes on `/` are the YAML catalog workshop slides
    // reuse — one list, not a second Rust copy. Slides always expand the
    // Neon catalog, even when another host is serving `/`.
    let practice_catalog = locales::home(&views::brand::DEFAULT_BRANDING)
        .practices
        .clone();
    let home_copy = branded_map(branding, "/", |resolved| webapp::home::InjectedHome {
        content: resolve_firm_home_content(resolved, deployment_host),
        lead_capture: Some(home_lead_capture(resolved)),
        brand_key: resolved.brand_key.as_str().to_string(),
    });
    routers.push(with_guieb_shook(with_branded(
        dioxus_app::home_router(
            "/",
            home,
            state.application_store.clone(),
            Some(home_lead_capture(branding)),
            state.sessions.clone(),
            portal::secure_cookies(state),
        ),
        home_copy,
    )));
    routers.push(dioxus_app::marketing_page_router(
        views::brand::SAME_DAY_LEGAL_APP_PATH,
        locales::same_day_legal_app(),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    let testimonials_copy = branded_map(branding, "/testimonials", |resolved| {
        webapp::testimonials_page::InjectedTestimonials {
            brand_key: resolved.brand_key.as_str().to_string(),
        }
    });
    routers.push(with_guieb_shook(with_branded(
        dioxus_app::testimonials_router(
            dioxus_app::TESTIMONIALS_PATH,
            state.application_store.clone(),
        ),
        testimonials_copy,
    )));
    // The practice pages the home page's cards lead into. Static copy like the
    // home page's, resolved here so the `<title>` names the mounted brand.
    routers.push(dioxus_app::litigation_router(
        "/disputes",
        resolve_litigation_content(branding),
    ));
    // The free court-form catalog: the registry's public surface. One
    // branded index, one branded page per jurisdiction the registry
    // covers, and the unbranded JSON twin of the same rows. Brands with
    // no `free-resources` catalog mount neither branded page.
    let free_courts = dioxus_app::embedded()
        .expect("invariant: the shipped court registry parses; the store's tests are the gate");
    if let Some(free_copy) = locales::free_resources(branding) {
        routers.push(with_branded(
            dioxus_app::free_resources_index_router(dioxus_app::free_resources_index_content(
                &free_copy,
                &free_courts,
            )),
            branded_optional_map(branding, |resolved| {
                locales::free_resources(resolved).map(|copy| {
                    webapp::free_resources::InjectedFreeResourcesIndex(
                        dioxus_app::free_resources_index_content(&copy, &free_courts),
                    )
                })
            }),
        ));
        for group in dioxus_app::jurisdiction_groups(&free_courts) {
            let path = dioxus_app::free_resources_jurisdiction_path(
                &dioxus_app::jurisdiction_slug(&group.name),
            );
            routers.push(with_branded(
                dioxus_app::free_resources_jurisdiction_router(
                    &path,
                    dioxus_app::free_resources_jurisdiction_content(&free_copy, &group),
                ),
                branded_optional_map(branding, |resolved| {
                    locales::free_resources(resolved).map(|copy| {
                        webapp::free_resources::InjectedFreeResourcesJurisdiction(
                            dioxus_app::free_resources_jurisdiction_content(&copy, &group),
                        )
                    })
                }),
            ));
        }
    }
    routers.push(dioxus_app::free_resources_json_router());
    // The platform page. It carries a commercial offer, so it sits with the
    // firm's own pages.
    // The retired consumer plan. The firm speaks to emerging technology
    // companies now, so the page is gone — but its URL was published, and a
    // published URL outlives the page behind it. A permanent redirect keeps
    // every inbound link and search result resolving instead of stranding it
    // on a 404.
    //
    // 301 rather than axum's `Redirect::permanent`, which is a 308. Both are
    // permanent, but 308 additionally promises the method is preserved —
    // a guarantee about request semantics that a retired marketing page has
    // no need to make, and that the older crawlers and link checkers reading
    // this URL understand least well. 301 is what a moved marketing page has
    // always answered.
    routers.push(moved_permanently(
        dioxus_app::FIRM_RETIRED_PERSONAL_PATH,
        dioxus_app::FIRM_RETIRED_PERSONAL_TARGET,
    ));
    // The retired business-counsel page answers a 301 to the home.
    routers.push(moved_permanently(FIRM_RETIRED_BUSINESS_PATH, "/"));
    // Published product URL: the consumer homepage is canonical.
    routers.push(moved_permanently(dioxus_app::FIRM_NAVIGATOR_PATH, "/"));
    routers.push(dioxus_app::marketing_page_router(
        "/legal-aid",
        firm_copy::legal_aid(branding),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    routers.push(dioxus_app::marketing_page_router(
        "/lawyers",
        firm_copy::lawyers(branding),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    let services_copy = branded_map(branding, dioxus_app::FIRM_SERVICES_PATH, |resolved| {
        webapp::marketing_page::InjectedMarketingPage {
            path: dioxus_app::FIRM_SERVICES_PATH.to_string(),
            content: firm_copy::legal_services(resolved),
        }
    });
    // Vesta's retired probate explainer: probate is Guieb & Shook P.C.'s own
    // work, so its published `/probate` link lands on that page. Only Vesta
    // admits the path; `reject_unpublished_firm_path` 404s it elsewhere.
    routers.push(moved_permanently(
        VESTA_RETIRED_PROBATE_PATH,
        views::brand::GUIEB_SHOOK_PROBATE_URL,
    ));
    let mut explainer_paths = std::collections::HashSet::new();
    for &source_key in BrandKey::ALL {
        for (path, stem) in source_key.explainer_pages() {
            if !explainer_paths.insert(*path) {
                continue;
            }
            let copies = BrandKey::ALL
                .iter()
                .copied()
                .filter(|key| key.explainer_pages().contains(&(*path, *stem)))
                .map(|key| {
                    (
                        key,
                        webapp::marketing_page::InjectedMarketingPage {
                            path: path.to_string(),
                            content: firm_copy::explainer(key.resolve_branding(branding), stem),
                        },
                    )
                })
                .collect();
            routers.push(with_branded(
                dioxus_app::marketing_page_router(
                    path,
                    firm_copy::explainer(source_key.resolve_branding(branding), stem),
                    state.sessions.clone(),
                    portal::secure_cookies(state),
                ),
                copies,
            ));
        }
    }
    routers.push(with_branded(
        dioxus_app::marketing_page_router(
            dioxus_app::FIRM_SERVICES_PATH,
            // Neon publishes no `/services`, so the fallback copy is a
            // publishing brand's; `services_copy` injects each host's own.
            firm_copy::legal_services(BrandKey::GuiebShook.resolve_branding(branding)),
            state.sessions.clone(),
            portal::secure_cookies(state),
        ),
        services_copy,
    ));
    // `/delete-your-debt` — Neon's own gateway to the DeleteYourDebt.com
    // practice. Neon-only, like `/legal-aid`: no `with_branded` injection,
    // because `views::brand::BrandKey::publishes_firm_path`'s Neon arm
    // already admits this path (it is not one of the three retired-page
    // exclusions) while every other brand's arm is its own finite allow-list
    // that does not name it, so `reject_unpublished_firm_path` 404s it on
    // every other host without any further gating here.
    routers.push(dioxus_app::marketing_page_router(
        "/delete-your-debt",
        firm_copy::delete_your_debt_gateway(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    // `/delete-your-data` — Neon's own gateway to the DeleteYourData.com
    // practice. Same admission shape as `/delete-your-debt` immediately
    // above: Neon's `publishes_firm_path` arm admits it by not excluding it,
    // and every other brand's own finite allow-list does not name it, so
    // `reject_unpublished_firm_path` 404s it everywhere else with no further
    // gating here.
    routers.push(dioxus_app::marketing_page_router(
        "/delete-your-data",
        firm_copy::delete_your_data_gateway(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    // Same Day Legal lives on its own host. Neon's `/same-day-legal` link and
    // the retired `/nautilus` page answer a 301 to it in this deployment.
    let same_day_legal = locales::same_day_legal_href(deployment_host);
    routers.push(moved_permanently_to(
        FIRM_SAME_DAY_LEGAL_PATH,
        same_day_legal.clone(),
    ));
    routers.push(moved_permanently_to(
        FIRM_RETIRED_NAUTILUS_PATH,
        same_day_legal,
    ));
    // `/immigration` — Neon's own gateway to the Abhaya Immigration
    // practice. Same admission shape as `/delete-your-debt` above.
    routers.push(dioxus_app::marketing_page_router(
        "/immigration",
        firm_copy::immigration_gateway(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    // The seven `/immigration/<page>` practice pages and the free-support
    // hub — every one a marketing catalog under the same Neon-host
    // admission shape as `/immigration` above.
    routers.push(dioxus_app::marketing_page_router(
        "/immigration/family-green-cards",
        firm_copy::immigration_family_green_cards(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    routers.push(dioxus_app::marketing_page_router(
        "/immigration/citizenship",
        firm_copy::immigration_citizenship(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    routers.push(dioxus_app::marketing_page_router(
        "/immigration/employment-visas",
        firm_copy::immigration_employment_visas(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    routers.push(dioxus_app::marketing_page_router(
        "/immigration/consular-processing",
        firm_copy::immigration_consular_processing(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    routers.push(dioxus_app::marketing_page_router(
        "/immigration/uscis-notices",
        firm_copy::immigration_uscis_notices(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    routers.push(dioxus_app::marketing_page_router(
        "/immigration/humanitarian-relief",
        firm_copy::immigration_humanitarian_relief(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    routers.push(dioxus_app::marketing_page_router(
        "/immigration/removal-defense",
        firm_copy::immigration_removal_defense(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    routers.push(dioxus_app::marketing_page_router(
        "/immigration/free-support",
        firm_copy::immigration_free_support(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    // `/estate-planning` — Neon's own gateway to the Vesta Estate Planning
    // practice. Same admission shape as `/delete-your-debt` above.
    routers.push(dioxus_app::marketing_page_router(
        "/estate-planning",
        firm_copy::estate_planning_gateway(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    // `/divorce` — Neon's own gateway to the Daybridge Divorce practice.
    // Same admission shape as `/delete-your-debt` above.
    routers.push(dioxus_app::marketing_page_router(
        "/divorce",
        firm_copy::divorce_gateway(branding, deployment_host),
        state.sessions.clone(),
        portal::secure_cookies(state),
    ));
    // The talks catalog, and the five read routes each talk publishes: the
    // hub, its light table, the classroom step face, the projector face a
    // presenter opens on a second screen, and the certificate confirmation.
    // The hub's pre-layer also owns the `…/{slug}.md` raw-Markdown twin, which
    // matchit routes there rather than to a second path.
    //
    routers.push(dioxus_app::catalog_index_router(
        dioxus_app::PRESENTATION_INDEX_PATH,
        presentation_index_content(&state.workshops),
        state.application_store.clone(),
    ));
    routers.extend(dioxus_app::catalog_material_routers(
        &dioxus_app::PRESENTATION_PATHS,
        state.workshops.clone(),
        &state.sessions,
        secure_cookies(state),
        practice_catalog.clone(),
    ));
    routers.push(Router::new().route(
        crate::PRESENTATION_STARS_PATH,
        axum::routing::get(|| async {
            (
                [(axum::http::header::CACHE_CONTROL, "no-store")],
                axum::Json(webapp::source_repository::presentation_stars().await),
            )
        }),
    ));
    // The Navigator classes, anonymous like the talks.
    // The certificate `POST` keeps its own gate: who may claim a completion
    // certificate is an authorization question, and it stays one even when the
    // material is free to read.
    routers.push(dioxus_app::retired_workshops_router());
    routers.extend(dioxus_app::catalog_material_routers(
        &dioxus_app::WORKSHOP_PATHS,
        state.workshops.clone(),
        &state.sessions,
        secure_cookies(state),
        practice_catalog,
    ));
    routers.push(portal::catalog_workshop_command_routes(state));
    let services_catalog = locales::services_catalog(branding);
    routers.push(portal::start_door::routes(
        state,
        services_catalog,
        notation_start_offers(),
    ));
    routers.push(crate::guieb_shook::new_routes(branding, state));
    routers
        .into_iter()
        .map(|router| router.layer(from_fn(reject_unpublished_firm_path)))
        .collect()
}

/// Pre-bake one piece of content per brand, for `inject_branded` to hand the
/// SSR router at request time.
///
/// `path` is the route's own firm path: a brand that does not publish it
/// (`BrandKey::publishes_firm_path` — the same gate the request middleware
/// enforces) gets no entry, so its content is never baked. Loading a brand's
/// catalog that it does not publish would panic — and no request could ever
/// serve the entry: the same gate refuses the path first.
fn branded_map<T>(
    default: &'static views::brand::Branding,
    path: &str,
    build: impl Fn(&views::brand::Branding) -> T,
) -> HashMap<BrandKey, T> {
    BrandKey::ALL
        .iter()
        .copied()
        .filter(|key| key.publishes_firm_path(path))
        .map(|key| (key, build(key.resolve_branding(default))))
        .collect()
}

/// Like [`branded_map`], but skips brands whose `build` yields `None` —
/// a brand without, say, the free-resources catalog carries no entry, and
/// [`inject_branded`] passes such requests through uninjected.
fn branded_optional_map<T>(
    default: &'static views::brand::Branding,
    build: impl Fn(&views::brand::Branding) -> Option<T>,
) -> HashMap<BrandKey, T> {
    BrandKey::ALL
        .iter()
        .copied()
        .filter_map(|key| {
            let value = build(key.resolve_branding(default))?;
            Some((key, value))
        })
        .collect()
}

fn with_branded<T: Clone + Send + Sync + 'static>(
    router: Router,
    copies: HashMap<BrandKey, T>,
) -> Router {
    router.layer(from_fn_with_state(Arc::new(copies), inject_branded::<T>))
}

async fn inject_branded<T: Clone + Send + Sync + 'static>(
    State(copies): State<Arc<HashMap<BrandKey, T>>>,
    mut req: Request,
    next: Next,
) -> Response {
    let key = req
        .extensions()
        .get::<BrandKey>()
        .copied()
        .unwrap_or_default();
    if let Some(value) = copies.get(&key).cloned() {
        req.extensions_mut().insert(value);
    }
    next.run(req).await
}

async fn redirect_neon_contact(req: Request, next: Next) -> Response {
    use axum::http::{header::LOCATION, Method};

    if req
        .extensions()
        .get::<BrandKey>()
        .copied()
        .unwrap_or_default()
        != BrandKey::Neon
    {
        return next.run(req).await;
    }
    match *req.method() {
        Method::GET | Method::HEAD => (
            StatusCode::MOVED_PERMANENTLY,
            [(LOCATION, views::brand::GUIEB_SHOOK_CONTACT_URL)],
        )
            .into_response(),
        _ => next.run(req).await,
    }
}

async fn reject_unpublished_firm_path(req: Request, next: Next) -> Response {
    let key = req
        .extensions()
        .get::<BrandKey>()
        .copied()
        .unwrap_or_default();
    if key.publishes_firm_path(req.uri().path()) {
        next.run(req).await
    } else if key == BrandKey::Neon && req.uri().path().trim_end_matches('/') == "/services" {
        // Neon's fee schedule is retired; its published links land on the
        // home page with a 301, the status the retired `/personal` answers.
        (
            StatusCode::MOVED_PERMANENTLY,
            [(axum::http::header::LOCATION, "/")],
        )
            .into_response()
    } else {
        (StatusCode::NOT_FOUND, webapp::error_pages::not_found()).into_response()
    }
}

/// Resolve the firm `/contact` content from the mounted `branding`'s addresses
/// — the wasm-safe [`webapp::contact_page::ContactContent`] the Dioxus contact
/// router injects. Takes the resolved `branding` explicitly because the content
/// is baked at router-build time, before per-request branding scope.
fn resolve_firm_contact_content(
    branding: &views::brand::Branding,
) -> webapp::contact_page::ContactContent {
    let firm_name = branding.firm.site_name;

    let legal_entity = branding.firm.legal_entity;
    let page_title = if branding.brand_key == BrandKey::IepDefenders {
        "IEP intake"
    } else {
        "Contact"
    };
    let meta_description = match branding.brand_key {
        BrandKey::DeleteYourData => format!(
            "Reach {firm_name}, a practice of {legal_entity}, about a data-deletion request. \
             Attorney advertisement. Nothing here is legal advice without a signed retainer for \
             an active project."
        ),
        BrandKey::DeleteYourDebt
        | BrandKey::Vesta
        | BrandKey::Abhaya
        | BrandKey::Summons
        | BrandKey::Daybridge
        | BrandKey::Aegis
        | BrandKey::IepDefenders => format!(
            "Reach {firm_name}, a practice of {legal_entity}, about legal services. \
             Attorney advertisement. Nothing here is legal advice without a signed retainer for \
             an active project."
        ),
        BrandKey::GuiebShook => format!(
            "Reach {firm_name}, attorneys at law. Attorney advertisement. Nothing here is legal \
             advice without a signed retainer for an active project."
        ),
        BrandKey::LexTecnica | BrandKey::SameDayLegal => format!(
            "Reach {firm_name}, a brand of Lex Tecnica, Ltd., about legal services. Attorney \
             advertisement. Contacting the firm does not create an attorney-client relationship."
        ),
        BrandKey::Neon => format!(
            "Reach {firm_name} for estate planning, corporate formation, litigation, and ongoing \
             legal services."
        ),
    };
    webapp::contact_page::ContactContent {
        head_title: format!("{firm_name} | {page_title}"),
        meta_description,
        og_description: None,
        page_title: page_title.to_string(),
        email_label: "Email".to_string(),
        phone_label: "Phone".to_string(),
        firm_email: branding.firm_email.to_string(),
        iep_intake: branding.brand_key == BrandKey::IepDefenders,
        booking_href: if branding.brand_key == BrandKey::IepDefenders {
            "https://calendar.notion.com/meet/nick-shook/or15n4yy7"
        } else {
            branding.consultation_url
        }
        .to_string(),
        booking_label: if branding.brand_key == BrandKey::DeleteYourDebt {
            "Contact PandA Law"
        } else {
            "Book Consultation"
        }
        .to_string(),
        firm_phone: branding.published_phone().to_string(),
        lead_capture: locales::lead_capture(branding),
    }
}

/// Resolve the `/world` page's content from the mounted `branding` — the
/// wasm-safe [`webapp::world_page::WorldContent`] the Dioxus world router
/// injects. The country options resolve from the bundled `GeoNames` index at
/// router-build time and carry no visitor data; the Aster board resolves
/// through the `asset_url` seam, which the wasm client does not link.
fn resolve_world_content(branding: &views::brand::Branding) -> webapp::world_page::WorldContent {
    locales::world(branding)
}

/// Resolve the firm home page's static copy from the mounted `branding` — the
/// wasm-safe [`webapp::home::HomeContent`] the Dioxus home router injects.
/// Brand-safe like [`resolve_firm_contact_content`]: the `<title>` names the
/// mounted brand, resolved at router-build time.
///
/// Neon’s home offers agentic lawyering to anyone. The connected Project
/// lives on `/lawyers`.
/// Other house brands resolve their own home catalogs.
pub(crate) fn resolve_firm_home_content(
    branding: &views::brand::Branding,
    deployment_host: Option<&str>,
) -> webapp::home::HomeContent {
    match branding.brand_key {
        BrandKey::Neon => {
            let page = locales::neon_home(branding, deployment_host);
            webapp::home::HomeContent {
                head_title: page.head_title.clone(),
                meta_description: page.meta_description.clone(),
                heading: page.tagline.clone(),
                marketing_page: Some(page),
                ..Default::default()
            }
        }
        // Guieb & Shook reads its own `home.yaml` like every other practice
        // brand; only the account invitation stays closed on the firm's own
        // site — an existing test pins that.
        BrandKey::GuiebShook => {
            let mut content = locales::home_for_host(branding, deployment_host);
            content.signup = None;
            content
        }
        // Lex Tecnica's home is a marketing-page band sequence (the
        // `home-marketing` catalog), not the legacy home schema.
        BrandKey::LexTecnica => {
            let page = locales::lex_tecnica_home(branding, deployment_host);
            webapp::home::HomeContent {
                head_title: page.head_title.clone(),
                meta_description: page.meta_description.clone(),
                heading: page.tagline.clone(),
                marketing_page: Some(page),
                ..Default::default()
            }
        }
        BrandKey::SameDayLegal => {
            let page = locales::same_day_legal_home(branding, deployment_host);
            webapp::home::HomeContent {
                head_title: page.head_title.clone(),
                meta_description: page.meta_description.clone(),
                heading: page.tagline.clone(),
                marketing_page: Some(page),
                ..Default::default()
            }
        }
        // IEP Defenders' home is a marketing-page band sequence (the
        // `home-marketing` catalog), not the legacy home schema.
        BrandKey::IepDefenders => {
            let page = locales::iep_home(branding, deployment_host);
            webapp::home::HomeContent {
                head_title: page.head_title.clone(),
                meta_description: page.meta_description.clone(),
                heading: page.tagline.clone(),
                marketing_page: Some(page),
                ..Default::default()
            }
        }
        BrandKey::DeleteYourData
        | BrandKey::Vesta
        | BrandKey::Abhaya
        | BrandKey::DeleteYourDebt
        | BrandKey::Daybridge
        | BrandKey::Summons
        | BrandKey::Aegis => locales::home_for_host(branding, deployment_host),
    }
}

/// Brands that collect a contact request directly on their home page.
fn home_lead_capture(branding: &views::brand::Branding) -> webapp::lead_capture::LeadCaptureCopy {
    locales::lead_capture(branding)
}

#[cfg(test)]
mod home_page_tests {
    use super::resolve_firm_home_content;
    use views::brand::BrandKey;

    /// Every registered brand has a deliberate home surface: authored design
    /// copy, a holding statement, or an explicit Coming Soon notice.
    #[test]
    fn every_brand_home_has_design_or_a_coming_soon_notice() {
        for key in BrandKey::ALL {
            let branding = key.resolve_branding(&views::brand::DEFAULT_BRANDING);
            let content = resolve_firm_home_content(branding, None);
            let authored_design = content.marketing_page.is_some()
                || !content.heading.is_empty()
                    && (content.service.is_some()
                        || content.estate.is_some()
                        || content.privacy.is_some()
                        || content.company.is_some()
                        || content.daybridge.is_some()
                        || content.summons.is_some()
                        || !content.practices.is_empty());
            let holding_design = content
                .bare
                .as_ref()
                .is_some_and(|bare| bare.heading != "Coming Soon" && !bare.paragraph.is_empty());
            let coming_soon = content
                .bare
                .as_ref()
                .is_some_and(|bare| bare.heading == "Coming Soon");

            assert!(
                authored_design || holding_design || coming_soon,
                "{} has no designed or Coming Soon home surface",
                key.as_str()
            );
        }
    }

    #[test]
    fn summons_publishes_the_catalog_and_intake() {
        let content = resolve_firm_home_content(&views::brand::SUMMONS_BRANDING, None);
        let copy = content.summons.expect("Summons has a designed home");
        assert!(content.bare.is_none());
        assert_eq!(copy.fees[0][1], "$100");
        assert_eq!(copy.fees[1][1], "$500");
        assert!(!super::home_lead_capture(&views::brand::SUMMONS_BRANDING)
            .consent_sentence
            .is_empty());
        for href in copy
            .resources
            .iter()
            .map(|link| &link[1])
            .chain(copy.guides.iter().map(|guide| &guide[4]))
            .chain(copy.cases.iter().map(|case| &case[3]))
        {
            assert!(href.starts_with("https://www.nyc.gov/"), "{href}");
        }
    }
}

#[cfg(test)]
mod guieb_shook_home_tests {
    #[test]
    fn guieb_shook_home_does_not_open_the_account_invitation() {
        let content = super::resolve_firm_home_content(&views::brand::GUIEB_SHOOK_BRANDING, None);
        // The homepage reads the brand's own catalog — the authored classic-NY
        // page, not the holding notice — and the account invitation stays
        // closed on the firm's own site.
        assert!(content.signup.is_none());
        assert_eq!(content.heading, "Guieb & Shook P.C.");
        assert_eq!(content.tagline, "East Coast rigor, West Coast Vibes.");
        assert!(!content.practices.is_empty());
    }
}

/// Resolve the firm `/disputes` page — the statement, the practice, and how
/// the firm runs a matter.
///
/// **The page's claim is speed, and speed is stated as method rather than as
/// outcome.** "Litigation built for speed" is a differentiator a bar
/// examiner reads as an implied result unless the body binds it to *how the
/// firm works*, so the closing paragraph says so outright. The same line is why
/// `publishes_no_quantified_efficiency_claim` matters more here than it did
/// under the previous framing: a page that leads with speed is one number away
/// from advertising a result.
///
/// The copy carries no em dash. That is the firm's own style call for this
/// page, and `publishes_no_em_dash` holds it.
///
/// Brand-safe like [`resolve_firm_home_content`]: the `<title>` names the
/// mounted brand, resolved at router-build time.
///
/// **The page names matter *types* the firm has litigated and never a matter.**
/// Trademark and copyright, prison rights, divorce, restraining orders, and
/// domestic violence are categories, so none of them identifies a client, a
/// Project code, or an outcome. That distinction is what keeps the copy inside
/// the no-client-data rule while still telling a reader whether this is their
/// practice. The docket is open: the page says the firm takes cases of every
/// kind, then names types it has litigated so a reader can still recognise
/// their matter. The focus is impact litigation, stated as aim rather than as
/// a promised result. Naming experience is also precisely the situation the
/// footer's "Past results do not guarantee future outcomes." exists to cover,
/// and `carries_the_regulated_copy_and_no_results_promise` asserts it reaches
/// the reader.
///
/// **The body is the firm's own filed copy and `locales/en/litigation.yaml` holds it verbatim.**
/// The page arrived at these paragraphs by subtraction: it was a Rule 23
/// explainer with six certification-element cards, an authority strip, a phase
/// rail, a chip list, and a fee section. Each was a reasonable answer to a
/// question a prospective client does not walk in with.
///
/// The last four paragraphs — how a matter actually runs here — are additions
/// since, and they are deliberately *prose in the same card* rather than feature
/// sections, because a heading and a grid is the shape of everything this page
/// shed. `renders_two_sections_and_no_more` is what keeps that distinction, so a
/// paragraph may be added here and a section may not.
///
/// The first of them is the only paragraph on the page that links, which is why
/// the body is runs rather than plain strings: it names Navigator and points at
/// `/` instead of restating that page here, the same way the home
/// page's prose does.
///
/// **Every mechanism named is one the workspace can be opened to prove.** The
/// durable event-driven engine lives in `workflows-service`; the graph is the
/// `relationship` relation plus the append-only `relationship_log`; and the
/// filing kinds are `store::cases::EntryKind`.
///
/// **Four claims were drafted for this page and cut for want of an
/// implementation**: semantic case-law search and the vendors behind it, regex
/// over the record, fact extraction, and a per-pleading template library (the
/// tree carries one litigation template, a TRO). A vendor name or a capability
/// on this page is a claim that the workspace carries it, and
/// `litigation_claims_only_capabilities_the_workspace_carries` is the guard
/// that keeps the claim checkable. Describe the step; name the tool only once a
/// module in this tree calls it.
///
/// **This page states no disclaimer of its own.** The notice lives once, in
/// `views::brand::DEFAULT_BRANDING`'s `firm_disclaimer`, which opens with
/// "Attorney advertisement." and reaches this page through `PublicFooter`.
///
/// **The page states no fee arrangement, deliberately.** Whether to state that a
/// contingency case costs the reader nothing to bring is an open question: the
/// copy addresses people whose first question is whether they can afford to
/// walk in at all. Fee *amounts* stay off the page either way, and the currency
/// guard holds that.
pub(crate) fn resolve_litigation_content(
    branding: &views::brand::Branding,
) -> webapp::litigation_page::LitigationContent {
    locales::litigation(branding)
}

/// The retired business-counsel path; it answers a 301 to `/`.
const FIRM_RETIRED_BUSINESS_PATH: &str = "/business";

/// Vesta's retired probate explainer; it answers a 301 to Guieb & Shook's.
const VESTA_RETIRED_PROBATE_PATH: &str = "/probate";

/// Neon's link to Same Day Legal, which lives on its own host.
const FIRM_SAME_DAY_LEGAL_PATH: &str = "/same-day-legal";

/// The retired subscription page, now Same Day Legal on its own host.
const FIRM_RETIRED_NAUTILUS_PATH: &str = "/nautilus";

/// A permanent `301` to a target resolved per deployment.
fn moved_permanently_to(path: &'static str, target: String) -> Router {
    Router::new().route(
        path,
        axum::routing::get(move || {
            let target = target.clone();
            async move {
                (
                    StatusCode::MOVED_PERMANENTLY,
                    [(axum::http::header::LOCATION, target)],
                )
            }
        }),
    )
}

/// A permanent `301` from a retired marketing path to where its readers go now.
fn moved_permanently(path: &'static str, target: &'static str) -> Router {
    Router::new().route(
        path,
        axum::routing::get(move || async move {
            (
                StatusCode::MOVED_PERMANENTLY,
                [(axum::http::header::LOCATION, target)],
            )
        }),
    )
}

#[cfg(test)]
mod formation_engagement_copy_tests {
    /// The three Nevada formation bodies, read as the bytes
    /// `notation_preview_docs` publishes at `/notations/{slug}`. The constants
    /// there are function-local, so this reads the same files rather than
    /// reaching into that scope.
    const BODIES: [(&str, &str); 3] = [
        (
            "nv__business_trust_formation",
            include_str!(
                "../../templates/notations/forms/united_states/nevada/state/nv__business_trust_formation.md"
            ),
        ),
        (
            "nv__llc_formation",
            include_str!("../../templates/notations/forms/united_states/nevada/state/nv__llc_formation.md"),
        ),
        (
            "nv__profit_corp_formation",
            include_str!(
                "../../templates/notations/forms/united_states/nevada/state/nv__profit_corp_formation.md"
            ),
        ),
    ];

    /// Each body defines `the "Engagement"` and must then use that defined term
    /// to carry its scope. A bare `It covers the` leaves the pronoun to resolve
    /// across two intervening nouns — the entity type and the client's name —
    /// so a reader can attach the scope list to the entity rather than to the
    /// Engagement. The defined term is already in the sentence; using it costs
    /// nothing and removes the ambiguity.
    #[test]
    fn scope_sentence_uses_the_defined_term() {
        for (code, body) in BODIES {
            let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                body.contains("(the \"Engagement\")"),
                "{code}: body no longer defines the \"Engagement\" term"
            );
            assert!(
                body.contains("The Engagement covers the"),
                "{code}: scope sentence does not carry the defined term"
            );
            assert!(
                !body.contains("It covers the"),
                "{code}: scope sentence still leads with the ambiguous pronoun"
            );
        }
    }

    /// Each body opens an engagement, states a scope, and carries both
    /// signature blocks, so it is a paper the client signs. NV RPC 1.5(b)
    /// requires the basis or rate of the fee to be communicated in writing.
    /// These bodies are published templates rather than the fee agreement, so
    /// they satisfy that by naming where the fee is set — not by quoting one.
    #[test]
    fn each_body_says_where_the_fee_is_set() {
        for (code, body) in BODIES {
            assert!(
                body.contains("{{client.signature}}") && body.contains("{{firm.signature}}"),
                "{code}: expected a body both parties sign"
            );
            assert!(
                body.contains("set in the separate signed fee agreement"),
                "{code}: body states a scope but never says where the fee is set"
            );
            assert!(
                body.contains("passed through at cost"),
                "{code}: body does not name filing fees as pass-through"
            );
        }
    }

    /// A published template is a fixed artifact, so any amount baked into one
    /// goes stale the moment the firm re-prices — which is what a former
    /// catalog list price did here. The bodies name where the fee lives and
    /// publish no amount, matching the firm pages' convention of publishing
    /// fees in their locale copy.
    #[test]
    fn no_body_publishes_an_amount() {
        for (code, body) in BODIES {
            assert!(
                !body
                    .as_bytes()
                    .windows(2)
                    .any(|w| w[0] == b'$' && w[1].is_ascii_digit()),
                "{code}: body publishes a currency amount"
            );
            assert!(
                !body.contains("per year"),
                "{code}: body publishes a recurring price cadence"
            );
        }
    }
}

#[cfg(test)]
mod notation_catalog_tests {
    use std::{collections::BTreeSet, fs, path::Path};

    use super::{
        notation_preview_docs, notations_about_content, notations_index_content,
        NOTATIONS_BLOB_BASE,
    };

    fn collect_markdown_paths(root: &Path, base: &Path, paths: &mut BTreeSet<String>) {
        for entry in fs::read_dir(root).expect("read legal template shelf") {
            let path = entry.expect("read legal template directory entry").path();
            if rules::template_catalog::is_firm_template_path(&path) {
                continue;
            }
            if path.is_dir() {
                collect_markdown_paths(&path, base, paths);
            } else if path.extension().is_some_and(|extension| extension == "md") {
                let source = fs::read_to_string(&path).expect("read notation visibility");
                if !views::notations::allows_public_preview(&source) {
                    continue;
                }
                paths.insert(
                    path.strip_prefix(base)
                        .expect("legal template is beneath templates/")
                        .to_string_lossy()
                        .replace(std::path::MAIN_SEPARATOR, "/"),
                );
            }
        }
    }

    #[test]
    fn public_template_intake_links_reach_the_matching_notation() {
        let offers = super::notation_start_offers();
        let catalog = store::seed::public_seeded_templates().expect("public template catalog");
        let formation = catalog
            .iter()
            .find(|row| row.code == "nv__llc_formation")
            .expect("formation is discoverable");
        assert_eq!(
            formation.start_path.as_deref(),
            Some("/notations/nevada-llc-formation/start")
        );
        for row in catalog {
            if let Some(path) = row.start_path {
                assert!(
                    offers.iter().any(|offer| offer.template_code == row.code
                        && path == format!("/notations/{}/start", offer.slug)),
                    "{}",
                    row.code
                );
            }
        }
    }

    #[test]
    fn every_published_notation_downloads_as_a_pdf() {
        let letterhead =
            views::brand::letterhead(views::brand::BrandKey::Neon).expect("letterhead");
        let docs = super::notation_preview_docs();
        let threads = std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
        std::thread::scope(|scope| {
            for chunk in docs.chunks(docs.len().div_ceil(threads)) {
                let letterhead = &letterhead;
                scope.spawn(move || {
                    for doc in chunk {
                        let pdf = portal::notation_pdf::render(
                            &doc.source,
                            &std::collections::BTreeMap::new(),
                            letterhead,
                            None,
                        )
                        .unwrap_or_else(|error| panic!("{}: {error}", doc.slug));
                        assert!(pdf.starts_with(b"%PDF"), "{}", doc.slug);
                    }
                });
            }
        });
    }

    #[test]
    fn business_notations_have_fillable_previews_and_review_workflows() {
        let seeded = store::seed::seeded_template_codes().expect("seed catalog");
        for (slug, _, path, _, source) in super::BUSINESS_NOTATIONS {
            let code = slug.replace('-', "_");
            assert!(
                seeded.contains(&code),
                "{code} must be available on a matter"
            );
            let doc = super::preview_doc(slug, path, source);
            assert!(
                !doc.demo_questions.is_empty(),
                "{slug} has no questionnaire"
            );
            assert!(
                doc.demo_questions.iter().any(|q| q.interactive),
                "{slug} has no fillable entries"
            );
            let metadata: serde_yaml::Value =
                serde_yaml::from_str(&doc.frontmatter).expect("frontmatter");
            assert_eq!(
                metadata["workflow"]["BEGIN"]["_"].as_str(),
                Some("lawyer_review")
            );
            let approved = metadata["workflow"]["lawyer_review"]["approved"]
                .as_str()
                .expect("every business notation reviews with a lawyer");
            assert!(
                approved == "END" || !metadata["workflow"][approved].is_null(),
                "{slug}: approval must end the workflow or hand off to a declared next state"
            );
            let composed = rules::clauses::compile(source).expect("catalog template composes");
            let (_, body) = composed
                .strip_prefix("---\n")
                .expect("frontmatter")
                .split_once("\n---\n")
                .expect("body");
            let mut answers = std::collections::BTreeMap::new();
            for question in &doc.demo_questions {
                let value = match question.answer_type.as_str() {
                    "entity" | "person" => {
                        r#"{"name":"Sample party","title":"Contact","email":"sample@example.com","street":"1 Example Street","city":"Example","state":"CA","zip":"00000","country":"US"}"#
                    }
                    "people" => {
                        r#"[{"name":"Sample party","title":"Contact","email":"sample@example.com","street":"1 Example Street","city":"Example","state":"CA","zip":"00000","country":"US"}]"#
                    }
                    "custom_datetime" => "2026-09-24",
                    _ => "Sample answer",
                };
                answers.insert(question.code.clone(), value.to_string());
                answers.insert(
                    format!("{}.name", question.code),
                    "Sample party".to_string(),
                );
            }
            let filled = views::notation::fill(body, &answers);
            // Signature anchors (`{{client.signature}}`) survive the fill by
            // design: the signing provider owns them, exactly as
            // `rules::final_document` exempts signing fields from a final
            // document. Anything else left unfilled is a questionnaire gap.
            let unbound: Vec<&str> = filled
                .split("{{")
                .skip(1)
                .filter_map(|rest| rest.split_once("}}").map(|(token, _)| token))
                .filter(|token| {
                    let (_, field) = token.split_once('.').unwrap_or((token, ""));
                    !matches!(field, "signature" | "initials" | "date")
                })
                .collect();
            assert!(
                unbound.is_empty(),
                "{slug} leaves an unbound entry {unbound:?}: {filled}"
            );
        }
    }

    #[test]
    fn public_notations_catalog_matches_legal_templates() {
        let repository_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let templates_root = repository_root.join("templates");
        let notations_root = templates_root.join("notations");
        let mut intended_paths = BTreeSet::new();
        // These shelves supply previews unless a template opts out. The Firm shelf stays private.
        for shelf in ["forms", "neon_law"] {
            collect_markdown_paths(
                &notations_root.join(shelf),
                &templates_root,
                &mut intended_paths,
            );
        }

        let catalog = notations_index_content();
        let cards: Vec<String> = catalog
            .materials
            .iter()
            .map(|material| {
                material
                    .href
                    .strip_prefix("/notations/")
                    .expect("catalog card links to a notation preview")
                    .to_string()
            })
            .collect();
        let card_slugs: BTreeSet<&str> = cards.iter().map(String::as_str).collect();
        assert_eq!(
            card_slugs.len(),
            cards.len(),
            "catalog contains a duplicate card"
        );

        let previews = notation_preview_docs();
        let preview_slugs: Vec<&str> = previews
            .iter()
            .map(|preview| preview.slug.as_str())
            .collect();
        let unique_preview_slugs: BTreeSet<&str> = preview_slugs.iter().copied().collect();
        assert_eq!(
            unique_preview_slugs.len(),
            preview_slugs.len(),
            "preview catalog contains a duplicate slug"
        );
        assert_eq!(
            card_slugs, unique_preview_slugs,
            "every catalog card must have exactly one matching preview"
        );

        let preview_paths: Vec<String> = previews
            .iter()
            .map(|preview| {
                preview
                    .source_href
                    .strip_prefix(NOTATIONS_BLOB_BASE)
                    .expect("preview source points at the Navigator template repository")
                    .to_string()
            })
            .collect();
        let unique_preview_paths: BTreeSet<&str> =
            preview_paths.iter().map(String::as_str).collect();
        assert_eq!(
            unique_preview_paths.len(),
            preview_paths.len(),
            "preview catalog contains a duplicate source path"
        );
        assert_eq!(
            intended_paths,
            preview_paths.iter().cloned().collect(),
            "the public catalog must contain every public preview template exactly once"
        );

        for preview in previews {
            let source_path = preview
                .source_href
                .strip_prefix(NOTATIONS_BLOB_BASE)
                .expect("preview source points at the Navigator template repository");
            let source = fs::read_to_string(templates_root.join(source_path))
                .expect("preview source path exists");
            let composed = rules::clauses::compile(&source).expect("catalog template composes");
            let document = views::harvard_outline::parse(&composed);
            assert_eq!(
                preview.title, document.title,
                "preview title must come from {source_path}"
            );
            assert_eq!(
                preview.frontmatter,
                document.frontmatter.clone().unwrap_or_default(),
                "preview frontmatter must come from {source_path}"
            );
            assert_eq!(
                preview.stage_html,
                views::harvard_outline::stage_html(&document),
                "preview body must come from {source_path}"
            );
            assert!(
                preview.questionnaire_error.is_none(),
                "{source_path} previews behind a failure panel: {:?}",
                preview.questionnaire_error
            );
        }
    }

    /// Every public preview template yields a compilable body and an interactive questionnaire.
    #[test]
    fn every_public_preview_template_yields_a_live_questionnaire_and_body() {
        let repository_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let templates_root = repository_root.join("templates");
        let notations_root = templates_root.join("notations");
        let mut paths = BTreeSet::new();
        for shelf in ["forms", "neon_law"] {
            collect_markdown_paths(&notations_root.join(shelf), &templates_root, &mut paths);
        }
        assert!(
            paths.len() >= 20,
            "the legal shelves hold {} templates — the sweep only makes sense over the real catalog",
            paths.len()
        );

        let mut degraded: Vec<String> = Vec::new();
        for path in &paths {
            let source =
                fs::read_to_string(templates_root.join(path)).expect("shelf template exists");
            let mut problems: Vec<String> = Vec::new();

            let composed = match rules::clauses::compile(&source) {
                Ok(composed) => Some(composed),
                Err(error) => {
                    problems.push(format!("clause composition failed: {error}"));
                    None
                }
            };

            let document = composed.as_deref().map(views::harvard_outline::parse);
            let frontmatter = document
                .as_ref()
                .and_then(|doc| doc.frontmatter.clone())
                .unwrap_or_default();
            match views::questionnaire_preview::parse(&frontmatter) {
                Err(failure) => problems.push(format!(
                    "questionnaire failed to parse: {}",
                    failure.message
                )),
                Ok(questions) if questions.is_empty() => {
                    problems.push("the questionnaire resolved to no demo questions".to_string());
                }
                Ok(questions) => {
                    if !questions
                        .iter()
                        .any(views::questionnaire_preview::PreviewQuestion::is_interactive)
                    {
                        problems.push(
                            "every resolved step is non-interactive — nothing to answer"
                                .to_string(),
                        );
                    }
                }
            }

            if let Some(composed) = composed {
                let document = views::harvard_outline::parse(&composed);
                if document.units.is_empty() {
                    problems.push("the compiled body is empty".to_string());
                }
            }

            for problem in problems {
                degraded.push(format!("{path}: {problem}"));
            }
        }
        assert!(
            degraded.is_empty(),
            "the sweep surfaced silently-degrading templates:\n{}",
            degraded.join("\n")
        );
    }

    /// LAW-53: every catalog card's `kind` facet must come from the
    /// template's own frontmatter, not a hand-typed eyebrow. Before this
    /// grounding, `nevada-witness-affidavit` and two other `kind: pleading`
    /// fixtures carried a `"Filing"` eyebrow that had drifted from the
    /// template's real declared kind — this pins the fix and guards the
    /// regression.
    #[test]
    fn every_catalog_card_derives_its_kind_from_the_templates_own_frontmatter() {
        let catalog = notations_index_content();
        for material in &catalog.materials {
            assert!(
                !material.kind.is_empty(),
                "{} has no derived kind",
                material.href
            );
            assert!(
                !material.category_slug.is_empty(),
                "{} has no derived category",
                material.href
            );
        }
        let by_href = |href: &str| {
            catalog
                .materials
                .iter()
                .find(|m| m.href == href)
                .unwrap_or_else(|| panic!("no card for {href}"))
        };
        assert_eq!(by_href("/notations/onboarding-letter").kind, "onboarding");
        assert_eq!(by_href("/notations/offboarding-letter").kind, "offboarding");
        assert_eq!(
            by_href("/notations/nevada-rescission-notice").kind,
            "letter"
        );
        // A witness affidavit, an answer to a counterclaim, and a summons are
        // `kind: pleading`, never `kind: filing`.
        for href in [
            "/notations/nevada-witness-affidavit",
            "/notations/nevada-answer-to-counterclaim",
            "/notations/nevada-summons",
        ] {
            assert_eq!(by_href(href).kind, "pleading", "{href}");
            assert_eq!(by_href(href).category_slug, "court-paper", "{href}");
        }
        assert_eq!(by_href("/notations/nevada-llc-formation").kind, "filing");
        assert_eq!(
            by_href("/notations/nevada-llc-formation").category_slug,
            "filing"
        );
    }

    /// The kind catalog (LAW-53) mirrors `views::kind_catalog::entries()`
    /// exactly — every kind `S103` accepts, with none dropped or invented.
    #[test]
    fn the_kind_catalog_matches_the_shared_source() {
        let about = notations_about_content();
        let expected = views::kind_catalog::entries();
        assert_eq!(about.kinds.len(), expected.len());
        let agreement = about
            .kinds
            .iter()
            .find(|entry| entry.kind == "agreement")
            .expect("agreement is in the kind catalog");
        assert_eq!(agreement.category_slug, "instrument");
        assert!(agreement.rules.iter().any(|rule| rule.code == "N123"));
    }

    /// The naturalization form declares a branching `workflow:` block
    /// (`lawyer_review` alone has `approved`/`rejected`) — grounds that
    /// `demo_workflow` actually reaches the page rather than defaulting to
    /// empty, the same way `demo_questions` already does for the
    /// questionnaire section.
    #[test]
    fn the_naturalization_form_carries_its_declared_workflow_states() {
        let previews = notation_preview_docs();
        let naturalization = previews
            .iter()
            .find(|preview| preview.slug == "application-for-naturalization")
            .expect("the naturalization form is in the public catalog");
        let names: BTreeSet<&str> = naturalization
            .demo_workflow
            .iter()
            .map(|state| state.name.as_str())
            .collect();
        assert!(names.contains("lawyer_review"), "{names:?}");
        assert!(names.contains("BEGIN"), "{names:?}");
    }
}

#[cfg(test)]
mod catalog_projection_tests {
    use super::*;

    #[test]
    fn a_notation_card_projects_its_declared_kind_and_slug() {
        let src = "---\nkind: letter\n---\n\nA letter body.\n";
        let card = notation_card(
            "Estate planning",
            "Signing preparation",
            "estate-signing-preparation",
            "What to bring to a signing.",
            src,
        );
        assert_eq!(card.href, "/notations/estate-signing-preparation");
        assert_eq!(card.eyebrow, "Estate planning");
        assert_eq!(card.title, "Signing preparation");
        assert_eq!(card.summary, "What to bring to a signing.");
        assert_eq!(card.kind, "letter");
        assert_eq!(card.kind_label, "Letter");
        assert!(!card.category.is_empty());
        assert!(!card.category_slug.is_empty());
    }

    #[test]
    fn a_card_without_a_declared_kind_is_blank_kind_and_label() {
        let card = notation_card(
            "Estate planning",
            "Signing preparation",
            "estate-signing-preparation",
            "What to bring to a signing.",
            "No frontmatter here.\n",
        );
        assert_eq!(card.kind, "");
        assert_eq!(card.kind_label, "");
        assert_eq!(card.category, "");
        assert_eq!(card.category_slug, "");
        assert_eq!(card.href, "/notations/estate-signing-preparation");
    }
}

#[cfg(test)]
mod private_plan_tests {
    use axum::{
        body::{to_bytes, Body},
        http::{header, Method, Request, StatusCode},
    };
    use tower::ServiceExt;
    use views::brand::{BrandKey, VESTA_APPLE_PLAN_PATH, VESTA_PLAN_PATH};

    fn mount_invitations(
        state: &portal::AppState,
        invitation: Option<&str>,
        apple_invitation: Option<&str>,
    ) -> axum::Router {
        let router = super::vesta_private_plan_routes(state, invitation, apple_invitation);
        portal::bootstrap(
            state.clone(),
            std::path::Path::new(portal::DEFAULT_PUBLIC_DIR),
            crate::public_routes(),
            crate::PUBLIC_PATHS,
            vec![router],
        )
        .unwrap()
        .layer(axum::Extension(portal::plausible::PlausibleSite::new(
            "pa-test-private-invitation",
        )))
    }

    fn invitation_request(
        method: Method,
        host: &'static str,
        path: &str,
        credential: Option<&str>,
    ) -> Request<Body> {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, host);
        if let Some(credential) = credential {
            req = req.header(header::AUTHORIZATION, credential);
        }
        req.body(Body::empty()).unwrap()
    }

    async fn assert_invitation_page(
        page: axum::response::Response,
        path: &str,
        audience: &str,
        price: &str,
    ) {
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(page.headers()[header::CACHE_CONTROL], "private, no-store");
        assert_eq!(page.headers()["x-robots-tag"], "noindex, nofollow");
        assert_eq!(page.headers()[header::REFERRER_POLICY], "no-referrer");
        assert!(page.headers().contains_key(header::SET_COOKIE));
        let html =
            String::from_utf8(to_bytes(page.into_body(), 300_000).await.unwrap().to_vec()).unwrap();
        assert_eq!(
            html.contains("pa-test-private-invitation"),
            path == VESTA_PLAN_PATH,
        );
        for expected in [
            audience,
            &format!("{price} plus any applicable filing fees"),
            "Start your estate plan",
            "name=\"_csrf\"",
            &format!("action=\"{path}\""),
        ] {
            assert!(html.contains(expected), "missing {expected} at {path}");
        }
    }

    #[tokio::test]
    async fn private_estate_intake_checks_each_invitation_on_both_methods() {
        let state = portal::test_support::app_state(
            store::application_store::ApplicationStore::uninitialized(),
        )
        .await;
        let offer = r#"{"audience":"Example alumni","fee_dollars":450,"password":"fixture"}"#;
        let apple =
            r#"{"audience":"Example employees","fee_dollars":500,"password":"apple-fixture"}"#;
        let app = mount_invitations(&state, Some(offer), Some(apple));
        let host = "www.vestaestateplanning.com";
        let standard_credential = Some("Basic dmVzdGE6Zml4dHVyZQ==");
        let apple_credential = Some("Basic dmVzdGE6YXBwbGUtZml4dHVyZQ==");
        let sitemap = crate::sitemap_for(&[], BrandKey::Vesta);
        for (path, valid, other, audience, price) in [
            (
                VESTA_PLAN_PATH,
                standard_credential,
                apple_credential,
                "Example alumni",
                "$450",
            ),
            (
                VESTA_APPLE_PLAN_PATH,
                apple_credential,
                standard_credential,
                "Example employees",
                "$500",
            ),
        ] {
            assert!(!sitemap.contains(path));
            for method in [Method::GET, Method::POST] {
                for auth in [None, other] {
                    let denied = app
                        .clone()
                        .oneshot(invitation_request(method.clone(), host, path, auth))
                        .await
                        .unwrap();
                    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
                    assert!(denied.headers()[header::WWW_AUTHENTICATE]
                        .to_str()
                        .unwrap()
                        .starts_with("Basic "));
                }
                let off_brand = app
                    .clone()
                    .oneshot(invitation_request(
                        method.clone(),
                        "www.neonlaw.com",
                        path,
                        valid,
                    ))
                    .await
                    .unwrap();
                assert_eq!(off_brand.status(), StatusCode::NOT_FOUND);
            }
            let mut expired = invitation_request(Method::POST, host, path, valid);
            expired.headers_mut().insert(
                header::CONTENT_TYPE,
                "application/x-www-form-urlencoded".parse().unwrap(),
            );
            *expired.body_mut() = Body::from("csrf_token=expired");
            let rejected = app.clone().oneshot(expired).await.unwrap();
            assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let page = app
                .clone()
                .oneshot(invitation_request(Method::GET, host, path, valid))
                .await
                .unwrap();
            assert_invitation_page(page, path, audience, price).await;
        }
        let apple_disabled = mount_invitations(&state, Some(offer), None);
        for method in [Method::GET, Method::POST] {
            let disabled = apple_disabled
                .clone()
                .oneshot(invitation_request(
                    method,
                    host,
                    VESTA_APPLE_PLAN_PATH,
                    apple_credential,
                ))
                .await
                .unwrap();
            assert_eq!(disabled.status(), StatusCode::NOT_FOUND);
        }
        let standard_disabled = mount_invitations(&state, None, Some(apple))
            .oneshot(invitation_request(
                Method::GET,
                host,
                VESTA_PLAN_PATH,
                standard_credential,
            ))
            .await
            .unwrap();
        assert_eq!(standard_disabled.status(), StatusCode::NOT_FOUND);
    }
}
