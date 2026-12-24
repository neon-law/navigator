//! Public hosted Brand domains and their release tier.

pub const NEON: (&str, &str) = ("neonlaw.com", "www.neonlaw.com");
pub const GUIEB_SHOOK: (&str, &str) = ("guiebshook.com", "www.guiebshook.com");
pub const DELETE_YOUR_DATA: (&str, &str) = ("deleteyourdata.com", "www.deleteyourdata.com");
pub const DELETE_YOUR_DEBT: (&str, &str) = ("deleteyourdebt.com", "www.deleteyourdebt.com");
pub const VESTA: (&str, &str) = ("vestaestateplanning.com", "www.vestaestateplanning.com");
pub const ABHAYA: (&str, &str) = ("abhayaimmigration.com", "www.abhayaimmigration.com");
pub const DAYBRIDGE: (&str, &str) = ("daybridgedivorce.com", "www.daybridgedivorce.com");
pub const SIGNALS: (&str, &str) = ("signals.law", "www.signals.law");
pub const CINCH: (&str, &str) = ("cinchcompliance.com", "www.cinchcompliance.com");

/// Whether a registered apex or serving host belongs to staging. Custom and
/// local deployments have no compiled host tier.
#[must_use]
pub fn staging(host: &str) -> Option<bool> {
    let matches = |(apex, www): (&str, &str)| {
        host.eq_ignore_ascii_case(apex) || host.eq_ignore_ascii_case(www)
    };
    if matches(NEON) {
        Some(true)
    } else if [
        GUIEB_SHOOK,
        DELETE_YOUR_DATA,
        DELETE_YOUR_DEBT,
        VESTA,
        ABHAYA,
        DAYBRIDGE,
        CINCH,
        SIGNALS,
    ]
    .into_iter()
    .any(matches)
    {
        Some(false)
    } else {
        None
    }
}
