//! Archive Receipts: the verified, immutable record that a paired Navigator and Forgejo Iceberg capture was
//! taken around one fleet rollout. A receipt carries only aggregates and identities. Inventories, storage paths,
//! table names, and archive contents stay with the archive.
//!
//! The rollout gates live here so the `navigator` client and its tests decide from the same rules the server
//! records: a production rollout starts only on a verified pre-rollout receipt for that exact rollout, and completes
//! only on a verified post-rollout receipt for a different generation.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// When the capture is taken relative to the rollout it guards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Pre,
    Post,
    /// An automated capture outside a fleet rollout.
    Scheduled,
}

impl Phase {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pre => "pre",
            Self::Post => "post",
            Self::Scheduled => "scheduled",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pre" => Some(Self::Pre),
            "post" => Some(Self::Post),
            "scheduled" => Some(Self::Scheduled),
            _ => None,
        }
    }
}

/// `pending` and `capturing` are in progress; `verified` and `failed` are final and immutable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Pending,
    Capturing,
    Verified,
    Failed,
}

impl State {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Capturing => "capturing",
            Self::Verified => "verified",
            Self::Failed => "failed",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "capturing" => Some(Self::Capturing),
            "verified" => Some(Self::Verified),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Which copy the verifier read: the sealed source generation on local disk or in object storage, or an
/// independently verified offsite copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationScope {
    SealedLocal,
    SealedObjectStore,
    Offsite,
}

impl VerificationScope {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SealedLocal => "sealed_local",
            Self::SealedObjectStore => "sealed_object_store",
            Self::Offsite => "offsite",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "sealed_local" => Some(Self::SealedLocal),
            "sealed_object_store" => Some(Self::SealedObjectStore),
            "offsite" => Some(Self::Offsite),
            _ => None,
        }
    }
}

/// What independent verification established about one generation. Every field is an aggregate or an identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedFacts {
    pub generation_id: Uuid,
    pub inventory_sha256: String,
    pub navigator_cutoff_at: DateTime<Utc>,
    pub forgejo_cutoff_at: DateTime<Utc>,
    pub verified_at: DateTime<Utc>,
    pub objects: u64,
    pub tables: u64,
    pub rows: u64,
    pub verification_scope: VerificationScope,
}

/// The receipt a Navigator operator reads. `verified` is present exactly when `state` is `verified`; `failure` is a
/// stable code exactly when it is `failed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveReceipt {
    pub environment: String,
    pub release: String,
    pub rollout_id: String,
    pub phase: Phase,
    pub attempt: i32,
    pub state: State,
    pub requested_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<VerifiedFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

/// A rollout ID names one rollout across retries: 3 to 96 lowercase letters, digits, `.`, `_`, or `-`, starting
/// with a letter or digit.
#[must_use]
pub fn valid_rollout_id(raw: &str) -> bool {
    (3..=96).contains(&raw.len())
        && raw
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && raw.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        })
}

/// A Navigator release tag: `YY.M.D`, optionally `-rc.N`.
#[must_use]
pub fn valid_release(raw: &str) -> bool {
    let (version, candidate) = match raw.split_once("-rc.") {
        Some((version, number)) => (version, Some(number)),
        None => (raw, None),
    };
    let numeric = |part: &str| {
        !part.is_empty() && part.len() <= 4 && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    version.split('.').count() == 3
        && version.split('.').all(numeric)
        && candidate.is_none_or(numeric)
}

/// Why a rollout step may not proceed. Each names the receipt state an operator sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocked {
    Missing,
    Pending(State),
    Failed(String),
    Mismatched(&'static str),
    SameGeneration,
}

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("no archive receipt was found"),
            Self::Pending(state) => write!(f, "the archive receipt is {}", state.as_str()),
            Self::Failed(code) => write!(f, "archive verification failed ({code})"),
            Self::Mismatched(field) => write!(f, "the archive receipt names a different {field}"),
            Self::SameGeneration => f.write_str(
                "the post-rollout receipt names the pre-rollout generation; a new capture is required",
            ),
        }
    }
}

