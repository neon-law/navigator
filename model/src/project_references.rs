use crate::relationship_kinds::RelationshipKind;

/// Every reason the schema admits, in the schema's order. The `ASSERT` on
/// `project_reference.reason` is the engine's copy of this list.
pub const REASONS: [&str; 14] = [
    REASON_COUNTERPARTY_OFFICER,
    REASON_REGISTERED_AGENT,
    REASON_SIGNATORY,
    REASON_ADVERSE_PARTY,
    REASON_COUNTERPARTY_ENTITY,
    REASON_GOVERNMENT_OFFICIAL,
    REASON_OPPOSING_COUNSEL,
    REASON_COURT,
    REASON_COURT_CLERK,
    REASON_EXPERT,
    REASON_WITNESS,
    REASON_FAMILY,
    REASON_FIDUCIARY,
    REASON_OTHER_CONTACT,
];

/// Whether `reason` is one the schema admits.
#[must_use]
pub fn is_reason(reason: &str) -> bool {
    REASONS.contains(&reason)
}

/// Reason: an officer, member, or manager of the counterparty.
pub const REASON_COUNTERPARTY_OFFICER: &str = "counterparty_officer";

/// Reason: the counterparty's registered agent for service.
pub const REASON_REGISTERED_AGENT: &str = "registered_agent";

/// Reason: the individual who signed the instrument.
pub const REASON_SIGNATORY: &str = "signatory";

/// Reason: the party the client is adverse to.
pub const REASON_ADVERSE_PARTY: &str = "adverse_party";

/// Reason: the counterparty organization itself.
pub const REASON_COUNTERPARTY_ENTITY: &str = "counterparty_entity";

/// Reason: a person who works at a government office.
pub const REASON_GOVERNMENT_OFFICIAL: &str = "government_official";

/// Reason: the lawyer for the other side.
pub const REASON_OPPOSING_COUNSEL: &str = "opposing_counsel";

/// Reason: the court the matter is before.
pub const REASON_COURT: &str = "court";

/// Reason: the court's clerk, or a clerk's-office contact.
pub const REASON_COURT_CLERK: &str = "court_clerk";

/// Reason: an expert, retained or consulted.
pub const REASON_EXPERT: &str = "expert";

/// Reason: a witness.
pub const REASON_WITNESS: &str = "witness";

/// Reason: a member of the client's family (a parent on a special-education matter, for example).
pub const REASON_FAMILY: &str = "family";

/// Reason: a fiduciary, such as a personal representative or trustee.
pub const REASON_FIDUCIARY: &str = "fiduciary";

/// Reason: anyone else the matter needs to reach.
pub const REASON_OTHER_CONTACT: &str = "other_contact";

/// The side of a matter a contact sits on, for the Contacts tab's groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ContactSide {
    /// The client and the client's people.
    ClientSide,
    /// The other side: parties, their officers and counsel, a prosecutor.
    OtherSide,
    /// The court and its clerk.
    Court,
    /// Everyone else.
    Other,
}

impl ContactSide {
    /// Every side, in the order the Contacts tab shows them.
    pub const ALL: [Self; 4] = [Self::ClientSide, Self::OtherSide, Self::Court, Self::Other];

    /// The group's heading.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ClientSide => "Client side",
            Self::OtherSide => "Other side",
            Self::Court => "Court",
            Self::Other => "Other",
        }
    }

    /// The short key the page's classes use.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::ClientSide => "client",
            Self::OtherSide => "other-side",
            Self::Court => "court",
            Self::Other => "other",
        }
    }
}

/// The side a reference reason puts a contact on.
#[must_use]
pub fn side(reason: &str) -> ContactSide {
    match reason {
        REASON_FAMILY | REASON_FIDUCIARY => ContactSide::ClientSide,
        REASON_ADVERSE_PARTY
        | REASON_COUNTERPARTY_ENTITY
        | REASON_COUNTERPARTY_OFFICER
        | REASON_OPPOSING_COUNSEL
        | REASON_GOVERNMENT_OFFICIAL => ContactSide::OtherSide,
        REASON_COURT | REASON_COURT_CLERK => ContactSide::Court,
        _ => ContactSide::Other,
    }
}

/// A reason as the Contacts tab names it.
#[must_use]
pub fn label(reason: &str) -> &str {
    match reason {
        REASON_COUNTERPARTY_OFFICER => "Counterparty officer",
        REASON_REGISTERED_AGENT => "Registered agent",
        REASON_SIGNATORY => "Signatory",
        REASON_ADVERSE_PARTY => "Opposing party",
        REASON_COUNTERPARTY_ENTITY => "Counterparty",
        REASON_GOVERNMENT_OFFICIAL => "Government official",
        REASON_OPPOSING_COUNSEL => "Opposing counsel",
        REASON_COURT => "Court",
        REASON_COURT_CLERK => "Court clerk",
        REASON_EXPERT => "Expert",
        REASON_WITNESS => "Witness",
        REASON_FAMILY => "Family",
        REASON_FIDUCIARY => "Fiduciary",
        REASON_OTHER_CONTACT => "Other",
        other => other,
    }
}

