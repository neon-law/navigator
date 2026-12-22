//! A Legal Plan matter's offboarding (LAW-665): one workflow for ARAG and
//! `LegalEASE`. `navigator project offboard` drafts the disengagement letter
//! from the lawyer's verified outcome and the client's remaining
//! obligations, files the copy exactly as sent with its delivery evidence,
//! and closes the matter only after delivery is confirmed. Claim filing and
//! payment stay on the claim; this workflow never reads them as delivery.
use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};
use chrono::NaiveDate;
use serde_json::{json, Value};

/// The disengagement flags `navigator project offboard` takes for a Legal
/// Plan matter.
#[derive(clap::Args, Debug, Default)]
pub struct Disengagement {
    /// The verified matter outcome the disengagement letter states.
    #[arg(long)]
    pub outcome: Option<String>,
    /// Something the client must still do after the Firm withdraws. Repeat
    /// for each.
    #[arg(long, conflicts_with = "no_obligations")]
    pub obligation: Vec<String>,
    /// The client has no remaining obligations on the matter.
    #[arg(long)]
    pub no_obligations: bool,
    /// The disengagement letter exactly as sent, as a PDF.
    #[arg(long, requires_all = ["delivery_evidence", "sent_message", "delivered_on"])]
    pub sent_letter: Option<PathBuf>,
    /// Proof of delivery: a PDF, PNG, JPEG, saved email (.eml), or saved page.
    #[arg(long, requires = "sent_letter")]
    pub delivery_evidence: Option<PathBuf>,
    /// The sent message's id (Gmail's message id).
    #[arg(long, requires = "sent_letter")]
    pub sent_message: Option<String>,
    /// The delivery date you confirm (YYYY-MM-DD).
    #[arg(long, requires = "sent_letter")]
    pub delivered_on: Option<NaiveDate>,
    /// Show draft, sent copy, delivery, claim, and closure status, each on
    /// its own, without changing anything.
    #[arg(long)]
    pub status: bool,
}

impl Disengagement {
    pub(super) fn drafting(&self) -> bool {
        self.outcome.is_some() || !self.obligation.is_empty() || self.no_obligations
    }
}

fn billing_terms(plan: &str, case_number: &str) -> String {
    let lower = plan.to_ascii_lowercase();
    if lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == "arag")
    {
        format!(
            "ARAG pays the Firm for the covered services on this matter under CaseAssist number \
             {case_number}, on the terms of your ARAG plan."
        )
    } else if lower.contains("legalease") || lower.contains("legal ease") {
        format!(
            "LegalEASE pays the Firm for the authorized services on this matter under member case \
             {case_number}, on the terms of your plan."
        )
    } else {
        format!(
            "{plan} pays the Firm for the covered services on this matter under Plan Case Number \
             {case_number}, on the terms of your plan."
        )
    }
}

/// The editable disengagement Draft, from the lawyer's verified facts.
///
/// # Errors
/// Names each fact still missing, so the letter is never worded on a guess.
pub(super) fn draft(
    plan: &str,
    case_number: Option<&str>,
    flags: &Disengagement,
) -> Result<String> {
    let mut missing = Vec::new();
    let outcome = flags
        .outcome
        .as_deref()
        .map(str::trim)
        .filter(|outcome| !outcome.is_empty());
    if outcome.is_none() {
        missing.push("the verified matter outcome (--outcome)");
    }
    let obligations: Vec<&str> = flags
        .obligation
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
        .collect();
    if obligations.is_empty() && !flags.no_obligations {
        missing.push("the client's remaining obligations (--obligation, or --no-obligations)");
    }
    let case_number = case_number
        .map(str::trim)
        .filter(|number| !number.is_empty());
    if case_number.is_none() {
        missing.push(
            "the Plan Case Number on the Project (navigator project legal-plan set --case-number)",
        );
    }
    if !missing.is_empty() {
        bail!("the disengagement letter needs {}", missing.join("; "));
    }
    let remaining = if obligations.is_empty() {
        "Nothing further is required of you on this matter.".to_owned()
    } else {
        obligations
            .iter()
            .map(|item| format!("- {item}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    Ok(format!(
        "---\nkind: offboarding\ntitle: Disengagement Letter\nrespondent_type: person_and_entity\nconfidential: true\n\
prompts:\n  client_name: Who is the Client's directly responsible individual, the one person the Firm writes to?\n  project: What is the project being closed?\n\
questionnaire:\n  BEGIN:\n    _: entity\n  entity:\n    _: person__client\n  person__client:\n    _: project\n  project:\n    _: END\n  END: {{}}\n\
workflow:\n  BEGIN:\n    created: lawyer_review\n  lawyer_review:\n    approved: END\n---\n\n\
{{{{person__client.name}}}}\n{{{{person__client.email}}}}\n\n\
Re: Disengagement Letter — {{{{project.name}}}}\n\n\
Dear {{{{person__client.name}}}}:\n\n\
This letter confirms that the Firm has completed the work your legal plan covered on the matter referred to as \
{{{{project.code}}}}, and that the Firm's representation on this matter has ended.\n\n\
## I. Outcome\n\n{outcome}\n\n\
## II. Fees\n\n{terms}\n\n\
## III. What remains for you\n\n{remaining}\n\n\
## IV. Your file\n\n\
You may ask the Firm for a copy of your file. If a new legal need arises, you are welcome to contact the Firm or \
your plan about a new matter.\n",
        outcome = outcome.unwrap_or_default(),
        terms = billing_terms(plan, case_number.unwrap_or_default()),
    ))
}

async fn route(host: Option<&str>, code: &str) -> Result<(String, String)> {
    let (route, token, _) = crate::legal_plans::project_route(host, Some(code)).await?;
    Ok((route, token))
}

async fn send(request: reqwest::RequestBuilder, action: &str) -> Result<Value> {
    let response = request
        .timeout(std::time::Duration::from_secs(120))
        .send()
        .await
        .with_context(|| format!("{action}: the site did not answer"))?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(anyhow!(
            "{action}: HTTP {status}: {}",
            body["error"].as_str().unwrap_or("refused")
        ));
    }
    Ok(body)
}

