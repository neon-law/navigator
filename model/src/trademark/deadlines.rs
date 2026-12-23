//! The Deadlines a filed Trademark Application's USPTO record calls for, as
//! calendar-day proposals a lawyer reviews before any becomes a Deadline.
//!
//! Each proposal carries a replay key built from the serial number and the
//! obligation, so queuing it again recovers the same proposal.

use chrono::{Months, NaiveDate};
use serde::Serialize;
use sha2::{Digest as _, Sha256};

use super::{FiledRecord, FilingBasis, TrademarkApplication};

/// One proposed Deadline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Proposal {
    /// `trademark:sn<serial>:<obligation>`.
    pub replay_key: String,
    pub title: String,
    /// The record event the date counts from.
    pub trigger: String,
    pub trigger_on: NaiveDate,
    pub due_on: NaiveDate,
    /// The first day the filing may be made, for a window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opens_on: Option<NaiveDate>,
    /// `statute` or `internal`, as the Deadline review queue spells it.
    pub authority_kind: &'static str,
    pub authority: &'static str,
}

impl Proposal {
    /// The calendar days from the trigger to the due date.
    #[must_use]
    pub fn offset_days(&self) -> i64 {
        (self.due_on - self.trigger_on).num_days()
    }

    /// A stable request id for the review queue, derived from the replay key.
    #[must_use]
    pub fn request_id(&self) -> uuid::Uuid {
        let digest = Sha256::digest(self.replay_key.as_bytes());
        let mut bytes = [0_u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        uuid::Builder::from_random_bytes(bytes).into_uuid()
    }

    /// The submission `navigator project deadline review queue` accepts.
    #[must_use]
    pub fn submission(&self) -> serde_json::Value {
        let title = match self.opens_on {
            Some(opens) => format!("{} (window opens {opens})", self.title),
            None => self.title.clone(),
        };
        serde_json::json!({
            "request_id": self.request_id(),
            "draft": {
                "kind": "calculated",
                "title": title,
                "due_on": self.due_on,
                "calculation": {
                    "trigger": format!("{} ({})", self.trigger, self.authority),
                    "trigger_on": self.trigger_on,
                    "offset_days": self.offset_days(),
                    "counting_basis": "calendar_days",
                    "authority_kind": self.authority_kind,
                },
            },
        })
    }
}

fn months(day: NaiveDate, count: u32) -> Option<NaiveDate> {
    day.checked_add_months(Months::new(count))
}

/// The proposals gathered for one serial number.
struct Proposals<'a> {
    serial: &'a str,
    out: Vec<Proposal>,
}

impl Proposals<'_> {
    fn add(
        &mut self,
        obligation: &str,
        title: String,
        (trigger, trigger_on): (&str, NaiveDate),
        (due_on, opens_on): (Option<NaiveDate>, Option<NaiveDate>),
        (authority_kind, authority): (&'static str, &'static str),
    ) {
        if let Some(due_on) = due_on {
            self.out.push(Proposal {
                replay_key: format!("trademark:sn{}:{obligation}", self.serial),
                title,
                trigger: trigger.into(),
                trigger_on,
                due_on,
                opens_on,
                authority_kind,
                authority,
            });
        }
    }

    /// The prosecution Deadlines of an application not yet registered.
    fn pending(&mut self, application: &TrademarkApplication, filed: &FiledRecord, mark: &str) {
        let serial = self.serial;
        if let (Some(filing), None, None) = (
            filed.filing_date,
            filed.office_action_date,
            filed.publication_date,
        ) {
            self.add(
                "first-examination",
                format!("Check USPTO first examination of {mark} (SN {serial})"),
                ("Application filed", filing),
                (months(filing, 6), None),
                ("internal", "USPTO first-action pendency estimate"),
            );
        }
        if let (Some(action), None) = (filed.office_action_date, filed.publication_date) {
            self.add(
                "office-action-response",
                format!("Respond to the USPTO office action on {mark} (SN {serial})"),
                ("Office action e-mailed", action),
                (months(action, 3), None),
                ("statute", "15 U.S.C. 1062(b); 37 CFR 2.62(a)"),
            );
        }
        if let Some(published) = filed.publication_date {
            self.add(
                "opposition-window",
                format!("Opposition period for {mark} (SN {serial}) ends"),
                ("Published for opposition", published),
                (published.checked_add_days(chrono::Days::new(30)), None),
                ("statute", "15 U.S.C. 1063(a)"),
            );
        }
        let intent = application
            .classes
            .iter()
            .any(|class| class.basis == FilingBasis::IntentToUse);
        if let (true, Some(allowed)) = (intent, filed.allowance_date) {
            self.add(
                "statement-of-use",
                format!("File the Statement of Use for {mark} (SN {serial})"),
                ("Notice of Allowance issued", allowed),
                (months(allowed, 6), None),
                ("statute", "15 U.S.C. 1051(d)(1)"),
            );
        }
    }

    /// The maintenance windows of a registration.
    fn registered(&mut self, registered: NaiveDate, mark: &str) {
        let serial = self.serial;
        self.add(
            "section-8",
            format!("File the Section 8 declaration for {mark} (SN {serial})"),
            ("Registered", registered),
            (months(registered, 72), months(registered, 60)),
            ("statute", "15 U.S.C. 1058(a)(1)"),
        );
        self.add(
            "section-8-9",
            format!(
                "File the Section 8 declaration and Section 9 renewal for {mark} (SN {serial})"
            ),
            ("Registered", registered),
            (months(registered, 120), months(registered, 108)),
            ("statute", "15 U.S.C. 1058(a)(2); 15 U.S.C. 1059(a)"),
        );
    }
}

