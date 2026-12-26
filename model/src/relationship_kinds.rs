//! The closed vocabularies of the firm graph's two typed ties, as the glossary defines them: the [Relationship Edge
//! Kind](../../docs/glossary/relationship-edge-kind.md) a `relationship` row carries and the [Person–Entity
//! Role](../../docs/glossary/personentity-role.md) an `entity_role` row carries. Each enum's string form is the stored
//! spelling. A test holds both lists equal to their glossary entries, so a new kind or role starts as a glossary change.
//!
//! The parsers read stored text: a canonical spelling, a retired spelling a glossary entry names, or neither. A value
//! no entry names stays [`Parsed::Unmapped`] for a lawyer to review; it is never guessed into a kind.

use strum::{Display, EnumIter, EnumString, IntoStaticStr, VariantNames};

/// What a Relationship Edge asserts. Every kind reads "A `<kind>` B", from the edge's source to its target.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    Display,
    EnumIter,
    EnumString,
    IntoStaticStr,
    VariantNames,
)]
#[strum(serialize_all = "snake_case")]
pub enum RelationshipKind {
    /// A's interests are opposed to B's in a matter or dispute.
    AdverseTo,
    /// A acts as counsel for B.
    Represents,
    /// A engages B to act for it.
    Retains,
    /// A acts on B's behalf with authority.
    AgentOf,
    /// A, an Entity, employs B, a Person.
    Employs,
    /// A supplies goods or services to B.
    VendorOf,
    /// A and B jointly represent the same party.
    CoCounselWith,
    /// A is of counsel to B, a law firm.
    OfCounselTo,
    /// A referred B to the Firm.
    Referred,
    /// A reports to B within an organization.
    ReportsTo,
    /// A and B are related: family, affiliates, or common control.
    RelatedParty,
}

impl RelationshipKind {
    /// Every canonical stored spelling, in glossary order.
    pub const ALL: &'static [&'static str] = Self::VARIANTS;

    /// The stored spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

/// A Person's place in an Entity. Each role reads "Person is the Entity's `<role>`".
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Hash,
    Display,
    EnumIter,
    EnumString,
    IntoStaticStr,
    VariantNames,
)]
#[strum(serialize_all = "snake_case")]
pub enum EntityRole {
    /// Manages the Entity.
    Manager,
    /// Holds an ownership interest in it.
    Owner,
    /// Is a member, as of a limited liability company.
    Member,
    /// Holds an office, such as president or secretary.
    Officer,
    /// Is a trustee, as of a trust.
    Trustee,
    /// Is a Beneficiary, as of a trust.
    Beneficiary,
}

impl EntityRole {
    /// Every canonical stored spelling, in glossary order.
    pub const ALL: &'static [&'static str] = Self::VARIANTS;

    /// The stored spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

/// Which way a retired spelling's tie reads once it carries its canonical kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// The tie keeps its stored source and target.
    AsStored,
    /// The canonical kind reads from the stored target to the stored source.
    Reversed,
}

/// Stored text read against a closed vocabulary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parsed<T> {
    /// The canonical spelling.
    Canonical(T),
    /// A retired spelling a glossary entry maps to `value`, read in `direction`.
    Alias {
        /// The canonical value the spelling retires into.
        value: T,
        /// Which way the tie reads under that value.
        direction: Direction,
    },
    /// A spelling no glossary entry names; it waits for review.
    Unmapped(String),
}

/// Reads a stored `relationship.kind`, or a tie name that retires into one.
#[must_use]
pub fn parse_relationship_kind(stored: &str) -> Parsed<RelationshipKind> {
    use RelationshipKind::{AdverseTo, CoCounselWith, Employs, OfCounselTo, Retains};
    if let Ok(kind) = stored.parse() {
        return Parsed::Canonical(kind);
    }
    let (value, direction) = match stored {
        "adverse_party" | "adversary" => (AdverseTo, Direction::AsStored),
        "co_counsel" => (CoCounselWith, Direction::AsStored),
        "of_counsel" => (OfCounselTo, Direction::AsStored),
        // The firm view's `client` tie points at the client; the client retains.
        "client" => (Retains, Direction::Reversed),
        // The bulk import's Person→Entity `client_contact` role; the Entity employs.
        "client_contact" => (Employs, Direction::Reversed),
        other => return Parsed::Unmapped(other.to_owned()),
    };
    Parsed::Alias { value, direction }
}

