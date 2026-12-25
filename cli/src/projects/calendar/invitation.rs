//! Compare locally supplied invitation evidence with the Project lawyer's signed-in agenda.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{ensure, Context, Result};
use chrono::{TimeDelta, Utc};
use model::ics::{property, unfold, IcsTime};
use serde::Serialize;
use serde_json::{json, Value};

const MAX_SOURCE_BYTES: u64 = 16 << 20;

/// Whether an iCalendar time is the one a Google event resource's `start` or `end` records.
fn matches(time: &IcsTime, observed: &Value) -> bool {
    if let Some(day) = time.date() {
        return observed["date"]
            .as_str()
            .and_then(|value| value.parse().ok())
            == Some(day);
    }
    let instant = observed["dateTime"]
        .as_str()
        .and_then(|value| value.parse().ok());
    time.instant()
        .is_some_and(|expected| Some(expected) == instant)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
struct Invitation {
    uid: String,
    #[serde(skip)]
    project_hint: Option<String>,
    recurrence_id: Option<IcsTime>,
    start: Option<IcsTime>,
    end: Option<IcsTime>,
    sequence: u32,
    stamp: Option<String>,
    cancelled: bool,
    participants: BTreeSet<String>,
    reminder_minutes: BTreeSet<u32>,
    reminder_unresolved: bool,
}

fn alarm_minutes(value: &str) -> Option<u32> {
    let mut digits = String::new();
    let mut minutes: u32 = 0;
    for character in value.strip_prefix("-P")?.chars() {
        if character.is_ascii_digit() {
            digits.push(character);
        } else if character != 'T' {
            let quantity: u32 = digits.parse().ok()?;
            digits.clear();
            let multiplier = match character {
                'W' => 7 * 24 * 60,
                'D' => 24 * 60,
                'H' => 60,
                'M' => 1,
                _ => return None,
            };
            minutes = minutes.checked_add(quantity.checked_mul(multiplier)?)?;
        }
    }
    (digits.is_empty() && minutes > 0).then_some(minutes)
}

fn apply_property(event: &mut Invitation, name: &str, parameters: &str, value: &str) -> Result<()> {
    let time = || IcsTime::new(parameters, value);
    match name.to_ascii_uppercase().as_str() {
        "UID" => value.clone_into(&mut event.uid),
        "SUMMARY" => {
            event.project_hint = value
                .split_once(':')
                .map(|(prefix, _)| prefix.trim())
                .filter(|prefix| model::projects::is_valid_code(prefix))
                .map(str::to_owned);
        }
        "DTSTART" => event.start = Some(time()),
        "DTEND" => event.end = Some(time()),
        "RECURRENCE-ID" => event.recurrence_id = Some(time()),
        "SEQUENCE" => event.sequence = value.parse().context("invalid invitation sequence")?,
        "DTSTAMP" => event.stamp = Some(value.to_owned()),
        "STATUS" => event.cancelled |= value.eq_ignore_ascii_case("CANCELLED"),
        "ATTENDEE" | "ORGANIZER" => event.participants.extend(model::ics::mailbox(value)),
        "TRIGGER" => match alarm_minutes(value) {
            Some(minutes) if !parameters.to_ascii_uppercase().contains("RELATED=END") => {
                event.reminder_minutes.insert(minutes);
            }
            _ => event.reminder_unresolved = true,
        },
        _ => {}
    }
    Ok(())
}

fn read_ics(raw: &[u8]) -> Result<Vec<Invitation>> {
    let raw = std::str::from_utf8(raw).context("calendar content is not UTF-8")?;
    let lines = unfold(raw).context("unexpected first folded calendar line")?;
    let mut invitations = Vec::new();
    let mut current = None;
    let mut cancellation = false;
    for line in &lines {
        let Some((name, parameters, value)) = property(line) else {
            continue;
        };
        match (
            name.to_ascii_uppercase().as_str(),
            value.to_ascii_uppercase().as_str(),
        ) {
            ("BEGIN", "VCALENDAR") => cancellation = false,
            ("METHOD", "CANCEL") => cancellation = true,
            ("BEGIN", "VEVENT") => {
                current = Some(Invitation {
                    cancelled: cancellation,
                    ..Invitation::default()
                });
            }
            ("END", "VEVENT") => {
                let event: Invitation = current.take().context("VEVENT ended before it started")?;
                ensure!(!event.uid.is_empty(), "VEVENT has no UID");
                invitations.push(event);
            }
            _ => {
                if let Some(event) = current.as_mut() {
                    apply_property(event, name, parameters, value)?;
                }
            }
        }
    }
    ensure!(current.is_none(), "unterminated VEVENT");
    Ok(invitations)
}

fn read_source(path: &Path) -> Result<Vec<Invitation>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_SOURCE_BYTES,
        "invitation file exceeds 16 MiB"
    );
    if path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ics"))
    {
        return read_ics(&bytes);
    }
    let mail = mail_parser::MessageParser::default()
        .parse(&bytes)
        .context("invitation source is not a parsed MIME message")?;
    let mut invitations = Vec::new();
    for part in mail.parts() {
        let calendar_type = part.content_type().is_some_and(|content| {
            content.ctype().eq_ignore_ascii_case("text")
                && content
                    .subtype()
                    .is_some_and(|value| value.eq_ignore_ascii_case("calendar"))
        });
        let calendar_attachment = part.attachment_name().is_some_and(|name| {
            Path::new(name)
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ics"))
        });
        if calendar_type || calendar_attachment {
            invitations.extend(read_ics(&part.decoded())?);
        }
    }
    Ok(invitations)
}