/// The reasons a person can be added under from a matter's Contacts tab, in the order its picker lists them. The
/// party reasons (adverse party, counterparty and its officers, registered agent, signatory) are recorded by intake and
/// the conflict check, and a court as an organization is referenced through the CLI.
pub const CONTACT_FORM_REASONS: [&str; 9] = [
    REASON_OPPOSING_COUNSEL,
    REASON_GOVERNMENT_OFFICIAL,
    REASON_COURT_CLERK,
    REASON_EXPERT,
    REASON_WITNESS,
    REASON_FAMILY,
    REASON_FIDUCIARY,
    REASON_OTHER_CONTACT,
    REASON_ADVERSE_PARTY,
];

/// An end of the tie a reference reason asserts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TieEnd {
    /// The referenced Person or Entity.
    Referenced,
    /// The client: the Project's Entity, or its client DRI.
    Client,
    /// The party the referenced Person serves, works for, or signs for.
    Principal,
}

/// The Relationship Edge a reference reason asserts, read "`from` `kind` `to`".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReasonEdge {
    /// The edge kind.
    pub kind: RelationshipKind,
    /// The edge's source.
    pub from: TieEnd,
    /// The edge's target.
    pub to: TieEnd,
}

/// The edge a reference `reason` asserts, when the reason alone fixes its kind and direction. A placeholder such as
/// `counterparty_entity`, and every reason that records the reference alone, has none.
#[must_use]
pub fn reason_edge(reason: &str) -> Option<ReasonEdge> {
    use RelationshipKind::{AdverseTo, AgentOf, Employs};
    use TieEnd::{Client, Principal, Referenced};
    let (kind, from, to) = match reason {
        REASON_ADVERSE_PARTY => (AdverseTo, Client, Referenced),
        REASON_COUNTERPARTY_OFFICER | REASON_GOVERNMENT_OFFICIAL => {
            (Employs, Principal, Referenced)
        }
        REASON_REGISTERED_AGENT | REASON_SIGNATORY => (AgentOf, Referenced, Principal),
        _ => return None,
    };
    Some(ReasonEdge { kind, from, to })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reasons_with_a_known_tie_map_to_an_edge() {
        use RelationshipKind::{AdverseTo, AgentOf, Employs};
        use TieEnd::{Client, Principal, Referenced};
        let edge = |kind, from, to| Some(ReasonEdge { kind, from, to });
        assert_eq!(
            reason_edge(REASON_ADVERSE_PARTY),
            edge(AdverseTo, Client, Referenced)
        );
        assert_eq!(
            reason_edge(REASON_COUNTERPARTY_OFFICER),
            edge(Employs, Principal, Referenced)
        );
        assert_eq!(
            reason_edge(REASON_GOVERNMENT_OFFICIAL),
            edge(Employs, Principal, Referenced)
        );
        assert_eq!(
            reason_edge(REASON_REGISTERED_AGENT),
            edge(AgentOf, Referenced, Principal)
        );
        assert_eq!(
            reason_edge(REASON_SIGNATORY),
            edge(AgentOf, Referenced, Principal)
        );
        let mapped = [
            REASON_ADVERSE_PARTY,
            REASON_COUNTERPARTY_OFFICER,
            REASON_GOVERNMENT_OFFICIAL,
            REASON_REGISTERED_AGENT,
            REASON_SIGNATORY,
        ];
        for reason in REASONS.iter().filter(|reason| !mapped.contains(reason)) {
            assert_eq!(reason_edge(reason), None, "{reason}");
        }
        assert_eq!(reason_edge("unknown"), None);
    }

    #[test]
    fn every_reason_has_a_label_and_a_side() {
        for reason in REASONS {
            assert_ne!(label(reason), reason, "{reason} has no label");
            let _ = side(reason);
        }
        assert_eq!(side(REASON_OPPOSING_COUNSEL), ContactSide::OtherSide);
        assert_eq!(side(REASON_COURT_CLERK), ContactSide::Court);
        assert_eq!(side(REASON_FAMILY), ContactSide::ClientSide);
        assert_eq!(side(REASON_EXPERT), ContactSide::Other);
        assert!(CONTACT_FORM_REASONS.iter().all(|r| is_reason(r)));
    }
    #[test]
    fn every_side_has_a_heading_and_a_distinct_class_key() {
        let keys: std::collections::BTreeSet<_> =
            ContactSide::ALL.iter().map(|side| side.key()).collect();
        assert_eq!(keys.len(), ContactSide::ALL.len());
        let labels: Vec<_> = ContactSide::ALL.iter().map(|side| side.label()).collect();
        assert_eq!(labels, ["Client side", "Other side", "Court", "Other"]);
        assert_eq!(label("something_new"), "something_new");
    }
}
