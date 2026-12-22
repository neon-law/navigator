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

/// Whether the provider's portal electronically served one party with the
/// filing, as the portal's own service list shows it. The party is named as
/// the portal names it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PartyService {
    pub party: String,
    pub served: bool,
}

/// Fold `reported` into `stored`: a party the report names takes the reported
/// answer, matched by name without regard to case or surrounding space; every
/// other stored party keeps its answer. Stored order is kept, new parties
/// follow in report order.
///
/// # Errors
/// A party name is blank, or the report names one party twice.
pub fn merge_party_service(
    stored: &[PartyService],
    reported: &[PartyService],
) -> Result<Vec<PartyService>, String> {
    let key = |party: &str| party.trim().to_lowercase();
    let mut merged: Vec<PartyService> = stored.to_vec();
    let mut seen = Vec::new();
    for entry in reported {
        let party = entry.party.trim();
        if party.is_empty() {
            return Err("a served party needs a name".into());
        }
        if seen.contains(&key(party)) {
            return Err(format!("party {party} is named twice"));
        }
        seen.push(key(party));
        let answer = PartyService {
            party: party.to_owned(),
            served: entry.served,
        };
        match merged.iter_mut().find(|row| key(&row.party) == key(party)) {
            Some(row) => *row = answer,
            None => merged.push(answer),
        }
    }
    Ok(merged)
}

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
    use super::{lead_transaction_id, merge_party_service, PartyService};

    fn party(name: &str, served: bool) -> PartyService {
        PartyService {
            party: name.into(),
            served,
        }
    }

    #[test]
    fn a_party_service_report_replaces_only_the_parties_it_names() {
        let stored = [party("Plaintiff A", true), party("Defendant B", false)];
        let merged = merge_party_service(
            &stored,
            &[party(" defendant b ", true), party("Defendant C", false)],
        )
        .unwrap();
        assert_eq!(
            merged,
            [
                party("Plaintiff A", true),
                party("defendant b", true),
                party("Defendant C", false)
            ]
        );
        assert!(merge_party_service(&[], &[party(" ", true)]).is_err());
        assert!(merge_party_service(&[], &[party("X", true), party("x", false)]).is_err());
    }

    #[test]
    fn a_lead_key_joins_its_envelope_and_filing_id() {
        assert_eq!(lead_transaction_id(" 4242 ", "F 77").unwrap(), "4242:F-77");
        assert!(lead_transaction_id("4242", "  ").is_err());
        assert!(lead_transaction_id("", "F77").is_err());
    }

    #[test]
    fn a_transaction_id_with_a_space_is_refused() {
        let refused = super::normalize_transaction_id("ENV 123").unwrap_err();
        assert!(refused.ends_with("characters with no spaces"), "{refused}");
    }
}