fn latest(events: Vec<Invitation>) -> Vec<(Invitation, bool)> {
    let mut slots = BTreeMap::<_, (Invitation, bool)>::new();
    for mut event in events {
        let key = (
            event.uid.clone(),
            event.recurrence_id.as_ref().map(IcsTime::key),
        );
        match slots.entry(key) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert((event, false));
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let (saved, ambiguous) = entry.get_mut();
                match (&event.sequence, &event.stamp).cmp(&(&saved.sequence, &saved.stamp)) {
                    std::cmp::Ordering::Greater => {
                        if event.cancelled {
                            event.start = event.start.or_else(|| saved.start.clone());
                            event
                                .participants
                                .extend(saved.participants.iter().cloned());
                        }
                        *saved = event;
                        *ambiguous = false;
                    }
                    std::cmp::Ordering::Equal if event != *saved => *ambiguous = true,
                    std::cmp::Ordering::Less if saved.cancelled => {
                        if saved.start.is_none() {
                            saved.start = event.start;
                        }
                        saved.participants.extend(event.participants);
                    }
                    _ => {}
                }
            }
        }
    }
    slots.into_values().collect()
}

impl Invitation {
    fn cancelled_without_start(&self) -> bool {
        self.cancelled && self.start.is_none() && self.recurrence_id.is_none()
    }
}

/// A whole-event cancellation without an occurrence date uses the exact UID.
fn classify_uid_cancellation(invitation: &Invitation, events: &[Value]) -> &'static str {
    if events
        .iter()
        .any(|event| event["uid"].as_str() != Some(invitation.uid.as_str()))
    {
        return "agenda_unverified";
    }
    if events.iter().any(|event| {
        event["sequence"]
            .as_u64()
            .is_some_and(|sequence| sequence > u64::from(invitation.sequence))
    }) {
        return "agenda_differs";
    }
    if events.is_empty() {
        "cancellation_absent"
    } else if events.iter().any(|event| event["status"] != "cancelled") {
        "cancellation_pending"
    } else {
        "cancellation_present"
    }
}

