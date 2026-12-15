//! An instant as a `<time data-local>` element. The server labels it in UTC
//! ("Nov 6, 2026, 22:29 UTC"); `navigator-redesign.js` relabels it in the
//! reader's own time zone, so a page without the script still reads true.

use dioxus::prelude::*;

/// An RFC 3339 instant labelled in UTC. A value that does not parse is shown
/// as stored rather than dropped.
#[must_use]
pub fn utc_label(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at).map_or_else(
        |_| at.to_string(),
        |at| {
            at.with_timezone(&chrono::Utc)
                .format("%b %-d, %Y, %H:%M UTC")
                .to_string()
        },
    )
}

/// `at` (RFC 3339) as `<time datetime="{at}" data-local>`, shown in the reader's local time.
#[component]
pub fn LocalTime(at: String) -> Element {
    let label = utc_label(&at);
    rsx! {
        time { datetime: "{at}", "data-local": true, "{label}" }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_an_offset_instant_in_utc_until_the_reader_relabels_it() {
        assert_eq!(
            utc_label("2026-11-06T14:29:11-08:00"),
            "Nov 6, 2026, 22:29 UTC"
        );
        assert_eq!(utc_label("not a time"), "not a time");
    }
}
