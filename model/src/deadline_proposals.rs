//! Versioned court dates and the source regions a lawyer reviews before publication.
use crate::project_deadlines::{AuthorityKind, CalendarRole, Category, Due, DueOn, Hearing};
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime, Weekday};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    SignedOrder,
    Calculated,
    CourtSetting,
    /// A date stated at a hearing, awaiting operative evidence.
    Reported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    SignedOrder,
    Trigger,
    Authority,
    HearingNotice,
    ProofOfService,
    CourtCalendar,
    ClerkConfirmation,
}

impl Role {
    #[must_use]
    pub const fn hearing_setting_label(self) -> Option<&'static str> {
        match self {
            Self::HearingNotice => Some("Set by notice"),
            Self::CourtCalendar => Some("Set by court calendar"),
            Self::ClerkConfirmation => Some("Confirmed by clerk"),
            _ => None,
        }
    }

    #[must_use]
    pub const fn requires_lawyer(self) -> bool {
        matches!(self, Self::Authority | Self::ClerkConfirmation)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub role: Role,
    pub id: Uuid,
    pub sha256_hex: String,
    pub page: u32,
    #[serde(default)]
    pub rects: Vec<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forgejo: Option<ForgejoPin>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgejoRepository {
    Project,
    FirmLibrary,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgejoPin {
    pub repository: ForgejoRepository,
    pub commit: String,
    pub path: String,
}

impl ForgejoPin {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.commit.len() != 40
            || self.commit.bytes().all(|b| b == b'0')
            || !self
                .commit
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("a Forgejo citation requires a full lowercase commit SHA");
        }
        if self.path.len() > 4096
            || self.path.chars().any(char::is_control)
            || self.path.contains(['\\', '%', '#', '?', ':'])
            || self.path.split('/').any(|part| {
                part.is_empty()
                    || part.len() > 255
                    || part.trim() != part
                    || matches!(part, "." | "..")
                    || part.eq_ignore_ascii_case(".git")
            })
        {
            return Err("a Forgejo citation requires a safe repository-relative file path");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountingBasis {
    CalendarDays,
    CourtDays,
    Holidays,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndDateRoll {
    NextCourtDay,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Calculation {
    pub trigger: String,
    pub trigger_on: NaiveDate,
    pub offset_days: i32,
    pub counting_basis: CountingBasis,
    pub authority_kind: AuthorityKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roll: Option<EndDateRoll>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub court_holidays: Option<BTreeSet<NaiveDate>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft<Zone = Tz> {
    pub kind: Kind,
    pub title: String,
    pub timezone: Zone,
    pub due_on: Option<NaiveDate>,
    pub due_at: Option<DateTime<FixedOffset>>,
    pub cutoff: Option<NaiveTime>,
    pub category: Option<Category>,
    pub calendar_role: Option<CalendarRole>,
    pub hearing: Option<Hearing>,
    pub calculation: Option<Calculation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invitation_uid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal_target_id: Option<Uuid>,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
}

/// Submitted dates may inherit the Project or saved revision’s timezone.
pub type DraftInput = Draft<Option<Tz>>;

impl DraftInput {
    #[must_use]
    pub fn with_timezone(self, timezone: Tz) -> Draft {
        Draft {
            kind: self.kind,
            title: self.title,
            timezone,
            due_on: self.due_on,
            due_at: self.due_at,
            cutoff: self.cutoff,
            category: self.category,
            calendar_role: self.calendar_role,
            hearing: self.hearing,
            calculation: self.calculation,
            invitation_uid: self.invitation_uid,
            internal_target_id: self.internal_target_id,
            evidence: self.evidence,
        }
    }
}

impl Draft {
    const fn sets_an_appearance(&self) -> bool {
        matches!(
            self.category,
            Some(Category::Hearing | Category::StatusConference)
        )
    }

    /// Each saved region is normalized to the original page in top-left coordinates.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.title.chars().count() > 200 || self.evidence.len() > 32 {
            return Err("proposal title or evidence is too long");
        }
        if self.kind == Kind::Reported
            && (self.due_at.is_none()
                || self.due_on.is_some()
                || self.cutoff.is_some()
                || !self.sets_an_appearance()
                || self.calendar_role != Some(CalendarRole::Hearing)
                || self.calculation.is_some()
                || !self.evidence.is_empty())
        {
            return Err("a reported date must be an unverified timed hearing");
        }
        if self.kind == Kind::CourtSetting
            && (!self.sets_an_appearance()
                || self.calendar_role != Some(CalendarRole::Hearing)
                || self.due_at.is_none()
                || self.due_on.is_some()
                || self.cutoff.is_some()
                || self.calculation.is_some())
        {
            return Err("a court setting requires a timed hearing");
        }
        if let Some(calculation) = &self.calculation {
            calculation.validate_roll()?;
        }
        for source in &self.evidence {
            let court_setting = source.role.hearing_setting_label().is_some()
                || source.role == Role::ProofOfService;
            if court_setting != (self.kind == Kind::CourtSetting) {
                return Err("these evidence roles cannot be used for this proposal kind");
            }
            source.validate()?;
        }
        Ok(())
    }

    #[must_use]
    pub fn hearing_setting_role(&self) -> Option<Role> {
        let mut roles = self
            .evidence
            .iter()
            .map(|source| source.role)
            .filter(|role| role.hearing_setting_label().is_some());
        let primary = roles.next()?;
        roles.all(|role| role == primary).then_some(primary)
    }

    /// Required only at confirmation. A human supplies dates whose offsets count court days or holidays.
    pub fn reviewed_due(&self) -> Result<Due, &'static str> {
        self.validate()?;
        if self.kind == Kind::Reported {
            return Err("cite the operative source before confirming a reported hearing date");
        }
        if self.title.trim().is_empty() {
            return Err("a reviewed title is required");
        }
        if self.evidence.is_empty()
            || self
                .evidence
                .iter()
                .any(|e| e.role != Role::ClerkConfirmation && e.rects.is_empty())
        {
            return Err("highlight every cited page before confirmation");
        }
        let has = |role| self.evidence.iter().any(|e| e.role == role);
        let date = self.due_on.or_else(|| {
            self.due_at
                .map(|at| at.with_timezone(&self.timezone).date_naive())
        });
        match (&self.kind, &self.calculation) {
            (Kind::SignedOrder, None) if has(Role::SignedOrder) => (),
            (Kind::CourtSetting, None) => {
                let setting = self.hearing_setting_role();
                if setting.is_none()
                    || (setting == Some(Role::HearingNotice)) != has(Role::ProofOfService)
                {
                    return Err(
                        "cite one verified hearing setting and include proof of service for a notice",
                    );
                }
            }
            (Kind::Calculated, Some(rule))
                if has(Role::Trigger)
                    && has(Role::Authority)
                    && !rule.trigger.trim().is_empty()
                    && matches!(
                        rule.authority_kind,
                        AuthorityKind::CourtRule | AuthorityKind::Statute | AuthorityKind::CaseLaw
                    ) =>
            {
                if rule.counting_basis == CountingBasis::CalendarDays
                    && Some(rule.calendar_date()?) != date
                {
                    return Err("reviewed date disagrees with the calendar-day calculation");
                }
            }
            _ => {
                return Err(
                    "cite a signed order or a triggering document and filed governing authority",
                );
            }
        }
        if self.due_on.is_none() && self.cutoff.is_some() {
            return Err("only a date-only deadline accepts a cutoff");
        }
        if self.category == Some(Category::TrialDay) && self.kind != Kind::SignedOrder {
            return Err("a trial day requires the filed order or stipulation");
        }
        let appearance = crate::project_deadlines::is_appearance(
            if self.calendar_role == Some(CalendarRole::Hearing) {
                "hearing"
            } else {
                ""
            },
            self.category,
        );
        if appearance && self.due_at.is_none() || self.hearing.is_some() && !appearance {
            return Err("an appearance requires a timed start and appearance category");
        }
        if self.calendar_role == Some(CalendarRole::Hearing)
            && self
                .category
                .is_some_and(|category| !category.is_appearance())
        {
            return Err("a hearing role requires an appearance category");
        }
        if let (Some(details), Some(start)) = (&self.hearing, self.due_at) {
            details.validate_appearance(self.category, start)?;
        }
        Due::from_fields(
            self.due_at.map(|v| v.to_rfc3339()).as_deref(),
            self.due_on.map(|date| DueOn {
                date,
                timezone: self.timezone,
                cutoff: self.cutoff,
            }),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    Approved,
    Published,
    Returned,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Proposal {
    pub id: Uuid,
    pub project_id: Uuid,
    pub revision: i64,
    pub status: Status,
    #[serde(flatten)]
    pub draft: Draft,
    pub deadline_id: Option<Uuid>,
    pub reviewer_id: Option<Uuid>,
    pub reviewed_at: Option<DateTime<chrono::Utc>>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Decision {
    Confirm,
    Return { reason: String },
}

impl Evidence {
    pub fn validate(&self) -> Result<(), &'static str> {
        if let Some(pin) = &self.forgejo {
            pin.validate()?;
        }
        if self.role == Role::ClerkConfirmation {
            if self.page != 1
                || !self.rects.is_empty()
                || self.forgejo.is_some()
                || self.excerpt.as_ref().is_none_or(|text| {
                    text.trim().is_empty() || text.len() > 4096 || text.trim() != text
                })
            {
                return Err("a clerk confirmation requires an exact excerpt from the filed email");
            }
        } else if self.excerpt.is_some() {
            return Err("only a filed clerk email accepts an excerpt");
        }
        if self.id.is_nil()
            || self.page == 0
            || self.sha256_hex.len() != 64
            || !self
                .sha256_hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("evidence requires a source digest and one-based page");
        }
        if self.rects.len() > 64
            || self.rects.iter().any(|r| {
                !(r.x >= 0.
                    && r.y >= 0.
                    && r.width > 0.
                    && r.height > 0.
                    && r.x + r.width <= 1.
                    && r.y + r.height <= 1.)
            })
        {
            return Err("evidence rectangle is outside the page");
        }

        Ok(())
    }
}

impl Calculation {
    fn validate_roll(&self) -> Result<(), &'static str> {
        match (self.roll, &self.court_holidays) {
            (None, None) => Ok(()),
            (None, Some(_)) => Err("court holidays require a last-day rolling rule"),
            (Some(EndDateRoll::NextCourtDay), None) => {
                Err("next-court-day rolling requires the court holidays")
            }
            (Some(EndDateRoll::NextCourtDay), Some(_))
                if self.counting_basis == CountingBasis::CalendarDays && self.offset_days >= 0 =>
            {
                Ok(())
            }
            (Some(EndDateRoll::NextCourtDay), Some(_)) => {
                Err("next-court-day rolling requires a forward calendar-day offset")
            }
        }
    }

    fn calendar_date(&self) -> Result<NaiveDate, &'static str> {
        const OUT_OF_RANGE: &str = "calendar-day calculation is out of range";
        let mut date = self
            .trigger_on
            .checked_add_signed(chrono::Duration::days(i64::from(self.offset_days)))
            .ok_or(OUT_OF_RANGE)?;
        if let (Some(EndDateRoll::NextCourtDay), Some(holidays)) = (self.roll, &self.court_holidays)
        {
            while matches!(date.weekday(), Weekday::Sat | Weekday::Sun) || holidays.contains(&date)
            {
                date = date.succ_opt().ok_or(OUT_OF_RANGE)?;
            }
        }
        Ok(date)
    }

    #[must_use]
    pub fn authority_class(&self) -> Option<&'static str> {
        match self.authority_kind {
            AuthorityKind::CaseLaw => Some("case_law"),
            AuthorityKind::CourtRule => Some("court_rule"),
            AuthorityKind::Statute => Some("statute"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hearing_setting_requires_operative_evidence_and_excludes_filing_dates() {
        let file = |role| {
            json!({
                "role":role, "id":Uuid::new_v4(), "sha256_hex":"ab".repeat(32),
                "page":1, "rects":[{"x":0.1,"y":0.1,"width":0.7,"height":0.2}]
            })
        };
        let mut input = json!({
            "kind":"court_setting", "title":"Synthetic hearing", "timezone":"America/New_York",
            "due_at":"2030-07-16T10:00:00-04:00", "category":"hearing", "calendar_role":"hearing",
            "evidence":[file("hearing_notice"),file("proof_of_service")]
        });
        let due = |value: &serde_json::Value| {
            serde_json::from_value::<Draft>(value.clone())
                .unwrap()
                .reviewed_due()
        };
        assert!(due(&input).is_ok());
        let original = input.clone();
        input["evidence"] = json!([file("hearing_notice")]);
        assert!(due(&input).is_err());
        input["evidence"] = json!([file("proof_of_service")]);
        assert!(due(&input).is_err());
        input["evidence"] = json!([file("court_calendar")]);
        assert!(due(&input).is_ok());
        input["evidence"] = json!([{
            "role":"clerk_confirmation","id":Uuid::new_v4(),"sha256_hex":"ab".repeat(32),
            "page":1,"excerpt":"The hearing is confirmed for July 16 at 10:00 a.m."
        }]);
        assert!(due(&input).is_ok());
        input["evidence"][0]["excerpt"] = json!(null);
        assert!(due(&input).is_err());

        input = original;
        input["calendar_role"] = json!("firm");
        input["category"] = json!("court");
        assert!(due(&input).is_err());
        input["calendar_role"] = json!("hearing");
        input["category"] = json!("trial_day");
        assert!(due(&input).is_err());
    }

    #[test]
    fn submitted_timezone_can_inherit_but_malformed_draft_fields_are_rejected() {
        let mut input =
            json!({"kind":"signed_order","title":"File response","due_on":"2030-07-16"});
        for supplied in [
            None,
            Some(serde_json::Value::Null),
            Some(json!("America/Chicago")),
        ] {
            if let Some(value) = supplied {
                input["timezone"] = value;
            }
            let draft: DraftInput = serde_json::from_value(input.clone()).unwrap();
            let zone = draft.timezone.unwrap_or(chrono_tz::America::New_York);
            let resolved = draft.with_timezone(zone);
            assert_eq!(
                resolved.timezone.name(),
                input["timezone"].as_str().unwrap_or("America/New_York")
            );
            assert_eq!(resolved.due_on.unwrap().to_string(), "2030-07-16");
        }
        input["timezone"] = json!("unrecognized zone");
        assert!(serde_json::from_value::<DraftInput>(input.clone()).is_err());
        input["timezone"] = serde_json::Value::Null;
        input["unrecognized"] = json!(true);
        assert!(serde_json::from_value::<DraftInput>(input).is_err());
    }

    #[test]
    fn forgejo_citations_pin_a_file_and_refuse_unscoped_paths_or_mutable_refs() {
        let mut evidence: Evidence = serde_json::from_value(json!({
            "role":"authority","id":Uuid::from_u128(1),"sha256_hex":"a".repeat(64),"page":1
        }))
        .unwrap();
        assert!(serde_json::to_value(&evidence)
            .unwrap()
            .get("forgejo")
            .is_none());
        let mut pin = ForgejoPin {
            repository: ForgejoRepository::FirmLibrary,
            commit: "c".repeat(40),
            path: "rules/Court rule.pdf".into(),
        };
        assert!(pin.validate().is_ok());
        evidence.forgejo = Some(pin.clone());
        evidence.role = Role::SignedOrder;
        assert!(evidence.validate().is_ok());
        for path in [
            "",
            "/x",
            "rules/../x",
            "x//y",
            "x/%2e%2e/y",
            "x?branch=main",
            "x#y",
            "x\\y",
            ".Git/config",
            " ./a",
        ] {
            pin.path = path.into();
            assert!(pin.validate().is_err(), "{path}");
        }
        pin.path = "rules/a.pdf".into();
        for commit in ["main".to_owned(), "A".repeat(40), "0".repeat(40)] {
            pin.commit = commit;
            assert!(pin.validate().is_err());
        }
    }
    #[test]
    fn a_reported_hearing_date_can_wait_for_review_but_cannot_publish() {
        let draft: Draft = serde_json::from_value(json!({
            "kind": "reported",
            "title": "Synthetic reported date",
            "timezone": "America/Chicago",
            "due_at": "2030-01-10T11:00:00-06:00",
            "calendar_role": "hearing",
            "category": "hearing"
        }))
        .unwrap();
        assert!(draft.validate().is_ok());
        assert_eq!(
            draft.reviewed_due(),
            Err("cite the operative source before confirming a reported hearing date")
        );
    }

    #[test]
    fn calculated_dates_require_a_trigger_a_governing_source_and_consistent_local_date() {
        let evidence = |role| json!({"role":role,"id":Uuid::from_u128(1),"sha256_hex":"a".repeat(64),"page":2,"rects":[{"x":0.1,"y":0.2,"width":0.3,"height":0.2}]});
        let mut draft:Draft=serde_json::from_value(json!({"kind":"calculated","title":"Synthetic response","timezone":"America/Chicago","due_on":"2028-04-01","evidence":[evidence("trigger"),evidence("authority")],"calculation":{"trigger":"Filed synthetic notice","trigger_on":"2028-03-28","offset_days":4,"counting_basis":"calendar_days","authority_kind":"case_law"}})).unwrap();
        assert!(draft.reviewed_due().is_ok());
        draft.due_on = Some("2028-04-02".parse().unwrap());
        assert!(draft.reviewed_due().is_err());
        draft.calculation.as_mut().unwrap().counting_basis = CountingBasis::CourtDays;
        assert!(draft.reviewed_due().is_ok());
        draft.evidence.remove(1);
        assert!(draft.reviewed_due().is_err());
        draft.evidence[0].rects[0].width = 1.0;
        assert!(draft.validate().is_err());
    }
    #[test]
    fn a_calendar_day_proposal_rolls_forward_only_with_supplied_court_holidays() {
        let evidence = |role| {
            json!({
                "role": role, "id": Uuid::from_u128(1), "sha256_hex": "a".repeat(64),
                "page": 2, "rects": [{"x": 0.1, "y": 0.2, "width": 0.3, "height": 0.2}]
            })
        };
        let mut submitted = json!({
            "kind": "calculated", "title": "Synthetic response", "timezone": "America/Chicago",
            "due_on": "2028-04-04", "evidence": [evidence("trigger"), evidence("authority")],
            "calculation": {
                "trigger": "Filed synthetic notice", "trigger_on": "2028-03-28", "offset_days": 4,
                "counting_basis": "calendar_days", "authority_kind": "court_rule",
                "roll": "next_court_day", "court_holidays": ["2028-04-03"]
            }
        });
        let review = |data| {
            serde_json::from_value::<Draft>(data)
                .unwrap()
                .reviewed_due()
        };
        assert!(review(submitted.clone()).is_ok());
        submitted["due_on"] = json!("2028-04-03");
        assert!(review(submitted.clone()).is_err());
        submitted["calculation"]["court_holidays"] = json!([]);
        assert!(review(submitted.clone()).is_ok());
        submitted["calculation"]
            .as_object_mut()
            .unwrap()
            .remove("court_holidays");
        assert!(review(submitted.clone()).is_err());
        submitted["calculation"]["court_holidays"] = json!([]);
        submitted["calculation"]["counting_basis"] = json!("court_days");
        assert!(review(submitted.clone()).is_err());
        submitted["calculation"]["counting_basis"] = json!("calendar_days");
        submitted["calculation"]["offset_days"] = json!(-4);
        assert!(review(submitted.clone()).is_err());
        submitted["calculation"]["offset_days"] = json!(4);
        submitted["calculation"]
            .as_object_mut()
            .unwrap()
            .remove("roll");
        assert!(review(submitted.clone()).is_err());
        submitted["calculation"]
            .as_object_mut()
            .unwrap()
            .remove("court_holidays");
        submitted["calculation"]["offset_days"] = json!(i32::MAX);
        assert_eq!(
            review(submitted),
            Err("calendar-day calculation is out of range")
        );
    }

    #[test]
    fn each_review_refusal_names_what_the_draft_is_missing() {
        let order = json!({"role":"signed_order","id":Uuid::from_u128(2),"sha256_hex":"b".repeat(64),"page":1,"rects":[{"x":0.1,"y":0.1,"width":0.5,"height":0.1}]});
        let base: Draft = serde_json::from_value(json!({"kind":"signed_order","title":"Synthetic order","timezone":"America/Chicago","due_on":"2030-02-01","evidence":[order]})).unwrap();
        assert!(base.reviewed_due().is_ok());
        let refusal = |change: &dyn Fn(&mut Draft)| {
            let mut draft = base.clone();
            change(&mut draft);
            draft.reviewed_due().unwrap_err()
        };
        assert_eq!(
            refusal(&|d| d.title = "x".repeat(201)),
            "proposal title or evidence is too long"
        );
        assert_eq!(
            refusal(&|d| d.title = "  ".into()),
            "a reviewed title is required"
        );
        assert_eq!(
            refusal(&|d| d.evidence[0].rects.clear()),
            "highlight every cited page before confirmation"
        );
        assert_eq!(
            refusal(&|d| d.evidence[0].role = Role::HearingNotice),
            "these evidence roles cannot be used for this proposal kind"
        );
        assert_eq!(
            refusal(&|d| {
                d.due_on = None;
                d.due_at = Some("2030-02-01T09:00:00-06:00".parse().unwrap());
                d.cutoff = NaiveTime::from_hms_opt(17, 0, 0);
            }),
            "only a date-only deadline accepts a cutoff"
        );
        assert_eq!(
            refusal(&|d| {
                d.calendar_role = Some(CalendarRole::Hearing);
                d.category = Some(Category::Hearing);
            }),
            "an appearance requires a timed start and appearance category"
        );
        assert_eq!(
            refusal(&|d| {
                d.calendar_role = Some(CalendarRole::Hearing);
                d.category = Some(Category::Court);
                d.due_on = None;
                d.due_at = Some("2030-02-01T09:00:00-06:00".parse().unwrap());
            }),
            "a hearing role requires an appearance category"
        );

        let mut reported = base.clone();
        reported.kind = Kind::Reported;
        assert_eq!(
            reported.validate(),
            Err("a reported date must be an unverified timed hearing")
        );
    }

    #[test]
    fn only_authority_and_clerk_confirmation_need_a_lawyer() {
        assert!(Role::Authority.requires_lawyer());
        assert!(Role::ClerkConfirmation.requires_lawyer());
        assert!(!Role::SignedOrder.requires_lawyer());
    }

    #[test]
    fn only_published_law_names_an_authority_class() {
        let calculation = |authority_kind| Calculation {
            trigger: "service".into(),
            trigger_on: NaiveDate::from_ymd_opt(2026, 1, 5).unwrap(),
            offset_days: 21,
            counting_basis: CountingBasis::CourtDays,
            authority_kind,
            roll: None,
            court_holidays: None,
        };
        assert_eq!(
            calculation(AuthorityKind::CaseLaw).authority_class(),
            Some("case_law")
        );
        assert_eq!(
            calculation(AuthorityKind::CourtRule).authority_class(),
            Some("court_rule")
        );
        assert_eq!(
            calculation(AuthorityKind::Statute).authority_class(),
            Some("statute")
        );
        for other in [
            AuthorityKind::CourtOrder,
            AuthorityKind::CourtSetting,
            AuthorityKind::Contract,
            AuthorityKind::Internal,
        ] {
            assert_eq!(calculation(other).authority_class(), None);
        }
    }

    #[test]
    fn misplaced_excerpts_bad_digests_and_unreviewed_attendance_are_refused() {
        let input = |evidence: serde_json::Value, hearing: serde_json::Value| {
            let draft = json!({
                "kind":"court_setting", "title":"Synthetic hearing", "timezone":"America/New_York",
                "due_at":"2030-07-16T10:00:00-04:00", "category":"hearing", "calendar_role":"hearing",
                "evidence":[evidence], "hearing":hearing
            });
            serde_json::from_value::<Draft>(draft)
                .unwrap()
                .reviewed_due()
                .unwrap_err()
        };
        let calendar = |digest: String| {
            json!({
                "role":"court_calendar", "id":Uuid::new_v4(), "sha256_hex":digest,
                "page":1, "rects":[{"x":0.1,"y":0.1,"width":0.7,"height":0.2}]
            })
        };
        let mut excerpted = calendar("ab".repeat(32));
        excerpted["excerpt"] = json!("The hearing is confirmed.");
        assert_eq!(
            input(excerpted, json!(null)),
            "only a filed clerk email accepts an excerpt"
        );
        assert_eq!(
            input(calendar("zz".repeat(32)), json!(null)),
            "evidence requires a source digest and one-based page"
        );
        assert_eq!(
            input(
                calendar("ab".repeat(32)),
                json!({"attendance":{"mode":"remote"}})
            ),
            "record the reviewed authorization for remote appearance"
        );
    }

    #[test]
    fn a_calculated_date_cites_a_rule_and_never_sets_a_trial_day() {
        let page = |role: &str| {
            json!({
                "role":role, "id":Uuid::from_u128(1), "sha256_hex":"ab".repeat(32),
                "page":1, "rects":[{"x":0.1,"y":0.1,"width":0.7,"height":0.2}]
            })
        };
        let calculated = |kind: &str, category: &str| {
            serde_json::from_value::<Draft>(json!({
                "kind":"calculated", "title":"File response", "timezone":"UTC",
                "due_on":"2030-07-16", "category":category,
                "calculation":{
                    "trigger":"Service", "trigger_on":"2030-06-25", "offset_days":21,
                    "counting_basis":"calendar_days", "authority_kind":kind
                },
                "evidence":[page("trigger"),page("authority")]
            }))
            .unwrap()
            .reviewed_due()
        };
        assert!(calculated("court_rule", "court").is_ok());
        assert!(calculated("court_order", "court").is_err());
        assert!(calculated("court_rule", "trial_day")
            .unwrap_err()
            .contains("filed order or stipulation"));
    }

    #[test]
    fn mixed_hearing_settings_name_no_single_source() {
        let setting = |roles: [&str; 2]| {
            let evidence = roles.map(|role| json!({"role":role,"id":Uuid::from_u128(1),"sha256_hex":"ab".repeat(32),"page":1}));
            serde_json::from_value::<Draft>(json!({
                "kind":"court_setting","title":"Hearing","timezone":"UTC","evidence":evidence
            }))
            .unwrap()
            .hearing_setting_role()
        };
        assert_eq!(
            setting(["hearing_notice", "hearing_notice"]),
            Some(Role::HearingNotice)
        );
        assert_eq!(setting(["hearing_notice", "court_calendar"]), None);
    }
}
