//! The repository `templates/` tree, embedded once at build time.
//!
//! Every binary that needs the shipped Notation catalog reads it here: the
//! portal serves its public subset over HTTP, and the CLIs read the whole
//! catalog on a firm machine. One embedding keeps the bytes in one place.

use include_dir::{include_dir, Dir};

/// The repository `templates/` tree, resolved against this crate's manifest
/// dir so it tracks the tree at the workspace root.
pub static TEMPLATES: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../templates");

/// One bundled Draft that the canonical seed installs as a shared Template.
#[derive(Debug, Clone, Copy)]
pub struct SeededTemplate {
    pub label: &'static str,
    pub markdown: &'static str,
}

macro_rules! seeded_templates {
    ($($path:literal),* $(,)?) => {
        &[$(SeededTemplate {
            label: $path,
            markdown: include_str!(concat!("../../templates/", $path)),
        }),*]
    };
}

/// The shared catalog, in seed insertion order. The CLI uses this same list
/// to advertise Drafts that a deployment seeds for Notation creation.
pub const SEEDED_TEMPLATES: &[SeededTemplate] = seeded_templates![
    "notations/neon_law/mutual_nda.md",
    "notations/neon_law/one_way_nda.md",
    "notations/neon_law/advisor_agreement.md",
    "notations/neon_law/master_services_agreement.md",
    "notations/neon_law/employee_offer_letter.md",
    "notations/neon_law/business_associate_agreement.md",
    "notations/neon_law/dpa_us.md",
    "notations/neon_law/dpa_global.md",
    "notations/neon_law/privacy_policy.md",
    "notations/neon_law/basic_will.md",
    "notations/neon_law/firm/civil_complaint__california.md",
    "notations/neon_law/firm/motion_and_memorandum__california.md",
    "notations/neon_law/onboarding__letter.md",
    "notations/neon_law/firm/onboarding__arag.md",
    "notations/neon_law/firm/onboarding__legalease.md",
    "notations/neon_law/firm/engagement_scope_amendment.md",
    "notations/neon_law/offboarding__letter.md",
    "notations/forms/united_states/nevada/state/nv__annual_report.md",
    "notations/forms/united_states/nevada/state/nv__dissolution.md",
    "notations/forms/united_states/federal/irs/us__form_990.md",
    "notations/forms/united_states/nevada/state/nv__nonprofit_501c3_formation.md",
    "notations/forms/united_states/nevada/state/nv__charitable_solicitation_registration.md",
    "notations/forms/united_states/nevada/state/nv__modified_business_tax.md",
    "notations/forms/united_states/nevada/state/nv__llc_formation.md",
    "notations/forms/united_states/nevada/state/nv__profit_corp_formation.md",
    "notations/forms/united_states/nevada/state/nv__business_trust_formation.md",
    "notations/forms/united_states/federal/uscis/us__naturalization.md",
    "notations/forms/united_states/federal/uscis/us__h1b_registration.md",
    "notations/forms/united_states/federal/uscis/us__h1b_petition.md",
];

/// Whether a catalog path belongs to the Firm workflow templates.
#[must_use]
pub fn is_firm_template_path(path: &std::path::Path) -> bool {
    path.ancestors()
        .any(|part| part.ends_with("notations/neon_law/firm"))
}

/// Every file in the embedded `templates/` tree as `(repository-relative
/// path, bytes)`, in a stable depth-first order.
///
/// This is the whole shipped catalog, *including* the templates
/// portal's `find_raw_path` refuses. That is deliberate and the two doors are not
/// interchangeable: the portal's `find_raw_path` answers the public web, where
/// `confidential: true` must fail closed, while this one answers the CLI
/// running on a firm machine, where the operator is entitled to the same
/// catalog a checkout would give them. A caller that serves bytes over the
/// network wants `find_raw_path`, never this.
#[must_use]
pub fn bundled_files() -> Vec<(&'static str, &'static [u8])> {
    fn walk(dir: &'static Dir<'static>, out: &mut Vec<(&'static str, &'static [u8])>) {
        for file in dir.files() {
            if let Some(path) = file.path().to_str() {
                out.push((path, file.contents()));
            }
        }
        for child in dir.dirs() {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    walk(&TEMPLATES, &mut out);
    out.sort_unstable_by_key(|(path, _)| *path);
    out
}
