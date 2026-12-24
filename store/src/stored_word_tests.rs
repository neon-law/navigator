//! The words the store writes for each closed kind, and what an unknown word reads as.

use uuid::Uuid;

#[test]
fn each_closed_kind_has_its_own_stored_word() {
    use crate::project_changes::ChangedItem;
    use crate::time_entries::BillingStatus;
    let invoiced = BillingStatus::Invoiced {
        invoice_id: Uuid::nil(),
    };
    for (status, word) in [
        (BillingStatus::Unbilled, "unbilled"),
        (BillingStatus::Reserved, "reserved"),
        (invoiced, "invoiced"),
    ] {
        assert_eq!(status.as_str(), word);
    }
    for (item, word) in [
        (ChangedItem::Task, "task"),
        (ChangedItem::Deadline, "deadline"),
        (ChangedItem::HearingOutcome, "hearing"),
    ] {
        assert_eq!(item.as_str(), word);
    }
}

#[test]
fn a_word_outside_the_vocabulary_names_nothing() {
    use crate::relationships::Endpoint;
    use crate::verifications::{axis_status, Verification, VerificationError};
    use rules::citation::Axis;
    assert_eq!(Endpoint::from_table("person"), Some(Endpoint::Person));
    assert_eq!(Endpoint::from_table("entity"), Some(Endpoint::Entity));
    assert_eq!(Endpoint::from_table("project"), None);

    let now = chrono::Utc::now();
    let row = Verification {
        id: Uuid::nil(),
        citation_id: Uuid::nil(),
        revision_sha: "0".repeat(40),
        status_citation: "guessed".into(),
        status_quote: "guessed".into(),
        status_proposition: "guessed".into(),
        verifier_person_id: Uuid::nil(),
        inserted_at: now,
        updated_at: now,
    };
    for axis in [Axis::Citation, Axis::Quote, Axis::Proposition] {
        assert!(matches!(
            axis_status(&row, axis),
            Err(VerificationError::UnknownStatus(word)) if word == "guessed"
        ));
    }
}

#[test]
fn a_packet_is_filed_as_the_kind_recorded_when_it_was_prepared() {
    use crate::project_envelopes::PacketBinding;
    for (filing, kind, filed_as) in [
        (true, Some("onboarding"), "filing"),
        (false, Some("onboarding"), "onboarding"),
        (false, None, "unclassified"),
    ] {
        let binding = PacketBinding {
            project_id: Uuid::nil(),
            filing,
            kind: kind.map(str::to_owned),
            retainer: None,
        };
        assert_eq!(binding.kind(), filed_as);
    }
}
