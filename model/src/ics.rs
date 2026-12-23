//! Reading iCalendar (RFC 5545) content: folded lines, properties, and event
//! times. The CLI compares invitation evidence with it, and the matter
//! Timeline reads the Project Calendar's backed-up events through
//! [`events`].

use std::collections::BTreeSet;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone};
use serde::Serialize;

/// One `DTSTART`, `DTEND`, or `RECURRENCE-ID` value with its `TZID`, as written.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct IcsTime {
    pub raw: String,
    pub timezone: Option<String>,
}

impl IcsTime {
    /// A property value and the `TZID` among its parameters.
    #[must_use]
    pub fn new(parameters: &str, value: &str) -> Self {
        Self {
            raw: value.to_owned(),
            timezone: parameters.split(';').find_map(|parameter| {
                let (key, zone) = parameter.split_once('=')?;
                key.eq_ignore_ascii_case("TZID")
                    .then(|| zone.trim_matches('"').to_owned())
            }),
        }
    }

    /// The instant: UTC, a named zone, or midnight UTC for an all-day date. `None` for a floating time or an unknown
    /// zone.
    #[must_use]
    pub fn instant(&self) -> Option<DateTime<FixedOffset>> {
        if let Some(raw) = self.raw.strip_suffix('Z') {
            return Some(
                NaiveDateTime::parse_from_str(raw, "%Y%m%dT%H%M%S")
                    .ok()?
                    .and_utc()
                    .fixed_offset(),
            );
        }
        if let Some(day) = self.date() {
            return Some(day.and_hms_opt(0, 0, 0)?.and_utc().fixed_offset());
        }
        let zone: chrono_tz::Tz = self.timezone.as_deref()?.parse().ok()?;
        let local = NaiveDateTime::parse_from_str(&self.raw, "%Y%m%dT%H%M%S").ok()?;
        zone.from_local_datetime(&local)
            .single()
            .map(|value| value.fixed_offset())
    }

    /// The all-day date, when the value is one.
    #[must_use]
    pub fn date(&self) -> Option<NaiveDate> {
        NaiveDate::parse_from_str(&self.raw, "%Y%m%d").ok()
    }

    /// A comparable identity: the date, the UTC instant, or the value as written.
    #[must_use]
    pub fn key(&self) -> String {
        if let Some(date) = self.date() {
            return date.to_string();
        }
        self.instant().map_or_else(
            || {
                format!(
                    "{}:{}",
                    self.timezone.as_deref().unwrap_or_default(),
                    self.raw
                )
            },
            |instant| instant.to_utc().to_rfc3339(),
        )
    }
}

/// A content line split into its name, its parameters, and its value. A colon inside a quoted parameter is not the
/// separator.
#[must_use]
pub fn property(line: &str) -> Option<(&str, &str, &str)> {
    let mut quoted = false;
    let (index, _) = line.char_indices().find(|&(_, character)| {
        if character == '"' {
            quoted = !quoted;
        }
        character == ':' && !quoted
    })?;
    let (name, parameters) = line[..index]
        .split_once(';')
        .unwrap_or((&line[..index], ""));
    Some((name, parameters, &line[index + 1..]))
}

/// The content lines with folded continuations joined. `None` when the content opens with a continuation.
#[must_use]
pub fn unfold(raw: &str) -> Option<Vec<String>> {
    let mut lines: Vec<String> = Vec::new();
    for line in raw.lines() {
        if let Some(suffix) = line.strip_prefix([' ', '\t']) {
            lines.last_mut()?.push_str(suffix);
        } else {
            lines.push(line.into());
        }
    }
    Some(lines)
}

/// The `mailto:` address of an `ATTENDEE` or `ORGANIZER` value, lowercased.
#[must_use]
pub fn mailbox(value: &str) -> Option<String> {
    let (scheme, email) = value.split_once(':')?;
    scheme
        .eq_ignore_ascii_case("mailto")
        .then(|| email.trim().to_ascii_lowercase())
}

/// One `VEVENT` as the Timeline shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IcsEvent {
    pub uid: String,
    pub summary: String,
    pub start: Option<IcsTime>,
    pub cancelled: bool,
    /// Every attendee and the organizer, lowercased.
    pub participants: BTreeSet<String>,
}

/// A `TEXT` value with its escapes undone.
fn text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(character) = chars.next() {
        if character == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push(' '),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(character);
        }
    }
    out
}

/// The events in one iCalendar resource, leniently: an event without a UID, or content that is not iCalendar,
/// yields nothing rather than an error.
#[must_use]
pub fn events(raw: &str) -> Vec<IcsEvent> {
    let mut found = Vec::new();
    let mut current: Option<IcsEvent> = None;
    for line in unfold(raw).unwrap_or_default() {
        let Some((name, parameters, value)) = property(&line) else {
            continue;
        };
        match (name.to_ascii_uppercase().as_str(), current.as_mut()) {
            ("BEGIN", _) if value.eq_ignore_ascii_case("VEVENT") => {
                current = Some(IcsEvent::default());
            }
            ("END", Some(_)) if value.eq_ignore_ascii_case("VEVENT") => {
                found.extend(current.take().filter(|event| !event.uid.is_empty()));
            }
            ("UID", Some(event)) => value.clone_into(&mut event.uid),
            ("SUMMARY", Some(event)) => event.summary = text(value),
            ("DTSTART", Some(event)) => event.start = Some(IcsTime::new(parameters, value)),
            ("STATUS", Some(event)) => event.cancelled |= value.eq_ignore_ascii_case("CANCELLED"),
            ("ATTENDEE" | "ORGANIZER", Some(event)) => event.participants.extend(mailbox(value)),
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{events, IcsTime};

    #[test]
    fn events_read_title_start_status_and_invitees_from_folded_content() {
        let raw = "BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:America/Los_Angeles\r\nEND:VTIMEZONE\r\n\
            BEGIN:VEVENT\r\nUID:abc@example.test\r\nSUMMARY:sample-litigation: Settlement\\, call with\r\n  client\r\n\
            DTSTART;TZID=America/Los_Angeles:20261212T100000\r\n\
            ORGANIZER:mailto:Owner@Example.test\r\nATTENDEE;CN=\"Client: Pat\";PARTSTAT=ACCEPTED:mailto:PAT@example.test\r\n\
            END:VEVENT\r\nBEGIN:VEVENT\r\nUID:gone\r\nDTSTART;VALUE=DATE:20261213\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nSUMMARY:no uid\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let found = events(raw);
        assert_eq!(found.len(), 2, "an event without a UID is skipped");
        assert_eq!(
            found[0].summary,
            "sample-litigation: Settlement, call with client"
        );
        assert_eq!(
            found[0]
                .start
                .as_ref()
                .and_then(IcsTime::instant)
                .map(|at| at.to_utc().to_rfc3339()),
            Some("2026-12-12T18:00:00+00:00".to_owned())
        );
        assert!(found[0].participants.contains("pat@example.test"));
        assert!(found[0].participants.contains("owner@example.test"));
        assert!(found[1].cancelled);
        assert!(events("not a calendar").is_empty());
    }

    #[test]
    fn an_escaped_line_break_in_a_title_becomes_a_space() {
        let raw = "BEGIN:VEVENT\r\nUID:a\r\nSUMMARY:Hearing\\nDepartment A\\\r\nEND:VEVENT\r\n";
        assert_eq!(events(raw)[0].summary, "Hearing Department A");
    }
}
