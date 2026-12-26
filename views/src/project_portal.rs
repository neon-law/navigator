//! The Project's client link on a host that can serve its Brand.

use serde::{Deserialize, Serialize};
use url::Url;

use crate::brand;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostGap {
    NoServingHost,
    WrongBrandHost,
}

impl HostGap {
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::NoServingHost => "The Project Brand has no registered serving host here.",
            Self::WrongBrandHost => "The portal host does not serve the Project Brand here.",
        }
    }
}

/// A lawyer's read of the client link and sign-in address.
#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Link {
    pub project_code: String,
    pub brand: String,
    pub portal_url: Option<String>,
    pub host_gap: Option<HostGap>,
    pub sign_in_email: Option<String>,
    pub placeholder_address: bool,
}

/// The conditions that keep the client Matter Page from being ready.
#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadinessGap {
    NoServingHost,
    WrongBrandHost,
    NoClientDri,
    PlaceholderAddress,
    ClientPageUnavailable,
    SignedEngagementLetterNotVisible,
    NoPrivateSlackChannel,
}

impl ReadinessGap {
    #[must_use]
    pub const fn description(&self) -> &'static str {
        match self {
            Self::NoServingHost => HostGap::NoServingHost.description(),
            Self::WrongBrandHost => HostGap::WrongBrandHost.description(),
            Self::NoClientDri => "No client DRI is designated.",
            Self::PlaceholderAddress => "The client DRI has a placeholder sign-in address.",
            Self::ClientPageUnavailable => "The client DRI cannot open the Project as a client.",
            Self::SignedEngagementLetterNotVisible => {
                "No signed engagement letter is visible to the client DRI."
            }
            Self::NoPrivateSlackChannel => {
                "No private Slack channel is recorded for the client-open notice."
            }
        }
    }
}

impl From<HostGap> for ReadinessGap {
    fn from(gap: HostGap) -> Self {
        match gap {
            HostGap::NoServingHost => Self::NoServingHost,
            HostGap::WrongBrandHost => Self::WrongBrandHost,
        }
    }
}

/// Evidence read through the client DRI's portal lens.
#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[allow(clippy::struct_excessive_bools)] // Each flag reports a separate portal check.
pub struct Readiness {
    #[serde(flatten)]
    pub link: Link,
    pub client_dri_present: bool,
    pub page_renders: bool,
    pub signed_engagement_letter_visible: bool,
    pub visible_answers: usize,
    pub private_slack_channel_recorded: bool,
    pub ready: bool,
    pub reasons: Vec<ReadinessGap>,
}

impl Link {
    #[must_use]
    pub fn for_project(
        code: &str,
        brand: &str,
        base: &str,
        sign_in_email: Option<String>,
        placeholder_address: bool,
    ) -> Self {
        let destination = destination(brand, code, base);
        let host_gap = destination.as_ref().err().copied();
        Self {
            project_code: code.to_owned(),
            brand: brand.to_owned(),
            portal_url: destination.ok(),
            host_gap,
            sign_in_email,
            placeholder_address,
        }
    }
}

fn destination(key: &str, code: &str, base: &str) -> Result<String, HostGap> {
    let origin = brand::project_origin(key, base).ok_or(HostGap::NoServingHost)?;
    verify_origin(key, base, &origin)?;
    Ok(format!("{origin}/portal/projects/{code}"))
}

fn verify_origin(key: &str, base: &str, origin: &str) -> Result<(), HostGap> {
    let target = Url::parse(origin).map_err(|_| HostGap::NoServingHost)?;
    if let Some(host) = target
        .host_str()
        .filter(|host| !matches!(*host, "localhost" | "127.0.0.1" | "[::1]"))
    {
        let source = Url::parse(base).map_err(|_| HostGap::NoServingHost)?;
        if brand::admitted_brand_key(host).map(brand::BrandKey::as_str) != Some(key)
            || source.host_str().and_then(model::brand_hosts::staging)
                != model::brand_hosts::staging(host)
        {
            return Err(HostGap::WrongBrandHost);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{destination, verify_origin, HostGap};
    use crate::brand::BrandKey;

    #[test]
    fn a_link_names_only_the_projects_brand_on_the_same_deployment() {
        let origin = BrandKey::GuiebShook.public_home_href();
        for brand in [BrandKey::GuiebShook, BrandKey::Daybridge] {
            assert_eq!(
                destination(brand.as_str(), "sample", &origin),
                Ok(format!(
                    "{}/portal/projects/sample",
                    brand.public_home_href()
                ))
            );
        }
        assert_eq!(
            destination(BrandKey::Neon.as_str(), "sample", &origin),
            Err(HostGap::WrongBrandHost)
        );
        assert_eq!(
            destination("unknown", "sample", &origin),
            Err(HostGap::NoServingHost)
        );
    }

    #[test]
    fn a_registered_local_origin_can_serve_its_brand_on_another_port() {
        assert_eq!(
            verify_origin(
                BrandKey::Vesta.as_str(),
                "http://localhost:20300",
                "http://localhost:20301",
            ),
            Ok(())
        );
    }
}
