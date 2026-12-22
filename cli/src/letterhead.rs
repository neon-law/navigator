//! Which Brand a Project's letter goes out under (LAW-265, LAW-266).
//!
//! `project.host` in `navigator.yaml` selects the Brand from the compiled
//! registry ([`views::brand::registered_brand_key`], or the Brand's apex).
//! An optional `project.brand` must agree on a practice Brand host. The
//! general Neon host uses the Project's explicit Brand for legal artifacts.
//!
//! A Brand the registry does not know is a refusal naming the key or host,
//! never the default letterhead: a letter on the wrong Brand's letterhead
//! tells its reader the wrong firm wrote it.

use std::fmt;

use views::brand::{brand_key_for_apex, registered_brand_key, BrandKey, DEFAULT_BRANDING};

/// Why a Project's letter has no letterhead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LetterheadError {
    /// `project.brand` names no compiled Brand.
    UnknownBrand(String),
    /// `project.host` maps to no compiled Brand.
    UnknownHost(String),
    /// `navigator.yaml` has no host to select the Brand.
    Undeclared,
    /// The compiled Brand's host cannot name a mailbox domain.
    InvalidBrandHost(BrandKey),
    /// The deployment's letterhead store could not answer.
    Store(String),
}

impl fmt::Display for LetterheadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownBrand(key) => write!(
                f,
                "navigator.yaml declares `project.brand: {key}`, which names no Brand with a \
                 letterhead; correct the key before rendering a letter"
            ),
            Self::UnknownHost(host) => write!(
                f,
                "navigator.yaml's `project.host: {host}` maps to no Brand, so the letter has no \
                 letterhead; correct the host before rendering a letter"
            ),
            Self::Undeclared => write!(
                f,
                "navigator.yaml requires `project.host` to select the letterhead Brand"
            ),
            Self::InvalidBrandHost(key) => write!(
                f,
                "Brand `{}` has no host a letterhead mailbox can be built on",
                key.as_str()
            ),
            Self::Store(error) => {
                write!(f, "the deployment's letterhead store failed: {error}")
            }
        }
    }
}

impl std::error::Error for LetterheadError {}

/// The Brand a Project's legal artifacts wear on its host.
///
/// # Errors
/// [`LetterheadError`] naming the key or host that resolves to no Brand.
pub fn resolve_brand(brand: Option<&str>, host: Option<&str>) -> Result<BrandKey, LetterheadError> {
    fn declared(value: Option<&str>) -> Option<&str> {
        value.map(str::trim).filter(|v| !v.is_empty())
    }
    let asserted = declared(brand)
        .map(|key| {
            BrandKey::parse(key).ok_or_else(|| LetterheadError::UnknownBrand(key.to_string()))
        })
        .transpose()?;
    let host = declared(host).ok_or(LetterheadError::Undeclared)?;
    let resolved = registered_brand_key(host)
        .or_else(|| brand_key_for_apex(host))
        .ok_or_else(|| LetterheadError::UnknownHost(host.to_string()))?;
    Ok(asserted.unwrap_or(resolved))
}

/// The Firm's office a notation for one jurisdiction is filled from
/// (LAW-329): the Brand's office in that state, else its default office.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmOffice {
    /// The Firm's legal name, as `{{firm.legal_name}}` prints it.
    pub legal_entity: String,
    /// The state the office is published under (`Washington`).
    pub state: String,
    /// The address as an envelope carries it, one line each.
    pub address: Vec<String>,
    pub phone: String,
    pub email: String,
    /// The Firm has no office in the jurisdiction asked for; this is its
    /// default office standing in, which a caller must say aloud.
    pub fallback: bool,
}

/// The office of the Brand a Project declares, for `jurisdiction` (a
/// two-letter code; blank asks for the default office). `None` when the
/// Brand publishes no office.
///
/// # Errors
/// [`LetterheadError`] when the host has no Brand or the declaration contradicts it.
pub fn office_for_project(
    brand: Option<&str>,
    host: Option<&str>,
    jurisdiction: &str,
) -> Result<Option<FirmOffice>, LetterheadError> {
    Ok(office_for_brand(resolve_brand(brand, host)?, jurisdiction))
}

