//! Court profiles: a county filing skill's paper checklist as data
//! (`courts.yaml`), applied by `navigator project packet check`.

use anyhow::{anyhow, Result};
use serde::Deserialize;

const COURTS: &str = include_str!("courts.yaml");

/// What a court requires of each filed paper.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)] // each is one line of a Clerk's checklist
pub struct Profile {
    pub key: String,
    pub name: String,
    /// The skill whose survey the profile encodes.
    #[serde(default)]
    pub source: Option<String>,
    /// The law the declaration of service is made under: `the State of
    /// Washington`.
    pub jurisdiction: String,
    pub signature: Signature,
    /// The total page count stands in the upper-left corner of page 1.
    #[serde(default)]
    pub page_count_corner: bool,
    /// No colour: the Clerk rejects a colour filing.
    #[serde(default)]
    pub black_and_white: bool,
    /// The least resolution of a scanned image, in dots per inch.
    #[serde(default)]
    pub min_dpi: Option<u32>,
    /// A file holds one paper: no second caption after page 1.
    #[serde(default)]
    pub one_document_per_file: bool,
    /// A filed order says PROPOSED in its caption and its footer.
    #[serde(default)]
    pub proposed_order_labels: bool,
}

/// How a paper that is not an order is signed.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Signature {
    /// An `/s/ Name` or `s/ Name` electronic signature.
    Typed,
    /// GR 30: `s/ Name` and the signer's WSBA number.
    Gr30,
}

impl Profile {
    /// Every profile, in `courts.yaml` order.
    #[must_use]
    pub fn all() -> Vec<Self> {
        serde_yaml::from_str(COURTS).expect("courts.yaml is valid")
    }

    /// The profile `key` names, `generic` for none.
    pub fn named(key: Option<&str>) -> Result<Self> {
        let key = key.map_or("generic", str::trim);
        let all = Self::all();
        let keys: Vec<String> = all.iter().map(|profile| profile.key.clone()).collect();
        all.into_iter()
            .find(|profile| profile.key == key)
            .ok_or_else(|| {
                anyhow!(
                    "no court profile `{key}`; the profiles are {}",
                    keys.join(", ")
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_profile_parses_and_its_source_skill_exists() {
        let all = Profile::all();
        assert_eq!(all[0].key, "generic");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for profile in &all {
            if let Some(source) = &profile.source {
                assert!(root.join(source).is_file(), "{source}");
            }
        }
        assert_eq!(Profile::named(None).unwrap().key, "generic");
        assert!(
            Profile::named(Some("wa-clark-superior"))
                .unwrap()
                .black_and_white
        );
        assert!(Profile::named(Some("nowhere")).is_err());
    }
}
