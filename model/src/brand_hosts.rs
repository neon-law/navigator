//! Public hosted Brand domains and their release tier.

/// Navigator itself: the base Brand, on the staging tier beside Neon Law.
pub const NAVIGATOR: (&str, &str) = ("navigator.law", "www.navigator.law");
pub const NEON: (&str, &str) = ("neonlaw.com", "www.neonlaw.com");
pub const GUIEB_SHOOK: (&str, &str) = ("guiebshook.com", "www.guiebshook.com");
pub const DELETE_YOUR_DATA: (&str, &str) = ("deleteyourdata.com", "www.deleteyourdata.com");
pub const DELETE_YOUR_DEBT: (&str, &str) = ("deleteyourdebt.com", "www.deleteyourdebt.com");
pub const VESTA: (&str, &str) = ("vestaestateplanning.com", "www.vestaestateplanning.com");
pub const ABHAYA: (&str, &str) = ("abhayaimmigration.com", "www.abhayaimmigration.com");
pub const DAYBRIDGE: (&str, &str) = ("daybridgedivorce.com", "www.daybridgedivorce.com");
pub const SIGNALS: (&str, &str) = ("signals.law", "www.signals.law");
pub const CINCH: (&str, &str) = ("cinchcompliance.com", "www.cinchcompliance.com");

/// The only registered hosts that may serve the workspace (`/app`): staging's
/// two, whichever its deployment names as its public host, and production's.
pub const APP: [&str; 3] = [NAVIGATOR.1, NEON.1, GUIEB_SHOOK.1];

/// Whether `host` is a registered Brand address outside [`APP`]. A custom or
/// local host is neither.
#[must_use]
pub fn refuses_app(host: &str) -> bool {
    staging(host).is_some() && !APP.iter().any(|app| host.eq_ignore_ascii_case(app))
}

/// Whether a registered apex or serving host belongs to staging. Custom and
/// local deployments have no compiled host tier.
#[must_use]
pub fn staging(host: &str) -> Option<bool> {
    let matches = |(apex, www): (&str, &str)| {
        host.eq_ignore_ascii_case(apex) || host.eq_ignore_ascii_case(www)
    };
    if matches(NAVIGATOR) || matches(NEON) {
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