/// The Project's Plan Case Number, from Navigator.
pub(super) async fn case_number(host: Option<&str>, code: &str) -> Result<Option<String>> {
    let (route, token) = route(host, code).await?;
    let plan = send(
        reqwest::Client::new()
            .get(format!("{route}/legal-plan"))
            .bearer_auth(token),
        "read the Legal Plan",
    )
    .await?;
    Ok(plan["plan_case_number"].as_str().map(str::to_owned))
}

/// The sent letter, delivery evidence, claims, and closure status.
pub(super) async fn status(host: Option<&str>, code: &str) -> Result<Value> {
    let (route, token) = route(host, code).await?;
    send(
        reqwest::Client::new()
            .get(format!("{route}/legal-plan-disengagement"))
            .bearer_auth(token),
        "read the disengagement status",
    )
    .await
}

fn file(path: &std::path::Path) -> Result<Value> {
    use base64::Engine as _;
    let content_type = match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("eml") => "message/rfc822",
        Some("html" | "htm") => "text/html",
        _ => bail!(
            "{} must be a .pdf, .png, .jpg, .eml, or .html file",
            path.display()
        ),
    };
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    Ok(json!({
        "filename": path.file_name().and_then(|name| name.to_str()).context("a UTF-8 file name")?,
        "content_type": content_type,
        "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
    }))
}