/// The exact rollout a receipt must belong to.
#[derive(Clone, Copy, Debug)]
pub struct Expected<'a> {
    pub environment: &'a str,
    pub release: &'a str,
    pub rollout_id: &'a str,
    pub phase: Phase,
}

/// Accept `receipt` only when it is verified and belongs to exactly `expected`.
pub fn verified<'r>(
    receipt: Option<&'r ArchiveReceipt>,
    expected: Expected<'_>,
) -> Result<&'r VerifiedFacts, Blocked> {
    let receipt = receipt.ok_or(Blocked::Missing)?;
    for (field, matches) in [
        ("environment", receipt.environment == expected.environment),
        ("release", receipt.release == expected.release),
        ("rollout", receipt.rollout_id == expected.rollout_id),
        ("phase", receipt.phase == expected.phase),
    ] {
        if !matches {
            return Err(Blocked::Mismatched(field));
        }
    }
    match (receipt.state, &receipt.verified) {
        (State::Verified, Some(facts)) => Ok(facts),
        (State::Verified, None) => Err(Blocked::Mismatched("verification record")),
        (State::Failed, _) => Err(Blocked::Failed(
            receipt
                .failure
                .clone()
                .unwrap_or_else(|| "unspecified".into()),
        )),
        (state, _) => Err(Blocked::Pending(state)),
    }
}