/// [`office_for_project`] for a known Brand.
#[must_use]
pub fn office_for_brand(key: BrandKey, jurisdiction: &str) -> Option<FirmOffice> {
    let branding = key.resolve_branding(&DEFAULT_BRANDING);
    branding.office_for(jurisdiction).map(|choice| FirmOffice {
        legal_entity: branding.firm.legal_entity.to_string(),
        state: choice.office.state.to_string(),
        address: choice.office.address_lines(),
        phone: branding.published_phone().to_string(),
        email: branding.firm_email.to_string(),
        fallback: choice.fallback,
    })
}

/// Print the Firm's office serving `jurisdiction` on any Brand's letterhead.
pub fn address_office(letterhead: &mut pdf::Letterhead, key: BrandKey, jurisdiction: &str) {
    if let Some(office) = office_for_brand(key, jurisdiction) {
        letterhead.postal_address = office.address.join("\n");
    }
}

#[cfg(test)]
mod tests {
    use super::{address_office, resolve_brand, LetterheadError};
    use views::brand::BrandKey;

    #[test]
    fn the_project_brand_wins_on_any_firm_host_and_the_host_fills_an_absent_one() {
        let declared = BrandKey::Daybridge;
        for host in [BrandKey::Neon, BrandKey::GuiebShook]
            .iter()
            .flat_map(|key| key.hosts().iter().copied().chain(key.apex()))
        {
            assert_eq!(
                resolve_brand(Some(declared.as_str()), Some(host)),
                Ok(declared)
            );
        }
        assert_eq!(
            resolve_brand(None, BrandKey::Vesta.apex()),
            Ok(BrandKey::Vesta)
        );
    }

    #[test]
    fn a_declared_brand_requires_a_known_host() {
        let brand = Some(BrandKey::Neon.as_str());
        assert_eq!(resolve_brand(brand, None), Err(LetterheadError::Undeclared));
        assert_eq!(
            resolve_brand(brand, Some("unknown.example.test")),
            Err(LetterheadError::UnknownHost("unknown.example.test".into()))
        );
    }

    #[test]
    fn a_matching_declaration_asserts_the_hosts_brand() {
        for key in BrandKey::ALL.iter().copied() {
            assert_eq!(
                resolve_brand(Some(key.as_str()), Some(key.hosts()[0])),
                Ok(key)
            );
        }
    }

    #[test]
    fn a_firm_office_selector_prints_that_office_on_any_brand() {
        for key in BrandKey::ALL.iter().copied() {
            let mut letterhead = pdf::Letterhead::default();
            address_office(&mut letterhead, key, "NV");
            assert!(
                letterhead.postal_address.contains("NV"),
                "{key:?}: {}",
                letterhead.postal_address
            );
            address_office(&mut letterhead, key, "WA");
            assert!(
                letterhead.postal_address.contains("WA"),
                "{key:?}: {}",
                letterhead.postal_address
            );
        }
    }

    #[test]
    fn each_refusal_names_what_to_correct_in_the_manifest() {
        let key = BrandKey::ALL[0];
        for (error, expected) in [
            (
                LetterheadError::UnknownBrand("ghost".into()),
                "`project.brand: ghost`",
            ),
            (
                LetterheadError::UnknownHost("ghost.example".into()),
                "`project.host: ghost.example`",
            ),
            (LetterheadError::Undeclared, "requires `project.host`"),
            (LetterheadError::InvalidBrandHost(key), key.as_str()),
        ] {
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[test]
    fn every_registered_host_and_apex_resolves_to_its_brand() {
        for key in BrandKey::ALL.iter().copied() {
            for host in key.hosts() {
                assert_eq!(resolve_brand(None, Some(host)), Ok(key), "{host}");
                assert_eq!(
                    resolve_brand(None, Some(&host.to_uppercase())),
                    Ok(key),
                    "{host}"
                );
            }
            if let Some(apex) = key.apex() {
                assert_eq!(resolve_brand(None, Some(apex)), Ok(key), "{apex}");
            }
        }
    }

    #[test]
    fn a_store_failure_carries_the_reason_the_store_gave() {
        let error = LetterheadError::Store("no answer".to_owned());
        let expected = "the deployment's letterhead store failed: no answer";
        assert_eq!(error.to_string(), expected);
    }
}