/// File the letter exactly as sent and its delivery evidence.
pub(super) async fn file_sent(
    host: Option<&str>,
    code: &str,
    flags: &Disengagement,
) -> Result<Value> {
    let (Some(letter), Some(delivery), Some(message), Some(delivered_on)) = (
        &flags.sent_letter,
        &flags.delivery_evidence,
        &flags.sent_message,
        flags.delivered_on,
    ) else {
        bail!(
            "pass --sent-letter, --delivery-evidence, --sent-message, and --delivered-on together"
        );
    };
    let (route, token) = route(host, code).await?;
    send(
        reqwest::Client::new()
            .post(format!("{route}/legal-plan-disengagement"))
            .bearer_auth(token)
            .json(&json!({
                "sent_message_id": message, "delivered_on": delivered_on,
                "letter": file(letter)?, "delivery": file(delivery)?,
            })),
        "file the sent disengagement letter",
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(outcome: Option<&str>, obligations: &[&str], none: bool) -> Disengagement {
        Disengagement {
            outcome: outcome.map(str::to_owned),
            obligation: obligations.iter().map(|item| (*item).to_owned()).collect(),
            no_obligations: none,
            ..Disengagement::default()
        }
    }

    #[test]
    fn the_same_draft_serves_both_providers_with_their_own_billing_terms() {
        let facts = flags(
            Some("The citation was dismissed."),
            &["Pay the court fee by 2026-12-31."],
            false,
        );
        let arag = draft("ARAG", Some("4900000-001"), &facts).unwrap();
        let legal_ease = draft("LegalEASE", Some("SYN-CASE-7"), &facts).unwrap();
        assert!(arag.contains("CaseAssist number 4900000-001"));
        assert!(legal_ease.contains("member case SYN-CASE-7"));
        for letter in [&arag, &legal_ease] {
            assert!(letter.starts_with("---\nkind: offboarding\n"));
            assert!(letter.contains("The citation was dismissed."));
            assert!(letter.contains("- Pay the court fee by 2026-12-31."));
            assert!(letter.contains("{{person__client.email}}"));
            assert!(!project_scaffold::is_unedited_stub(letter));
        }
        let none = draft(
            "ARAG",
            Some("4900000-001"),
            &flags(Some("Done."), &[], true),
        )
        .unwrap();
        assert!(none.contains("Nothing further is required of you"));
    }

    #[test]
    fn an_unverified_outcome_or_obligation_blocks_the_wording() {
        let error = draft("ARAG", None, &flags(None, &[], false))
            .unwrap_err()
            .to_string();
        for needed in ["--outcome", "--no-obligations", "Plan Case Number"] {
            assert!(error.contains(needed), "{error}");
        }
        assert!(draft("ARAG", Some("4900000-001"), &flags(Some("  "), &[], true)).is_err());
    }

    #[test]
    fn drafting_is_the_outcome_or_obligation_flags() {
        assert!(!flags(None, &[], false).drafting());
        assert!(flags(Some("Done."), &[], false).drafting());
        assert!(flags(None, &["Pay the fee."], false).drafting());
        assert!(flags(None, &[], true).drafting());
    }

    #[test]
    fn a_plan_without_arag_or_legalease_in_its_name_still_names_its_case_number() {
        let letter = draft(
            "Statewide Legal",
            Some("CASE-9"),
            &flags(Some("Closed."), &[], true),
        )
        .unwrap();
        assert!(letter.contains(
            "Statewide Legal pays the Firm for the covered services on this matter under Plan Case Number CASE-9"
        ));
        let spaced = draft(
            "Legal Ease Family",
            Some("LE-1"),
            &flags(Some("Closed."), &[], true),
        )
        .unwrap();
        assert!(spaced.contains("member case LE-1"));
    }

    #[test]
    fn sent_copy_files_are_named_by_extension() {
        let dir = tempfile::tempdir().unwrap();
        for (name, content_type) in [
            ("letter.pdf", "application/pdf"),
            ("scan.png", "image/png"),
            ("scan.jpg", "image/jpeg"),
            ("scan.jpeg", "image/jpeg"),
            ("sent.eml", "message/rfc822"),
            ("page.html", "text/html"),
            ("page.htm", "text/html"),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"synthetic").unwrap();
            let encoded = file(&path).unwrap();
            assert_eq!(encoded["filename"], name);
            assert_eq!(encoded["content_type"], content_type);
            assert!(encoded["content_base64"].as_str().unwrap().len() > 4);
        }
        let refused = dir.path().join("notes.txt");
        std::fs::write(&refused, b"synthetic").unwrap();
        assert!(file(&refused).unwrap_err().to_string().contains(".pdf"));
    }

    #[tokio::test]
    async fn filing_the_sent_letter_needs_every_delivery_flag() {
        let error = file_sent(None, "sample-matter", &Disengagement::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("--sent-letter"));
        assert!(error.contains("--delivered-on"));
    }

    #[tokio::test]
    async fn send_returns_json_and_names_http_errors() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/ok"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"plan_case_number": "4900000-001"})),
            )
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/no"))
            .respond_with(
                wiremock::ResponseTemplate::new(403)
                    .set_body_json(serde_json::json!({"error": "not admitted"})),
            )
            .mount(&server)
            .await;
        let client = reqwest::Client::new();
        let body = send(
            client.get(format!("{}/ok", server.uri())),
            "read the Legal Plan",
        )
        .await
        .unwrap();
        assert_eq!(body["plan_case_number"], "4900000-001");
        let error = send(
            client.get(format!("{}/no", server.uri())),
            "read the Legal Plan",
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("HTTP 403"));
        assert!(error.contains("not admitted"));
    }

    /// The sent letter is filed only with its delivery evidence, message,
    /// and date, each file carried with its own content type.
    #[tokio::test]
    async fn the_sent_letter_files_with_its_delivery_evidence() {
        use crate::projects::test_login::{answer, site};
        let error = file_sent(None, "sample-matter", &Disengagement::default())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("--delivered-on together"),
            "{error}"
        );

        let id = uuid::Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": "sample-matter"}])).await;
        let route = format!("/app/api/projects/{id}/legal-plan-disengagement");
        answer(&server, "POST", &route, 200, json!({"filed": true})).await;
        let dir = tempfile::tempdir().unwrap();
        let letter = dir.path().join("letter.pdf");
        let delivery = dir.path().join("delivery.eml");
        std::fs::write(&letter, b"%PDF-1.4 synthetic").unwrap();
        std::fs::write(&delivery, b"From: client@example.test\r\n\r\nReceived.").unwrap();
        let flags = Disengagement {
            sent_letter: Some(letter),
            delivery_evidence: Some(delivery),
            sent_message: Some("synthetic-message".into()),
            delivered_on: Some("2026-12-01".parse().unwrap()),
            ..Disengagement::default()
        };
        let host = server.uri();
        let filed = file_sent(Some(&host), "sample-matter", &flags)
            .await
            .unwrap();
        assert_eq!(filed["filed"], true);
        let requests = server.received_requests().await.unwrap();
        let body: Value = serde_json::from_slice(&requests.last().unwrap().body).unwrap();
        assert_eq!(body["letter"]["content_type"], "application/pdf");
        assert_eq!(body["delivery"]["content_type"], "message/rfc822");
        assert_eq!(body["sent_message_id"], "synthetic-message");
    }

    #[tokio::test]
    async fn an_absent_letter_and_an_unanswered_request_are_named() {
        let letter = std::path::Path::new("absent/letter.pdf");
        let error = file(letter).unwrap_err().to_string();
        assert_eq!(error, "read absent/letter.pdf");
        let request = reqwest::Client::new().get("http://127.0.0.1:1/");
        let error = send(request, "read the plan")
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(error, "read the plan: the site did not answer");
    }
}