fn classify(invitation: &Invitation, report: &Value) -> &'static str {
    let comparison = &report["comparison"];
    if comparison["coverage"] != "verified" {
        return match comparison["coverage"].as_str() {
            Some("participant_unverified") => "participant_unverified",
            Some("project_unmatched") => "project_unmatched",
            Some("project_ambiguous") => "project_ambiguous",
            _ => "agenda_unverified",
        };
    }
    let Some(events) = comparison["events"].as_array() else {
        return "agenda_unverified";
    };
    if invitation.cancelled_without_start() {
        return classify_uid_cancellation(invitation, events);
    }
    let candidates: Vec<_> = events
        .iter()
        .filter(|event| {
            invitation.recurrence_id.as_ref().map_or_else(
                || {
                    event["original_start"].is_null()
                        || invitation
                            .start
                            .as_ref()
                            .is_some_and(|start| matches(start, &event["start"]))
                },
                |instance| matches(instance, &event["original_start"]),
            )
        })
        .collect();
    let event = match candidates.as_slice() {
        [] if invitation.cancelled => return "cancellation_absent",
        [] => return "missing_event",
        [event] => *event,
        _ => return "ambiguous_agenda_match",
    };
    if invitation.cancelled {
        return if event["status"] == "cancelled" {
            "cancellation_present"
        } else {
            "cancellation_pending"
        };
    }
    if event["status"] == "cancelled"
        || event["sequence"]
            .as_u64()
            .is_some_and(|value| value != u64::from(invitation.sequence))
        || !invitation
            .start
            .as_ref()
            .is_some_and(|start| matches(start, &event["start"]))
        || invitation
            .end
            .as_ref()
            .is_some_and(|end| !matches(end, &event["end"]))
    {
        return "agenda_differs";
    }
    let reminders = &event["reminders"];
    if invitation.reminder_unresolved
        || (reminders["useDefault"] != false && reminders["defaultResolved"] != true)
    {
        return "reminder_unverified";
    }
    let minutes: BTreeSet<_> = event["reminders"]["overrides"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            row["minutes"]
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
        })
        .collect();
    if minutes.is_empty() {
        "missing_reminder"
    } else if !invitation.reminder_minutes.is_subset(&minutes) {
        "reminder_differs"
    } else {
        "matched"
    }
}

