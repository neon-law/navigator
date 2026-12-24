//! Preflight a prepared PDF and print a review-only envelope for a supported court.

use std::{collections::BTreeSet, path::PathBuf, process::ExitCode};

use anyhow::{anyhow, ensure, Context, Result};
use chrono::NaiveDate;
use mail_parser::MessageParser;
use serde::Deserialize;
use serde_json::json;

use super::{coordinates, finish, from_efilenv, labelled_fields, read_filing};
use crate::projects::{manifest, matter};

const COURT_SKILLS: &[&str] = &[include_str!(
    "../../../../project-scaffold/skills/court-filing/courts/clark-county-nv-efiling.md"
)];
const PROFILE_START: &str = "<!-- efiling-prepare -->\n\n```yaml\n";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    court: String,
    provider: String,
    portal: String,
    location: String,
    case_prefix: String,
    court_terms: Vec<String>,
    filing_type: String,
    codes: Vec<String>,
}

impl Profile {
    fn resolve(court: &[String], case: &str) -> Result<Self> {
        let court = court.join(" ").to_ascii_lowercase();
        let case = case.to_ascii_uppercase();
        for skill in COURT_SKILLS {
            let (_, content) = skill
                .split_once(PROFILE_START)
                .ok_or_else(|| anyhow!("the filing skill has no preparation profile"))?;
            let (yaml, _) = content
                .split_once("\n```")
                .ok_or_else(|| anyhow!("the filing skill's preparation profile is incomplete"))?;
            let profile: Self =
                serde_yaml::from_str(yaml).context("load the court filing profile")?;
            if case.starts_with(&profile.case_prefix)
                && profile.court_terms.iter().all(|term| court.contains(term))
            {
                return Ok(profile);
            }
        }
        Err(anyhow!(
            "no reviewed envelope preparation profile for this court and case"
        ))
    }
}

/// The information the clerk's submission screen needs before it is filled.
#[derive(clap::Args)]
pub struct Preparation {
    /// The file-ready lead PDF.
    pdf: PathBuf,
    /// Filing code reviewed against the court's published list.
    #[arg(long)]
    code: String,
    /// The full filing title, as captioned on the lead PDF.
    #[arg(long)]
    description: String,
    /// The intended local submission date (YYYY-MM-DD).
    #[arg(long)]
    submission_date: NaiveDate,
    /// The latest service notice, retained through the approved EML handoff.
    #[arg(long)]
    service_notice: PathBuf,
}

fn service_contacts(bytes: &[u8], case: &str) -> Result<Vec<String>> {
    let message = MessageParser::default()
        .parse(bytes)
        .ok_or_else(|| anyhow!("the service notice is not a MIME message"))?;
    let subject = message.subject().unwrap_or_default();
    let body = message
        .body_text(0)
        .ok_or_else(|| anyhow!("the service notice has no readable body"))?;
    ensure!(
        subject
            .trim()
            .to_ascii_lowercase()
            .starts_with("notification of service")
            && from_efilenv(&message, &format!("{subject}\n{body}")),
        "supply the saved eFileNV Notification of Service"
    );
    let fields = labelled_fields(&body);
    let notice_case = fields.iter().find(|(key, _)| {
        matches!(
            key.as_str(),
            "case number" | "case no." | "case no" | "case #"
        )
    });
    ensure!(
        notice_case.is_some_and(|(_, number)| number.eq_ignore_ascii_case(case)),
        "the service notice does not identify the same court case"
    );
    let contacts: BTreeSet<String> = fields
        .iter()
        .filter(|(key, _)| matches!(key.as_str(), "service contacts" | "service contact"))
        .flat_map(|(_, values)| {
            values.split(|character: char| {
                character.is_whitespace() || matches!(character, ';' | ',')
            })
        })
        .map(|value| value.trim_matches(['<', '>', '(', ')']))
        .filter(|value| {
            value.split_once('@').is_some_and(|(local, host)| {
                !local.is_empty() && host.contains('.') && !host.contains('@')
            })
        })
        .map(str::to_owned)
        .collect();
    ensure!(
        !contacts.is_empty(),
        "the service notice names no service contacts; review the case service list"
    );
    Ok(contacts.into_iter().collect())
}

