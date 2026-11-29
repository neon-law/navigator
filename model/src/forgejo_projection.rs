//! Inspect a kubelet-projected Forgejo credential before sending it to its provider.
//! Forgejo verifies the signature and enforces the integration's capabilities.
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Binding {
    pub origin: String,
    pub issuer: String,
    pub subject: String,
    pub audience: String,
}

#[derive(Deserialize)]
struct Claims {
    iat: i64,
    exp: i64,
    nbf: Option<i64>,
    iss: Option<String>,
    sub: Option<String>,
    aud: Option<serde_json::Value>,
}

/// Check lifetime and configured claim bindings. Forgejo verifies the signature.
pub fn validate(token: &str, binding: Option<&Binding>) -> Result<()> {
    let mut parts = token.split('.');
    let invalid = "invalid projected Forgejo identity";
    ensure!(parts.next().is_some_and(|s| !s.is_empty()), "{invalid}");
    let payload = URL_SAFE_NO_PAD
        .decode(parts.next().context(invalid)?)
        .context(invalid)?;
    ensure!(
        parts.next().is_some_and(|s| !s.is_empty()) && parts.next().is_none(),
        "{invalid}"
    );
    let claims: Claims = serde_json::from_slice(&payload).context(invalid)?;
    let now = chrono::Utc::now().timestamp();
    ensure!(
        claims.iat <= now
            && claims.nbf.is_none_or(|t| t <= now)
            && claims.exp > now
            && claims.exp.saturating_sub(claims.iat) <= 600,
        "projected Forgejo identity is outside its ten-minute lifetime"
    );
    if let Some(binding) = binding {
        let audience = match claims.aud.as_ref() {
            Some(serde_json::Value::Array(entries)) if entries.len() == 1 => entries[0].as_str(),
            Some(value) => value.as_str(),
            None => None,
        };
        ensure!(
            !binding.audience.is_empty()
                && !binding.subject.is_empty()
                && !binding.issuer.is_empty()
                && claims.iss.as_deref() == Some(binding.issuer.as_str())
                && claims.sub.as_deref() == Some(binding.subject.as_str())
                && audience == Some(binding.audience.as_str()),
            "Forgejo workload identity does not match the configured grant"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workload_grant_requires_its_issuer_subject_and_only_its_audience() {
        let binding = Binding {
            origin: "https://forge.example.test".into(),
            issuer: "test-issuer".into(),
            subject: "test-worker".into(),
            audience: "test-integration".into(),
        };
        let now = chrono::Utc::now().timestamp();
        let valid = json!({"iat":now, "exp":now+590, "iss":binding.issuer,
            "sub":binding.subject, "aud":[binding.audience]});
        let check = |claims: &serde_json::Value| {
            let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
            validate(&format!("fixture.{payload}.fixture"), Some(&binding))
        };
        assert!(check(&valid).is_ok());
        for (claim, value) in [
            ("iss", json!("other")),
            ("sub", json!("other")),
            ("aud", json!(["test-integration", "another"])),
            ("aud", json!("another")),
            ("iat", json!(now + 60)),
            ("nbf", json!(now + 60)),
            ("exp", json!(now - 1)),
            ("exp", json!(now + 3600)),
        ] {
            let mut invalid = valid.clone();
            invalid[claim] = value;
            assert!(check(&invalid).is_err(), "{claim}");
        }
    }
}