/// A rollout is complete only when its post-rollout receipt is verified for a generation the pre-rollout receipt
/// did not already name.
pub fn completes(
    pre: &VerifiedFacts,
    post: Option<&ArchiveReceipt>,
    expected: Expected<'_>,
) -> Result<(), Blocked> {
    let post = verified(post, expected)?;
    if post.generation_id == pre.generation_id || post.inventory_sha256 == pre.inventory_sha256 {
        return Err(Blocked::SameGeneration);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(generation: u128) -> VerifiedFacts {
        VerifiedFacts {
            generation_id: Uuid::from_u128(generation),
            inventory_sha256: format!("{generation:064x}"),
            navigator_cutoff_at: Utc::now(),
            forgejo_cutoff_at: Utc::now(),
            verified_at: Utc::now(),
            objects: 2100,
            tables: 525,
            rows: 345_049,
            verification_scope: VerificationScope::SealedLocal,
        }
    }

    fn receipt(phase: Phase, state: State, verified: Option<VerifiedFacts>) -> ArchiveReceipt {
        ArchiveReceipt {
            environment: "production".into(),
            release: "26.12.9".into(),
            rollout_id: "navigator-fleet-26.12.9".into(),
            phase,
            attempt: 1,
            state,
            requested_at: Utc::now(),
            verified,
            failure: (state == State::Failed).then(|| "capture_failed".into()),
        }
    }

    fn expected(phase: Phase) -> Expected<'static> {
        Expected {
            environment: "production",
            release: "26.12.9",
            rollout_id: "navigator-fleet-26.12.9",
            phase,
        }
    }

    #[test]
    fn only_a_verified_receipt_for_the_exact_rollout_opens_the_gate() {
        let pre = receipt(Phase::Pre, State::Verified, Some(facts(1)));
        assert_eq!(
            verified(Some(&pre), expected(Phase::Pre)).map(|facts| facts.generation_id),
            Ok(Uuid::from_u128(1))
        );
        assert_eq!(verified(None, expected(Phase::Pre)), Err(Blocked::Missing));
        for state in [State::Pending, State::Capturing] {
            assert_eq!(
                verified(
                    Some(&receipt(Phase::Pre, state, None)),
                    expected(Phase::Pre)
                ),
                Err(Blocked::Pending(state))
            );
        }
        assert_eq!(
            verified(
                Some(&receipt(Phase::Pre, State::Failed, None)),
                expected(Phase::Pre)
            ),
            Err(Blocked::Failed("capture_failed".into()))
        );
        assert_eq!(
            verified(Some(&pre), expected(Phase::Post)),
            Err(Blocked::Mismatched("phase"))
        );
        let mut other = pre.clone();
        other.rollout_id = "navigator-fleet-26.12.8".into();
        assert_eq!(
            verified(Some(&other), expected(Phase::Pre)),
            Err(Blocked::Mismatched("rollout"))
        );
        let mut staging = pre;
        staging.environment = "staging".into();
        assert_eq!(
            verified(Some(&staging), expected(Phase::Pre)),
            Err(Blocked::Mismatched("environment"))
        );
    }

    #[test]
    fn completion_requires_a_distinct_verified_post_generation() {
        let pre = facts(1);
        assert_eq!(
            completes(&pre, None, expected(Phase::Post)),
            Err(Blocked::Missing)
        );
        let same = receipt(Phase::Post, State::Verified, Some(facts(1)));
        assert_eq!(
            completes(&pre, Some(&same), expected(Phase::Post)),
            Err(Blocked::SameGeneration)
        );
        let distinct = receipt(Phase::Post, State::Verified, Some(facts(2)));
        assert_eq!(
            completes(&pre, Some(&distinct), expected(Phase::Post)),
            Ok(())
        );
    }

    #[test]
    fn rollout_ids_and_releases_are_narrow_identifiers() {
        assert!(valid_rollout_id("navigator-fleet-26.12.9"));
        for bad in [
            "",
            "ab",
            "-leading",
            "Upper",
            "has space",
            "slash/es",
            &"a".repeat(97),
        ] {
            assert!(!valid_rollout_id(bad), "{bad}");
        }
        for good in ["26.12.9", "26.12.9-rc.1", "27.1.10"] {
            assert!(valid_release(good), "{good}");
        }
        for bad in [
            "26.12",
            "v26.12.9",
            "26.12.9-rc.",
            "26.12.9-beta.1",
            "26.x.9",
        ] {
            assert!(!valid_release(bad), "{bad}");
        }
    }
    #[test]
    fn every_block_reads_as_an_operator_sentence_and_spellings_round_trip() {
        let verified_without_record = receipt(Phase::Post, State::Verified, None);
        let blocked = verified(Some(&verified_without_record), expected(Phase::Post)).unwrap_err();
        assert_eq!(blocked, Blocked::Mismatched("verification record"));
        let sentences = [
            (Blocked::Missing, "no archive receipt was found"),
            (
                Blocked::Pending(State::Capturing),
                "the archive receipt is capturing",
            ),
            (
                Blocked::Failed("capture_failed".into()),
                "archive verification failed (capture_failed)",
            ),
            (
                blocked,
                "the archive receipt names a different verification record",
            ),
            (Blocked::SameGeneration, "names the pre-rollout generation"),
        ];
        for (blocked, sentence) in sentences {
            assert!(blocked.to_string().contains(sentence), "{blocked}");
        }
        for phase in [Phase::Pre, Phase::Post, Phase::Scheduled] {
            assert_eq!(Phase::parse(phase.as_str()), Some(phase));
        }
        for state in [
            State::Pending,
            State::Capturing,
            State::Verified,
            State::Failed,
        ] {
            assert_eq!(State::parse(state.as_str()), Some(state));
        }
        for scope in [
            VerificationScope::SealedLocal,
            VerificationScope::SealedObjectStore,
            VerificationScope::Offsite,
        ] {
            assert_eq!(VerificationScope::parse(scope.as_str()), Some(scope));
        }
        assert_eq!(Phase::parse("during"), None);
        assert_eq!(State::parse("lost"), None);
        assert_eq!(VerificationScope::parse("tape"), None);
    }

    #[test]
    fn a_failure_without_a_recorded_reason_is_still_a_failure() {
        let mut failed = receipt(Phase::Post, State::Failed, None);
        failed.failure = None;
        assert_eq!(
            verified(Some(&failed), expected(Phase::Post)).unwrap_err(),
            Blocked::Failed("unspecified".into())
        );
    }
}
