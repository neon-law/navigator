//! `navigator legal-plans payments` — match a provider's payments to the
//! Firm's claims by claim number and check each deposit (LAW-756).
//!
//! The agent reads the payment notice, the Explanation of Payment, and the
//! deposit through the Gmail connector and the bank export, and writes them
//! to a private JSON file. Navigator never opens the mailbox.
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use serde_json::{json, Value};

#[derive(clap::Subcommand)]
pub enum Action {
    /// Match each payment's paid lines to the Firm's claims by claim number
    /// and check its deposit. A dry run unless `--write`.
    ///
    /// The input file holds `{"payments": [{"notice": {...}, "explanation":
    /// "<path>"}]}`: each notice's payment number, payment date, total, paid
    /// lines (`claim_reference`, `cents`), notice message id, and deposit
    /// (`cents`, `deposited_on`); `explanation` is the Explanation of
    /// Payment's file, relative to the input file. A payment whose lines
    /// span Projects instead takes `project_explanations`: each Project's
    /// own extract, by the Project code the dry run reports.
    Match {
        /// The private remittance file.
        #[arg(long)]
        input: PathBuf,
        /// Record the matched payments and file each Explanation of Payment.
        #[arg(long)]
        write: bool,
    },
}

/// Replace an Explanation of Payment's path, relative to `folder`, by its file.
fn attach(slot: &mut Value, folder: &Path) -> Result<()> {
    let Some(file) = slot.as_str().map(|name| folder.join(name)) else {
        return Ok(());
    };
    let content_type = match file
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("eml") => "message/rfc822",
        _ => {
            return Err(anyhow!(
                "save the Explanation of Payment as .pdf, .png, .jpg, or .eml"
            ))
        }
    };
    let bytes = std::fs::read(&file).with_context(|| format!("read {}", file.display()))?;
    let filename = file
        .file_name()
        .and_then(|name| name.to_str())
        .context("the Explanation of Payment needs a UTF-8 file name")?;
    *slot = json!({
        "filename": filename, "content_type": content_type,
        "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
    });
    Ok(())
}

/// The request body: each explanation path replaced by its file.
fn body(input: &Path, write: bool) -> Result<Value> {
    let text =
        std::fs::read_to_string(input).with_context(|| format!("read {}", input.display()))?;
    let mut body: Value =
        serde_json::from_str(&text).map_err(|_| anyhow!("the remittance file must be JSON"))?;
    let folder = input.parent().unwrap_or_else(|| Path::new("."));
    for payment in body["payments"]
        .as_array_mut()
        .ok_or_else(|| anyhow!("the remittance file needs a `payments` list"))?
    {
        attach(&mut payment["explanation"], folder)?;
        if let Some(extracts) = payment["project_explanations"].as_object_mut() {
            for extract in extracts.values_mut() {
                attach(extract, folder)?;
            }
        }
    }
    body["write"] = write.into();
    Ok(body)
}

pub(super) async fn run(
    base: &str,
    token: &str,
    firm: uuid::Uuid,
    action: Action,
) -> Result<Value> {
    let Action::Match { input, write } = action;
    let client = crate::remote::authenticated_client_builder(base)?.build()?;
    super::call_within(
        client
            .post(format!("{base}/app/api/firms/{firm}/legal-plan-payments"))
            .bearer_auth(token)
            .json(&body(&input, write)?),
        "payment matching",
        Duration::from_secs(120),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn the_remittance_file_carries_each_explanation_and_stays_a_dry_run_by_default() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("eop.pdf"), b"%PDF-1.4 synthetic").unwrap();
        let input = folder.path().join("remittance.json");
        std::fs::write(
            &input,
            json!({"payments": [
                {"notice": {"payment_number": "SYN-PAY"}, "explanation": "eop.pdf"},
                {"notice": {"payment_number": "SYN-PAY-2"},
                 "project_explanations": {"synthetic-matter": "eop.pdf"}},
            ]})
            .to_string(),
        )
        .unwrap();
        let server = MockServer::start().await;
        let firm = uuid::Uuid::now_v7();
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{firm}/legal-plan-payments")))
            .and(body_partial_json(json!({"write": false, "payments": [
                {"explanation": {"filename": "eop.pdf", "content_type": "application/pdf",
                    "content_base64": base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.4 synthetic")}},
                {"notice": {"payment_number": "SYN-PAY-2"},
                 "project_explanations": {"synthetic-matter": {"filename": "eop.pdf"}}},
            ]})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"written": false})))
            .expect(1)
            .mount(&server)
            .await;
        let action = Action::Match {
            input: input.clone(),
            write: false,
        };
        let answer = run(&server.uri(), "token", firm, action).await.unwrap();
        assert_eq!(answer["written"], false);

        std::fs::write(
            &input,
            json!({"payments": [{"notice": {}, "explanation": "eop.docx"}]}).to_string(),
        )
        .unwrap();
        assert!(body(&input, true).unwrap_err().to_string().contains(".pdf"));
        std::fs::write(&input, "{}").unwrap();
        assert!(body(&input, true).is_err());
    }

    #[test]
    fn a_remittance_file_that_cannot_be_used_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone.json");
        let error = super::body(&gone, false).unwrap_err();
        assert!(error.to_string().starts_with("read "), "{error}");
        std::fs::write(&gone, "not json").unwrap();
        let error = super::body(&gone, false).unwrap_err();
        assert_eq!(error.to_string(), "the remittance file must be JSON");
        let mut slot = serde_json::json!("absent.pdf");
        let error = super::attach(&mut slot, dir.path()).unwrap_err();
        assert!(error.to_string().contains("absent.pdf"), "{error}");
    }
}