/// The proposals `application`'s filed record calls for today. An
/// application with no serial number calls for none.
#[must_use]
pub fn proposals(application: &TrademarkApplication) -> Vec<Proposal> {
    let Some(filed) = application.filed.as_ref() else {
        return Vec::new();
    };
    let Some(serial) = filed
        .serial_number
        .as_deref()
        .map(str::trim)
        .filter(|serial| !serial.is_empty())
    else {
        return Vec::new();
    };
    let mark = application.mark.text.trim();
    let mut found = Proposals {
        serial,
        out: Vec::new(),
    };
    match filed.registration_date {
        Some(registered) => found.registered(registered, mark),
        None => found.pending(application, filed, mark),
    }
    found.out
}

#[cfg(test)]
mod tests {
    use super::proposals;
    use crate::trademark::{parse_yaml, FiledRecord};

    const APPLICATION: &str = r"
mark:
  text: EXAMPLEMARK
  type: standard_characters
owner:
  name: Example Holdings LLC
  entity_type: limited liability company
  jurisdiction: Nevada
classes:
  - number: 9
    basis: intent_to_use
    identification: Downloadable game software
";

    fn day(raw: &str) -> chrono::NaiveDate {
        raw.parse().unwrap()
    }

    fn with(filed: FiledRecord) -> Vec<(String, chrono::NaiveDate)> {
        let mut application = parse_yaml(APPLICATION).unwrap();
        application.filed = Some(FiledRecord {
            serial_number: Some("99000002".into()),
            ..filed
        });
        proposals(&application)
            .into_iter()
            .map(|proposal| (proposal.replay_key, proposal.due_on))
            .collect()
    }

    #[test]
    fn an_unfiled_application_proposes_nothing() {
        assert!(proposals(&parse_yaml(APPLICATION).unwrap()).is_empty());
    }

    #[test]
    fn a_new_filing_proposes_the_first_examination_check() {
        assert_eq!(
            with(FiledRecord {
                filing_date: Some(day("2026-12-04")),
                ..FiledRecord::default()
            }),
            [(
                "trademark:sn99000002:first-examination".into(),
                day("2027-06-04")
            )]
        );
    }

    #[test]
    fn an_office_action_proposes_its_three_month_response() {
        assert_eq!(
            with(FiledRecord {
                filing_date: Some(day("2026-01-05")),
                office_action_date: Some(day("2026-08-31")),
                ..FiledRecord::default()
            }),
            [(
                "trademark:sn99000002:office-action-response".into(),
                day("2026-11-30")
            )]
        );
    }

    #[test]
    fn publication_and_allowance_propose_opposition_and_statement_of_use() {
        assert_eq!(
            with(FiledRecord {
                publication_date: Some(day("2026-03-03")),
                allowance_date: Some(day("2026-04-28")),
                ..FiledRecord::default()
            }),
            [
                (
                    "trademark:sn99000002:opposition-window".into(),
                    day("2026-04-02")
                ),
                (
                    "trademark:sn99000002:statement-of-use".into(),
                    day("2026-10-28")
                ),
            ]
        );
    }

    #[test]
    fn a_registration_proposes_the_section_8_and_renewal_windows() {
        let mut application = parse_yaml(APPLICATION).unwrap();
        application.filed = Some(FiledRecord {
            serial_number: Some("99000002".into()),
            registration_date: Some(day("2026-02-10")),
            office_action_date: Some(day("2025-07-08")),
            ..FiledRecord::default()
        });
        let found = proposals(&application);
        let keys: Vec<_> = found.iter().map(|p| p.replay_key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "trademark:sn99000002:section-8",
                "trademark:sn99000002:section-8-9"
            ]
        );
        assert_eq!(found[0].opens_on, Some(day("2031-02-10")));
        assert_eq!(found[0].due_on, day("2032-02-10"));
        assert_eq!(found[1].due_on, day("2036-02-10"));
        let submission = found[0].submission();
        assert_eq!(submission["draft"]["kind"], "calculated");
        assert_eq!(
            submission["draft"]["calculation"]["offset_days"],
            found[0].offset_days()
        );
        assert_eq!(
            submission["request_id"],
            found[0].submission()["request_id"]
        );
        assert_ne!(
            submission["request_id"],
            found[1].submission()["request_id"]
        );
    }

    #[test]
    fn a_filing_without_a_serial_number_proposes_nothing() {
        let mut application = parse_yaml(APPLICATION).unwrap();
        application.filed = Some(FiledRecord {
            serial_number: Some(" ".into()),
            filing_date: Some(day("2026-12-04")),
            ..FiledRecord::default()
        });
        assert!(proposals(&application).is_empty());
    }
}