pub(super) async fn run(host: Option<&str>, code: Option<&str>, files: Vec<PathBuf>) -> ExitCode {
    let report = async {
        let mut events = Vec::new();
        for file in files {
            events.extend(read_source(&file)?);
        }
        ensure!(
            !events.is_empty(),
            "no calendar invitations were found in the supplied files"
        );
        let (base, token) = crate::remote::resolve(host)?;
        if code.is_some() {
            for event in &mut events {
                event.project_hint = None;
            }
        }
        let mut rows = Vec::new();
        for (invitation, ambiguous) in latest(events) {
            let anchor = invitation
                .start
                .as_ref()
                .or(invitation.recurrence_id.as_ref())
                .and_then(IcsTime::instant);
            let start = anchor.and_then(|time| time.checked_sub_signed(TimeDelta::days(1)));
            let end = anchor.and_then(|time| time.checked_add_signed(TimeDelta::days(2)));
            let window = start.zip(end);
            let mut matched_project = Value::Null;
            let outcome = if ambiguous {
                "ambiguous_invitation_revision"
            } else if window.is_some() || invitation.cancelled_without_start() {
                let mut request = json!({
                    "uid": invitation.uid,
                    "participants": invitation.participants,
                });
                if let Some((start, end)) = window {
                    request["start"] = json!(start);
                    request["end"] = json!(end);
                } else {
                    request["cancelled_without_start"] = json!(true);
                }
                if let Some(code) = code {
                    request["project_code"] = json!(code);
                } else if let Some(hint) = &invitation.project_hint {
                    request["project_hint"] = json!(hint);
                }
                let result = super::post(
                    &base,
                    &token,
                    "/app/api/calendars/invitation-check",
                    request,
                )
                .await?;
                matched_project = result["project_code"].clone();
                classify(&invitation, &result)
            } else {
                "calendar_time_unverified"
            };
            let mut row = json!({
                "invitation": invitation, "outcome": outcome,
                "starts_in_future": anchor.is_some_and(|value| value > Utc::now()),
            });
            if code.is_none() {
                row["project_code"] = matched_project;
            }
            rows.push(row);
        }
        let complete = rows.iter().all(|row| {
            matches!(
                row["outcome"].as_str(),
                Some("matched" | "cancellation_absent" | "cancellation_present")
            )
        });
        Ok::<_, anyhow::Error>(json!({"project_code":code,"invitations":rows,"complete":complete}))
    }
    .await;
    super::finish(
        "navigator project calendar reconcile-invitation",
        report,
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    #[tokio::test]
    async fn a_standalone_calendar_cancellation_uses_a_bounded_uid_read_without_guessing_a_date() {
        use wiremock::matchers::{body_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let uri = server.uri();
        let _login = crate::projects::test_login::signed_in(&uri).await;
        let fixture = tempfile::tempdir().unwrap();
        let path_to_ics = fixture.path().join("cancel.ics");
        let raw = concat!(
            "BEGIN:VCALENDAR\r\nMETHOD:CANCEL\r\nBEGIN:VEVENT\r\n",
            "UID:cancel@example.test\r\nDTSTAMP:20300201T100000Z\r\nSEQUENCE:2\r\n",
            "STATUS:CANCELLED\r\nORGANIZER:mailto:client@example.test\r\n",
            "ATTENDEE:mailto:lawyer@example.test\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        );
        std::fs::write(&path_to_ics, raw).unwrap();
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/invitation-check"))
            .and(body_json(json!({
                "uid": "cancel@example.test", "project_code": "matter",
                "cancelled_without_start": true,
                "participants": ["client@example.test", "lawyer@example.test"],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "project_code": "matter", "comparison": {"coverage": "verified", "events": []}
            })))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            run(Some(&uri), Some("matter"), vec![path_to_ics]).await,
            ExitCode::SUCCESS
        );

        let cancelled = &read_ics(raw.as_bytes()).unwrap()[0];
        let compare = |events| {
            classify(
                cancelled,
                &json!({
                    "comparison":{"coverage":"verified","events":events}
                }),
            )
        };
        assert_eq!(
            compare(json!([{"uid":"cancel@example.test","status":"confirmed","sequence":1}])),
            "cancellation_pending"
        );
        assert_eq!(
            compare(json!([{"uid":"cancel@example.test","status":"cancelled","sequence":2}])),
            "cancellation_present"
        );
        assert_eq!(
            compare(json!([{"uid":"cancel@example.test","status":"confirmed","sequence":3}])),
            "agenda_differs"
        );
        assert_eq!(
            compare(json!([{"uid":"different@example.test","status":"cancelled"}])),
            "agenda_unverified"
        );
    }

    #[test]
    fn inline_and_attached_invitation_cancellation_use_the_same_identity() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("synthetic.eml");
        let source = concat!(
            "From: organizer@example.test
MIME-Version: 1.0
",
            "Content-Type: multipart/mixed; boundary=invite

",
            "--invite
Content-Type: text/calendar; method=REQUEST

",
            "BEGIN:VCALENDAR
METHOD:REQUEST
BEGIN:VEVENT
UID:unique@example.test
",
            "SEQUENCE:1
DTSTART:20261212T100000Z
ATTENDEE:mailto:lawyer@example.test
",
            "END:VEVENT
END:VCALENDAR
",
            "--invite
Content-Type: application/octet-stream
",
            "Content-Disposition: attachment; filename=invite.ics

",
            "BEGIN:VCALENDAR
METHOD:CANCEL
BEGIN:VEVENT
UID:unique@example.test
",
            "SEQUENCE:2
END:VEVENT
END:VCALENDAR
--invite--
"
        );
        std::fs::write(&path, source).unwrap();
        let entries = read_source(&path).unwrap();
        assert_eq!(entries.len(), 2);
        let latest = latest(entries);
        assert_eq!(latest.len(), 1);
        let (invitation, ambiguous) = &latest[0];
        assert!(!ambiguous);
        assert!(invitation.cancelled);
        assert!(invitation.start.is_some());
        assert!(invitation.participants.contains("lawyer@example.test"));
        assert_eq!(
            classify(
                invitation,
                &json!({"comparison":{"coverage":"verified","events":[]}})
            ),
            "cancellation_absent"
        );
    }

    #[test]
    fn sequence_recurring_instance_timezone_and_reminder_survive_reconciliation() {
        let mut source = String::new();
        for (sequence, hour) in [(2, "10"), (3, "11")] {
            write!(source, "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:sample@example.test\r\nSEQUENCE:{sequence}\r\nRECURRENCE-ID;TZID=America/Los_Angeles:20261208T100000\r\nDTSTART;TZID=America/Los_Angeles:20261208T{hour}0000\r\nATTENDEE;CN=\"Attorney: Test\":mailto:lawyer@example.test\r\nBEGIN:VALARM\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n").unwrap();
        }
        let entries = latest(read_ics(source.as_bytes()).unwrap());
        assert_eq!(entries.len(), 1);
        let (invitation, ambiguous) = &entries[0];
        assert!(!ambiguous);
        assert_eq!(invitation.sequence, 3);
        assert!(invitation.participants.contains("lawyer@example.test"));
        let observed = json!({"comparison":{"coverage":"verified","events":[{
            "original_start":{"dateTime":"2026-12-08T18:00:00Z"},
            "start":{"dateTime":"2026-12-08T19:00:00Z"},
            "sequence":3,"status":"confirmed",
            "reminders":{"useDefault":false,"overrides":[{"minutes":15}]}
        }]}});
        assert_eq!(classify(invitation, &observed), "matched");
        assert_eq!(
            classify(
                invitation,
                &json!({"comparison":{"coverage":"verified","events":[]}})
            ),
            "missing_event"
        );
        assert_eq!(
            classify(
                invitation,
                &json!({"comparison":{"coverage":"agenda_unverified"}})
            ),
            "agenda_unverified"
        );
    }

    fn time(raw: &str, timezone: Option<&str>) -> IcsTime {
        IcsTime {
            raw: raw.into(),
            timezone: timezone.map(str::to_owned),
        }
    }

    fn event(body: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\n{body}\nEND:VEVENT\nEND:VCALENDAR\n"
        )
    }

    #[test]
    fn alarm_durations_resolve_to_minutes_or_stay_unresolved() {
        assert_eq!(alarm_minutes("-P1W"), Some(7 * 24 * 60));
        assert_eq!(alarm_minutes("-P1DT2H30M"), Some(24 * 60 + 150));
        assert_eq!(alarm_minutes("-PT15S"), None);
        assert_eq!(alarm_minutes("PT15M"), None);
        assert_eq!(alarm_minutes("-PT"), None);
        assert_eq!(alarm_minutes("-PT15"), None);
        let invitation = &read_ics(
            event(
                "UID:a@example.test\nBEGIN:VALARM\nTRIGGER;RELATED=END:-PT5M\nEND:VALARM\nSTATUS:CANCELLED\nORGANIZER;CN=Org:mailto:Org@Example.test\nATTENDEE:tel:+15550100",
            )
            .as_bytes(),
        )
        .unwrap()[0];
        assert!(invitation.reminder_unresolved);
        assert!(invitation.cancelled);
        assert_eq!(
            invitation.participants.iter().collect::<Vec<_>>(),
            ["org@example.test"]
        );
    }

    #[test]
    fn calendar_times_resolve_utc_dates_and_named_zones() {
        let utc = time("20261212T100000Z", None);
        assert_eq!(utc.key(), "2026-12-12T10:00:00+00:00");
        let day = time("20261212", None);
        assert_eq!(day.key(), "2026-12-12");
        assert!(day.instant().is_some());
        assert!(matches(&day, &json!({"date": "2026-12-12"})));
        assert!(!matches(&day, &json!({"dateTime": "2026-12-12T00:00:00Z"})));
        let zoned = time("20261212T100000", Some("America/Los_Angeles"));
        assert_eq!(zoned.key(), "2026-12-12T18:00:00+00:00");
        assert!(matches(
            &zoned,
            &json!({"dateTime": "2026-12-12T18:00:00Z"})
        ));
        let unknown = time("20261212T100000", Some("Mars/Olympus"));
        assert_eq!(unknown.instant(), None);
        assert_eq!(unknown.key(), "Mars/Olympus:20261212T100000");
        assert!(!matches(
            &unknown,
            &json!({"dateTime": "2026-12-12T18:00:00Z"})
        ));
        assert_eq!(time("20261212T100000", None).instant(), None);
    }

    #[test]
    fn malformed_calendars_are_refused_with_the_reason() {
        for (source, reason) in [
            (" folded first\n".to_owned(), "unexpected first folded"),
            (event("SUMMARY:no uid"), "VEVENT has no UID"),
            (
                "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:x\n".to_owned(),
                "unterminated VEVENT",
            ),
            ("END:VEVENT\n".to_owned(), "VEVENT ended before it started"),
            (event("UID:x\nSEQUENCE:two"), "invalid invitation sequence"),
        ] {
            let error = read_ics(source.as_bytes()).unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
        }
        assert!(read_ics(&[0xff, 0xfe]).is_err());
        let folded = read_ics(event("UID:folded\n @example.test\nX-NOTE").as_bytes()).unwrap();
        assert_eq!(folded[0].uid, "folded@example.test");
    }

    #[test]
    fn revisions_with_the_same_sequence_but_different_content_are_ambiguous() {
        let first =
            read_ics(event("UID:u\nSEQUENCE:1\nDTSTART:20261212T100000Z").as_bytes()).unwrap();
        let second =
            read_ics(event("UID:u\nSEQUENCE:1\nDTSTART:20261212T110000Z").as_bytes()).unwrap();
        let entries = latest([first, second].concat());
        assert_eq!(entries.len(), 1);
        assert!(entries[0].1);

        let cancel = read_ics(
            "BEGIN:VCALENDAR\nMETHOD:CANCEL\nBEGIN:VEVENT\nUID:u\nSEQUENCE:3\nEND:VEVENT\nEND:VCALENDAR\n"
                .as_bytes(),
        )
        .unwrap();
        let earlier = read_ics(
            event("UID:u\nSEQUENCE:1\nDTSTART:20261212T100000Z\nATTENDEE:mailto:a@example.test")
                .as_bytes(),
        )
        .unwrap();
        let entries = latest([cancel, earlier].concat());
        let (invitation, ambiguous) = &entries[0];
        assert!(!ambiguous && invitation.cancelled && invitation.sequence == 3);
        assert!(invitation.start.is_some());
        assert!(invitation.participants.contains("a@example.test"));
    }

    #[test]
    fn classification_names_each_way_the_agenda_can_differ() {
        let invitation = &read_ics(
            event("UID:c\nSEQUENCE:2\nDTSTART:20261212T100000Z\nDTEND:20261212T110000Z\nBEGIN:VALARM\nTRIGGER:-PT30M\nEND:VALARM")
                .as_bytes(),
        )
        .unwrap()[0];
        let verified =
            |events: Value| json!({"comparison": {"coverage": "verified", "events": events}});
        let start = json!({"dateTime": "2026-12-12T10:00:00Z"});
        let end = json!({"dateTime": "2026-12-12T11:00:00Z"});
        let row = |extra: Value| {
            let mut row = json!({"start": start, "end": end, "sequence": 2, "status": "confirmed",
                "reminders": {"useDefault": false, "overrides": [{"minutes": 30}]}});
            for (key, value) in extra.as_object().unwrap() {
                row[key] = value.clone();
            }
            row
        };
        assert_eq!(
            classify(
                invitation,
                &json!({"comparison": {"coverage": "participant_unverified"}})
            ),
            "participant_unverified"
        );
        assert_eq!(
            classify(invitation, &json!({"comparison": {"coverage": "verified"}})),
            "agenda_unverified"
        );
        assert_eq!(
            classify(invitation, &verified(json!([row(json!({}))]))),
            "matched"
        );
        assert_eq!(
            classify(
                invitation,
                &verified(json!([row(json!({})), row(json!({}))]))
            ),
            "ambiguous_agenda_match"
        );
        for (extra, outcome) in [
            (json!({"sequence": 1}), "agenda_differs"),
            (json!({"status": "cancelled"}), "agenda_differs"),
            (
                json!({"end": {"dateTime": "2026-12-12T12:00:00Z"}}),
                "agenda_differs",
            ),
            (
                json!({"reminders": {"useDefault": true}}),
                "reminder_unverified",
            ),
            (
                json!({"reminders": {"useDefault": true, "defaultResolved": true}}),
                "missing_reminder",
            ),
            (
                json!({"reminders": {"useDefault": false, "overrides": [{"minutes": 10}]}}),
                "reminder_differs",
            ),
        ] {
            assert_eq!(
                classify(invitation, &verified(json!([row(extra)]))),
                outcome
            );
        }
        let mut cancelled = invitation.clone();
        cancelled.cancelled = true;
        assert_eq!(
            classify(
                &cancelled,
                &verified(json!([row(json!({"status": "cancelled"}))]))
            ),
            "cancellation_present"
        );
        assert_eq!(
            classify(&cancelled, &verified(json!([row(json!({}))]))),
            "cancellation_pending"
        );
    }

    #[tokio::test]
    async fn reconcile_checks_each_latest_invitation_against_the_signed_in_agenda() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/invitation-check"))
            .and(body_partial_json(
                json!({"project_code": "matter", "uid": "known"}),
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"comparison": {
                    "coverage": "verified",
                    "events": [{"start": {"date": "2026-12-12"}, "status": "confirmed",
                        "reminders": {"useDefault": false, "overrides": [{"minutes": 5}]}}]
                }})),
            )
            .expect(2)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let ics = dir.path().join("invite.ICS");
        std::fs::write(&ics, event("UID:known\nDTSTART;VALUE=DATE:20261212")).unwrap();
        let host = Some(server.uri());
        assert_eq!(
            run(host.as_deref(), Some("matter"), vec![ics.clone()]).await,
            ExitCode::SUCCESS
        );
        let untimed = dir.path().join("untimed.ics");
        std::fs::write(&untimed, event("UID:untimed")).unwrap();
        assert_eq!(
            run(host.as_deref(), Some("matter"), vec![ics, untimed]).await,
            ExitCode::FAILURE
        );
        let revised = |name: &str, day: &str| {
            let file = dir.path().join(name);
            let body = format!("UID:known\nSEQUENCE:1\nDTSTART;VALUE=DATE:{day}");
            std::fs::write(&file, event(&body)).unwrap();
            file
        };
        let revisions = vec![revised("a.ics", "20261212"), revised("b.ics", "20261213")];
        assert_eq!(
            run(host.as_deref(), Some("matter"), revisions).await,
            ExitCode::FAILURE,
            "two answers for one invitation are left to the lawyer"
        );
        let empty = dir.path().join("empty.eml");
        std::fs::write(
            &empty,
            "From: a@example.test\r\nSubject: none\r\n\r\nbody\r\n",
        )
        .unwrap();
        assert_eq!(
            run(host.as_deref(), Some("matter"), vec![empty]).await,
            ExitCode::FAILURE
        );
    }

    /// An older revision of a live invitation changes nothing, and an agenda event
    /// that moved from its original start matches the invitation by its new start.
    #[test]
    fn an_older_revision_is_ignored_and_a_moved_event_matches_by_start() {
        let ics = |sequence: u8, start: &str| {
            event(&format!(
                "UID:moved@example.test\nSEQUENCE:{sequence}\nDTSTART:{start}\n"
            ))
        };
        let mut events = read_ics(ics(2, "20300602T160000Z").as_bytes()).unwrap();
        events.extend(read_ics(ics(1, "20300601T160000Z").as_bytes()).unwrap());
        let kept = latest(events);
        assert_eq!(kept.len(), 1);
        let (invitation, ambiguous) = &kept[0];
        assert!(!ambiguous);
        assert_eq!(invitation.sequence, 2);
        let report = json!({"comparison": {"coverage": "verified", "events": [{
            "original_start": {"dateTime": "2030-06-01T16:00:00Z"},
            "start": {"dateTime": "2030-06-02T16:00:00Z"}, "sequence": 2,
            "reminders": {"useDefault": false},
        }]}});
        assert_eq!(classify(invitation, &report), "missing_reminder");
    }
}