/// Reads a stored `entity_role.role`, or a verb spelling that retires into one.
#[must_use]
pub fn parse_entity_role(stored: &str) -> Parsed<EntityRole> {
    if let Ok(role) = stored.parse() {
        return Parsed::Canonical(role);
    }
    let value = match stored {
        "manages" => EntityRole::Manager,
        "owns" => EntityRole::Owner,
        other => return Parsed::Unmapped(other.to_owned()),
    };
    Parsed::Alias {
        value,
        direction: Direction::AsStored,
    }
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator;

    use super::*;
    use crate::glossary::GLOSSARY;

    fn glossary_file(name: &str) -> &'static str {
        GLOSSARY
            .get_file(name)
            .and_then(|file| file.contents_utf8())
            .expect(name)
    }

    /// The backticked word that opens each top-level `- ` bullet, in order.
    fn bulleted_words(markdown: &str) -> Vec<&str> {
        markdown
            .lines()
            .filter_map(|line| line.strip_prefix("- "))
            .filter_map(|item| item.trim_start_matches('[').strip_prefix('`'))
            .filter_map(|item| item.split('`').next())
            .collect()
    }

    #[test]
    fn relationship_kinds_match_the_glossary_list() {
        let listed = bulleted_words(glossary_file("relationship-edge-kind.md"));
        assert_eq!(listed, RelationshipKind::VARIANTS);
        for kind in RelationshipKind::iter() {
            let entry = format!("{}-edge.md", kind.as_str().replace('_', "-"));
            assert!(GLOSSARY.get_file(&entry).is_some(), "{kind} has no {entry}");
        }
    }

    #[test]
    fn entity_roles_match_the_glossary_list() {
        let listed = bulleted_words(glossary_file("personentity-role.md"));
        assert_eq!(listed, EntityRole::VARIANTS);
    }

    #[test]
    fn every_kind_and_role_round_trips_its_stored_spelling() {
        for kind in RelationshipKind::iter() {
            assert_eq!(kind.as_str().parse::<RelationshipKind>(), Ok(kind));
            assert_eq!(kind.to_string(), kind.as_str());
            assert_eq!(
                parse_relationship_kind(kind.as_str()),
                Parsed::Canonical(kind)
            );
        }
        for role in EntityRole::iter() {
            assert_eq!(role.as_str().parse::<EntityRole>(), Ok(role));
            assert_eq!(role.to_string(), role.as_str());
            assert_eq!(parse_entity_role(role.as_str()), Parsed::Canonical(role));
        }
        assert!("Adverse_To".parse::<RelationshipKind>().is_err());
    }

    #[test]
    fn retired_kind_spellings_map_with_their_direction() {
        use Direction::{AsStored, Reversed};
        use RelationshipKind::{AdverseTo, CoCounselWith, Employs, OfCounselTo, Retains};
        let alias = |value, direction| Parsed::Alias { value, direction };
        for (stored, expected) in [
            ("adverse_party", alias(AdverseTo, AsStored)),
            ("adversary", alias(AdverseTo, AsStored)),
            ("co_counsel", alias(CoCounselWith, AsStored)),
            ("of_counsel", alias(OfCounselTo, AsStored)),
            ("client", alias(Retains, Reversed)),
            ("client_contact", alias(Employs, Reversed)),
        ] {
            assert_eq!(parse_relationship_kind(stored), expected, "{stored}");
        }
    }

    #[test]
    fn retired_role_spellings_map_to_their_nouns() {
        let alias = |value| Parsed::Alias {
            value,
            direction: Direction::AsStored,
        };
        assert_eq!(parse_entity_role("manages"), alias(EntityRole::Manager));
        assert_eq!(parse_entity_role("owns"), alias(EntityRole::Owner));
    }

    #[test]
    fn unknown_spellings_stay_unmapped() {
        for stored in ["opposed", "manager", "", "ADVERSE_TO"] {
            assert_eq!(
                parse_relationship_kind(stored),
                Parsed::Unmapped(stored.to_owned())
            );
        }
        for stored in ["manages_day_to_day", "adverse_to", "Owner"] {
            assert_eq!(
                parse_entity_role(stored),
                Parsed::Unmapped(stored.to_owned())
            );
        }
    }
}
