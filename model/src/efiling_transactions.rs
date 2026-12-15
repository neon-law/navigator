//! E-filing transaction statuses and the transaction id rule.

const MAX_TRANSACTION_ID: usize = 128;

pub const STATUS_SUBMITTED: &str = "submitted";

pub const STATUS_ACCEPTED: &str = "accepted";

pub const STATUS_REJECTED: &str = "rejected";

pub const STATUS_UNKNOWN: &str = "unknown";

/// A filing the provider has not yet reported served.
pub const SERVICE_PENDING: &str = "pending";

/// A filing the provider reported served on the case's e-service contacts.
pub const SERVICE_SERVED: &str = "served";

/// Trim and check a transaction id: non-empty, no whitespace, bounded.
///
/// # Errors
/// The rule the id broke, as a sentence.
pub fn normalize_transaction_id(raw: &str) -> Result<String, String> {
    let id = raw.trim();
    if id.is_empty() {
        return Err("transaction_id is required".into());
    }
    if id.len() > MAX_TRANSACTION_ID || id.chars().any(char::is_whitespace) {
        return Err(format!(
            "transaction_id must be at most {MAX_TRANSACTION_ID} characters with no spaces"
        ));
    }
    Ok(id.to_string())
}

/// The key of one lead filing inside a provider envelope: the envelope and the
/// provider's own filing id, so the envelope number alone never names a lead.
///
/// # Errors
/// Either part is empty, or the joined key breaks [`normalize_transaction_id`].
pub fn lead_transaction_id(envelope: &str, lead: &str) -> Result<String, String> {
    let envelope = normalize_transaction_id(envelope)?;
    let lead = lead.split_whitespace().collect::<Vec<_>>().join("-");
    if lead.is_empty() {
        return Err("a lead filing id is required".into());
    }
    normalize_transaction_id(&format!("{envelope}:{lead}"))
}

#[cfg(test)]
mod tests {
    use super::lead_transaction_id;

    #[test]
    fn a_lead_key_joins_its_envelope_and_filing_id() {
        assert_eq!(lead_transaction_id(" 4242 ", "F 77").unwrap(), "4242:F-77");
        assert!(lead_transaction_id("4242", "  ").is_err());
        assert!(lead_transaction_id("", "F77").is_err());
    }
}