/// Build read-only instructions; the signing lawyer still reviews and submits.
pub async fn prepare(host: Option<&str>, preparation: Preparation) -> ExitCode {
    finish("prepare", async {
        let manifest_file = matter::find_manifest(&preparation.pdf)
            .ok_or_else(|| anyhow!("use a file-ready PDF inside a Project checkout"))?;
        let (local, matter) = matter::declared(&manifest_file).map_err(|message| anyhow!("{message}"))?;
        let manifest = manifest::parse(&local).map_err(|message| anyhow!("{message}"))?;
        let project = manifest.project.as_deref()
            .ok_or_else(|| anyhow!("the Project manifest has no name"))?;
        let case = matter.case_number.trim();
        let profile = Profile::resolve(&matter.court, case)?;
        let code = preparation.code.trim().to_ascii_uppercase();
        ensure!(profile.codes.contains(&code),
            "the {} profile verifies these filing codes: {}", profile.court, profile.codes.join(", "));
        let description = preparation.description.trim();
        let represented_party = matter.counsel.appears_for.trim();
        let attorney = matter.counsel.name.trim();
        ensure!(!description.is_empty(), "supply the filing title as captioned");
        ensure!(!represented_party.is_empty() && !attorney.is_empty(),
            "the Project caption must name the filing attorney and the represented party");
        let notice = std::fs::read(&preparation.service_notice).context("read the saved service notice")?;
        let contacts = service_contacts(&notice, case)?;

        let mut preflight = read_filing(&preparation.pdf, preparation.submission_date)?;
        ensure!(preflight.pages.iter().any(|page| page.split_whitespace().any(|word| {
            word.trim_matches([':', ',', '.', '(', ')']).eq_ignore_ascii_case(case)
        })), "the filing PDF does not identify the same court case");
        let at = coordinates(host.or(manifest.host.as_deref()), Some(project)).await?;
        preflight.review(&at).await?;
        ensure!(preflight.findings.is_empty(), "filing preflight: {}", preflight.findings.join("; "));

        Ok(json!({
            "provider": profile.provider,
            "portal": profile.portal,
            "court": profile.court,
            "location": profile.location,
            "case_number": case,
            "filing_type": profile.filing_type,
            "filing_code": code,
            "filing_description": description,
            "filing_on_behalf_of": represented_party,
            "filing_attorney": attorney,
            "service_contacts": contacts,
            "lead_document": preparation.pdf,
            "pages": preflight.pages.len(),
            "sha256": preflight.sha256,
            "submission_date": preparation.submission_date,
            "next_action": "Review the envelope and current service contacts at Summary. The signing lawyer submits.",
        }))
    }.await)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A case resolves only in its own court, and a saved notice must be a
    /// readable message about that service.
    #[test]
    fn a_profile_matches_its_court_and_a_notice_must_be_readable() {
        let court = ["District Court", "Clark County, Nevada"].map(String::from);
        let profile = Profile::resolve(&court, "d-26-000001-d").unwrap();
        assert!(!profile.codes.is_empty());
        assert!(Profile::resolve(&court, "ZZ-1").is_err());
        let refused = |notice: &[u8]| service_contacts(notice, "D-26-000001-D").unwrap_err();
        assert!(refused(b"").to_string().contains("not a MIME message"));
        let bare = b"Subject: Notification of Service\r\nContent-Type: image/png\r\n\r\nx";
        assert!(refused(bare).to_string().contains("no readable body"));
    }

    #[tokio::test]
    async fn an_envelope_is_prepared_only_from_a_captioned_checkout_in_a_reviewed_court() {
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("motion.pdf");
        std::fs::write(&pdf, b"%PDF-1.4").unwrap();
        let preparation = || Preparation {
            pdf: pdf.clone(),
            code: "MOT".into(),
            description: "Motion".into(),
            submission_date: "2026-12-10".parse().unwrap(),
            service_notice: dir.path().join("absent.eml"),
        };
        let refused = ExitCode::FAILURE;
        assert_eq!(prepare(None, preparation()).await, refused);
        let caption = "matter:\n  court: [District Court, Elsewhere County]\n  case_number: X-1\n";
        for manifest in [
            "project: [\n".to_owned(),
            "project: sample\n".to_owned(),
            caption.to_owned(),
            format!("project: sample\n{caption}"),
        ] {
            std::fs::write(dir.path().join("navigator.yaml"), manifest).unwrap();
            assert_eq!(prepare(None, preparation()).await, refused);
        }
    }
}
