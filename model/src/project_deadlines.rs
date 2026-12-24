use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime, TimeZone, Timelike};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use strum::{Display, EnumString, VariantNames};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString, VariantNames,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum AuthorityKind {
    Statute,
    CourtRule,
    CaseLaw,
    CourtOrder,
    CourtSetting,
    Contract,
    Internal,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString, VariantNames,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum CalendarRole {
    Firm,
    Opponent,
    Hearing,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Display, EnumString, VariantNames,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Category {
    Court,
    Hearing,
    Discovery,
    Internal,
    Tickler,
    TrialDay,
    Deposition,
    Conference,
    Consult,
    Call,
    StatusConference,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffortSource {
    CategoryDefault,
    Entered,
    Reviewed,
}

impl EffortSource {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::CategoryDefault => "Category default",
            Self::Entered => "Entered estimate",
            Self::Reviewed => "Lawyer-reviewed estimate",
        }
    }
}

pub const CATEGORIES: &[&str] = Category::VARIANTS;
pub const AUTHORITY_KINDS: &[&str] = AuthorityKind::VARIANTS;
pub const CALENDAR_ROLES: &[&str] = CalendarRole::VARIANTS;

/// What one calendar event says about its Deadline. Google Calendar, the ICS
/// feed, and Deadline work blocks all render this one template.
pub struct EventDetails<'a> {
    pub project_code: &'a str,
    pub title: Option<&'a str>,
    pub authority_kind: &'a str,
    pub authority: &'a str,
    pub due_at: DateTime<FixedOffset>,
    pub due_on: Option<&'a DueOn>,
    pub clocks: Clocks,
    pub notes: Option<&'a str>,
    pub source_document: Option<&'a str>,
    /// The deployment origin, without a trailing slash.
    pub origin: Option<&'a str>,
}

impl EventDetails<'_> {
    /// The short name of what is due.
    #[must_use]
    pub fn what(&self) -> &str {
        self.title
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or("Matter deadline")
    }

    /// One fixed order, so any event reads the same way at a glance: what is
    /// due, why the date binds, when, the lawyer's notes, the source document
    /// by its matter-folder path, and the matter page. Nothing else: the event
    /// carries the lawyer's own text and the Deadline's facts in words a
    /// lawyer reads, with no generated filler and no bare ids.
    #[must_use]
    pub fn description(&self) -> String {
        let mut lines = vec![format!("What: {}", self.what())];
        let kind = self.authority_kind.replace('_', " ");
        let authority = self.authority.trim();
        if self.authority_kind == "internal" {
            lines.push("Binds: Soft — internal target".into());
            if !authority.is_empty() {
                lines.push(format!("Context: {authority}"));
            }
        } else if authority.is_empty() {
            lines.push(format!("Binds: Hard — {kind}"));
        } else {
            lines.push(format!("Binds: Hard — {kind}: {authority}"));
        }
        let due = match self.due_on {
            Some(day) if day.cutoff.is_none() => day.display_date(),
            _ => self.clocks.instant(self.due_at),
        };
        lines.push(format!("Due: {due}"));
        if let Some(notes) = self.notes.map(str::trim).filter(|notes| !notes.is_empty()) {
            lines.push(format!("Notes: {notes}"));
        }
        if let Some(document) = self.source_document {
            lines.push(format!("Source document: {document}"));
        }
        if let Some(origin) = self.origin {
            lines.push(format!(
                "Matter page: {origin}/app/projects/{}",
                self.project_code
            ));
        }
        lines.join("\n")
    }
}

/// United States zones by the name a lawyer says aloud. The first zone listed for a name is the one an instant with
/// no recorded zone is read in, when its offset matches.
const NAMED_ZONES: [(Tz, &str); 11] = [
    (chrono_tz::America::New_York, "Eastern Time"),
    (chrono_tz::America::Detroit, "Eastern Time"),
    (chrono_tz::America::Indiana::Indianapolis, "Eastern Time"),
    (chrono_tz::America::Chicago, "Central Time"),
    (chrono_tz::America::Denver, "Mountain Time"),
    (chrono_tz::America::Boise, "Mountain Time"),
    (chrono_tz::America::Phoenix, "Mountain Time"),
    (chrono_tz::America::Los_Angeles, "Pacific Time"),
    (chrono_tz::America::Anchorage, "Alaska Time"),
    (chrono_tz::Pacific::Honolulu, "Hawaii Time"),
    (chrono_tz::UTC, "UTC"),
];

/// A time zone as a lawyer says it: `Eastern Time`, `Pacific Time`; elsewhere the zone's city, `London time`.
#[must_use]
pub fn zone_name(zone: Tz) -> String {
    NAMED_ZONES
        .iter()
        .find(|(named, _)| *named == zone)
        .map_or_else(
            || {
                let city = zone.name().rsplit('/').next().unwrap_or(zone.name());
                format!("{} time", city.replace('_', " "))
            },
            |(_, name)| (*name).to_string(),
        )
}

/// A zone's abbreviation at an instant: `ET`, `PT` for the United States zones, else the zone's own (`GMT`, `CET`).
#[must_use]
pub fn zone_abbreviation(local: &chrono::DateTime<Tz>) -> String {
    match zone_name(local.timezone()).as_str() {
        "Eastern Time" => "ET".into(),
        "Central Time" => "CT".into(),
        "Mountain Time" => "MT".into(),
        "Pacific Time" => "PT".into(),
        "Alaska Time" => "AKT".into(),
        "Hawaii Time" => "HT".into(),
        _ => local.format("%Z").to_string(),
    }
}

/// A date as a lawyer reads it: `Monday, November 2, 2026`.
#[must_use]
pub fn readable_date(date: NaiveDate) -> String {
    date.format("%A, %B %-d, %Y").to_string()
}

/// A clock time as a lawyer reads it: `8 p.m.`, `4:45 p.m.`.
#[must_use]
pub fn readable_time(time: NaiveTime) -> String {
    let hour = match time.hour() % 12 {
        0 => 12,
        hour => hour,
    };
    let half = if time.hour() < 12 { "a.m." } else { "p.m." };
    if time.minute() == 0 {
        format!("{hour} {half}")
    } else {
        format!("{hour}:{:02} {half}", time.minute())
    }
}

/// The zone an instant reads in: the recorded one, else the United States zone whose offset matches at that instant.
fn reading_zone(at: DateTime<FixedOffset>, zone: Option<Tz>) -> Option<Tz> {
    zone.or_else(|| {
        NAMED_ZONES
            .iter()
            .map(|(named, _)| *named)
            .find(|named| at.with_timezone(named).fixed_offset().offset() == at.offset())
    })
}

/// An instant as a lawyer reads it, in its matter's zone: `Monday, November 2, 2026 at 8 p.m. Eastern Time`.
#[must_use]
pub fn readable_instant(at: DateTime<FixedOffset>, zone: Option<Tz>) -> String {
    match reading_zone(at, zone) {
        Some(zone) => {
            let local = at.with_timezone(&zone);
            format!(
                "{} at {} {}",
                readable_date(local.date_naive()),
                readable_time(local.time()),
                zone_name(zone)
            )
        }
        None => format!(
            "{} at {} (UTC{})",
            readable_date(at.date_naive()),
            readable_time(at.time()),
            at.format("%:z")
        ),
    }
}

/// The clock the Firm's lawyers keep in New York. A matter time in another zone is shown with this time beside it.
pub const FIRM_CLOCK: Tz = chrono_tz::America::New_York;

/// The clocks an event's times are written on: the zone that governs the date, and a second clock beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clocks {
    governing: Option<Tz>,
    beside: Option<Tz>,
}

impl Clocks {
    /// The governing zone with the Firm's clock beside it. With no zone recorded, an instant reads in the United
    /// States zone its offset matches.
    #[must_use]
    pub const fn with_firm(governing: Option<Tz>) -> Self {
        Self {
            governing,
            beside: Some(FIRM_CLOCK),
        }
    }

    /// One clock alone.
    #[must_use]
    pub const fn alone(governing: Tz) -> Self {
        Self {
            governing: Some(governing),
            beside: None,
        }
    }

    /// The second clock, unless `at` already reads in a zone of the same name.
    fn beside(self, at: DateTime<FixedOffset>) -> Option<Tz> {
        let governing = reading_zone(at, self.governing).map(zone_name);
        self.beside
            .filter(|beside| governing != Some(zone_name(*beside)))
    }

    /// `Tuesday, December 22, 2026 at 10 a.m. Pacific Time (1 p.m. Eastern Time)`. The second clock names its day
    /// when that differs.
    #[must_use]
    pub fn instant(self, at: DateTime<FixedOffset>) -> String {
        let governing = readable_instant(at, self.governing);
        let Some(beside) = self.beside(at) else {
            return governing;
        };
        let day = reading_zone(at, self.governing)
            .map_or(at.date_naive(), |zone| at.with_timezone(&zone).date_naive());
        let second = at.with_timezone(&beside);
        let time = format!("{} {}", readable_time(second.time()), zone_name(beside));
        if second.date_naive() == day {
            format!("{governing} ({time})")
        } else {
            format!(
                "{governing} ({time} on {})",
                readable_date(second.date_naive())
            )
        }
    }

    /// The Busy time around `start`: hours alone while every day named is the start's own, else each end in full.
    fn busy(
        self,
        start: DateTime<FixedOffset>,
        from: DateTime<FixedOffset>,
        until: DateTime<FixedOffset>,
    ) -> String {
        let Some(zone) = reading_zone(start, self.governing) else {
            return format!("{} until {}", self.instant(from), self.instant(until));
        };
        let day = start.with_timezone(&zone).date_naive();
        let hours = |clock: Tz| {
            let (from, until) = (from.with_timezone(&clock), until.with_timezone(&clock));
            (from.date_naive() == day && until.date_naive() == day).then(|| {
                format!(
                    "{} until {} {}",
                    readable_time(from.time()),
                    readable_time(until.time()),
                    zone_name(clock)
                )
            })
        };
        let short = match self.beside(start) {
            None => hours(zone),
            Some(beside) => hours(zone)
                .zip(hours(beside))
                .map(|(governing, second)| format!("{governing} ({second})")),
        };
        short.unwrap_or_else(|| format!("{} until {}", self.instant(from), self.instant(until)))
    }
}

/// The event line naming the internal submit-by target.
#[must_use]
pub fn submit_by_line(at: DateTime<FixedOffset>, clocks: Clocks) -> String {
    format!("Submit by: {}", clocks.instant(at))
}

/// The event line naming an appearance's start and the Busy time held around it.
#[must_use]
pub fn appearance_line(
    start: DateTime<FixedOffset>,
    from: DateTime<FixedOffset>,
    until: DateTime<FixedOffset>,
    clocks: Clocks,
) -> String {
    format!(
        "Starts {}. Busy from {}.",
        clocks.instant(start),
        clocks.busy(start, from, until)
    )
}

/// Whether a new or rescheduled event requires reviewed court evidence.
#[must_use]
pub fn requires_court_review(
    calendar_role: &str,
    authority_kind: &str,
    category: Option<&str>,
) -> bool {
    matches!(
        authority_kind,
        "statute" | "court_rule" | "court_order" | "court_setting" | "case_law"
    ) || calendar_role == "hearing"
        || matches!(
            category,
            Some("hearing" | "status_conference" | "court" | "trial_day")
        )
}

/// Historical inputs may leave the category blank for the role-based default.
pub fn optional_category<'de, D>(deserializer: D) -> Result<Option<Category>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)?
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::parse)
        .transpose()
        .map_err(serde::de::Error::custom)
}

/// Verified details of a timed appearance. The calendar reserves one hour
/// when the hearing notice gives no duration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hearing {
    pub duration_minutes: Option<std::num::NonZeroU32>,
    pub location: Option<String>,
    /// The zone a lawyer recorded for this appearance. It names the clock the start is read on and moves nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<Tz>,
    /// Reviewed attendance evidence for a court hearing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attendance: Option<HearingAttendance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<Appearance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prep: Option<Vec<PreparationDeadline>>,
}

/// How a paper tracked by a Deadline or Task reaches the court: the e-filing system, the court's code for the
/// paper, and the court-filing Agent Skill that documents that court.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FilingRecord {
    /// One of [`rules::court_filing::EFILING_SYSTEMS`].
    pub efiling_system: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filing_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub court_skill: Option<String>,
}

impl FilingRecord {
    /// The record trimmed, with a blank filing code or skill absent.
    ///
    /// # Errors
    /// Names the allowed systems for an unknown `efiling_system`, and refuses a filing code or skill name longer
    /// than 100 characters or a skill name outside `[a-z0-9-]`.
    pub fn validate(self) -> Result<Self, String> {
        let present = |value: Option<String>| {
            value
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let efiling_system = self.efiling_system.trim().to_string();
        if !rules::court_filing::is_efiling_system(&efiling_system) {
            let allowed: Vec<_> = rules::court_filing::EFILING_SYSTEMS
                .iter()
                .map(|(id, _)| *id)
                .collect();
            return Err(format!(
                "efiling_system must be one of {}",
                allowed.join(", ")
            ));
        }
        let filing_code = present(self.filing_code);
        let court_skill = present(self.court_skill);
        if filing_code
            .as_ref()
            .is_some_and(|code| code.chars().count() > 100)
        {
            return Err("filing_code must be at most 100 characters".into());
        }
        if court_skill.as_ref().is_some_and(|skill| {
            skill.len() > 100
                || !skill
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        }) {
            return Err("court_skill must be an Agent Skill directory name: at most 100 characters of a-z, 0-9, and -".into());
        }
        Ok(Self {
            efiling_system,
            filing_code,
            court_skill,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HearingMode {
    Remote,
    InPerson,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HearingAttendance {
    pub mode: Option<HearingMode>,
    pub remote_allowed: Option<bool>,
    pub in_person_reason: Option<String>,
    #[serde(default)]
    pub travel_minutes: u16,
    pub request_cutoff: Option<DateTime<FixedOffset>>,
    /// When the remote appearance request was filed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_requested_at: Option<DateTime<FixedOffset>>,
}

impl HearingAttendance {
    #[must_use]
    pub fn mode(&self) -> HearingMode {
        self.mode.unwrap_or(if self.remote_allowed == Some(true) {
            HearingMode::Remote
        } else {
            HearingMode::Unknown
        })
    }

    fn validate(&self, start: DateTime<FixedOffset>) -> Result<(), &'static str> {
        match self.mode() {
            HearingMode::Remote if self.remote_allowed != Some(true) => {
                return Err("record the reviewed authorization for remote appearance");
            }
            HearingMode::InPerson
                if self
                    .in_person_reason
                    .as_deref()
                    .is_none_or(|reason| reason.trim().is_empty()) =>
            {
                return Err("give the reason for appearing in person");
            }
            _ => {}
        }
        if self.travel_minutes > 720 || self.request_cutoff.is_some_and(|cutoff| cutoff >= start) {
            return Err("hearing travel is limited to 720 minutes and the request cutoff must precede the hearing");
        }
        if self
            .remote_requested_at
            .is_some_and(|request| request >= start)
        {
            return Err("the remote appearance request must precede the hearing");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Appearance {
    TrialDay {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        additional_starts: Vec<DateTime<FixedOffset>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        day: Option<TrialDay>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cancel: bool,
    },
    Deposition {
        deponent_role: DeponentRole,
        taken_by: TakenBy,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct TrialDay {
    pub series_id: uuid::Uuid,
    pub number: u16,
    pub total: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, EnumString)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum DeponentRole {
    Party,
    NonParty,
    Expert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, EnumString)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum TakenBy {
    Firm,
    Opponent,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PreparationDeadline {
    pub title: String,
    pub due_at: DateTime<FixedOffset>,
    pub effort_minutes: i32,
}

impl Hearing {
    #[must_use]
    pub fn minutes(&self) -> u32 {
        self.duration_minutes.map_or(60, std::num::NonZeroU32::get)
    }
}

impl Hearing {
    /// Internal planning suggestions use ordinary calendar days. Court-rule dates need evidence review.
    #[must_use]
    pub fn preparation(&self, start: DateTime<FixedOffset>) -> Vec<PreparationDeadline> {
        let tasks: &[(&str, i64, i32)] = match self.appearance {
            Some(Appearance::TrialDay { .. }) => &[
                ("Review pretrial requirements", 28, 120),
                ("Prepare exhibit and witness lists", 21, 360),
                ("Review motions in limine and disclosures", 14, 360),
            ],
            Some(Appearance::Deposition { .. }) => &[
                ("Review deposition notice and subpoena service", 14, 60),
                ("Prepare deposition outline", 3, 240),
            ],
            None => &[],
        };
        tasks
            .iter()
            .filter_map(|(title, days, minutes)| {
                Some(PreparationDeadline {
                    title: (*title).into(),
                    due_at: start.checked_sub_signed(chrono::TimeDelta::days(*days))?,
                    effort_minutes: if *title == "Prepare deposition outline" {
                        i32::try_from(i64::from(self.minutes()) * 4).unwrap_or(i32::MAX)
                    } else {
                        *minutes
                    },
                })
            })
            .collect()
    }

    pub fn validate_appearance(
        &self,
        category: Option<Category>,
        start: DateTime<FixedOffset>,
    ) -> Result<(), &'static str> {
        if let Some(attendance) = &self.attendance {
            attendance.validate(start)?;
        }
        match (&self.appearance, category) {
            (
                Some(Appearance::TrialDay {
                    additional_starts, ..
                }),
                Some(Category::TrialDay),
            ) => {
                if additional_starts.len() >= 120
                    || !std::iter::once(&start)
                        .chain(additional_starts)
                        .zip(additional_starts)
                        .all(|(earlier, later)| earlier < later)
                {
                    return Err("trial starts must be in date order, with at most 120 days");
                }
            }
            (Some(Appearance::Deposition { .. }), Some(Category::Deposition)) => {}
            (None, Some(Category::TrialDay | Category::Deposition)) | (Some(_), _) => {
                return Err("trial and deposition details must match the deadline category");
            }
            _ => {}
        }
        if self.appearance.is_some()
            && (self.duration_minutes.is_none()
                || self
                    .location
                    .as_deref()
                    .is_none_or(|location| location.trim().is_empty()))
        {
            return Err(
                "a trial day or deposition requires a duration and location or remote link",
            );
        }
        if self.prep.as_ref().is_some_and(|prep| {
            prep.len() > 32
                || prep.iter().any(|row| {
                    row.title.trim().is_empty()
                        || row.title.chars().count() > 200
                        || row.effort_minutes < 0
                        || row.due_at >= start
                })
        }) {
            return Err(
                "preparation needs a title, nonnegative effort, and a date before the appearance",
            );
        }
        Ok(())
    }
}

/// Firm policy for court hearings. Other scheduled events retain the ordinary Deadline buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HearingPolicy {
    pub remote_buffer_minutes: u16,
    pub in_person_buffer_minutes: u16,
    pub daily_cap: u8,
}

impl Default for HearingPolicy {
    fn default() -> Self {
        Self {
            remote_buffer_minutes: 30,
            in_person_buffer_minutes: 60,
            daily_cap: 3,
        }
    }
}

impl HearingPolicy {
    pub fn validate(self) -> Result<Self, &'static str> {
        if self.daily_cap == 0
            || self.daily_cap > 30
            || self.remote_buffer_minutes > 720
            || self.in_person_buffer_minutes > 720
        {
            return Err("hearing buffers must be at most 720 minutes and the daily cap must be between 1 and 30");
        }
        Ok(self)
    }

    #[must_use]
    pub fn buffer_minutes(self, hearing: Option<&Hearing>) -> i64 {
        let attendance = hearing.and_then(|value| value.attendance.as_ref());
        match attendance.map_or(HearingMode::Unknown, HearingAttendance::mode) {
            HearingMode::Remote | HearingMode::Unknown => self.remote_buffer_minutes.into(),
            HearingMode::InPerson => u32::from(self.in_person_buffer_minutes)
                .saturating_add(attendance.map_or(0, |value| u32::from(value.travel_minutes)))
                .into(),
        }
    }
}

/// The firm's internal calendar targets preserve the deadline's recorded legal date.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "(i64, NaiveTime)", into = "(i64, NaiveTime)")]
pub struct SchedulingPolicy {
    buffer_minutes: i64,
    end_of_business: NaiveTime,
    hearing: HearingPolicy,
}

impl Default for SchedulingPolicy {
    fn default() -> Self {
        Self {
            buffer_minutes: 15,
            end_of_business: NaiveTime::from_hms_opt(17, 0, 0).unwrap_or(NaiveTime::MIN),
            hearing: HearingPolicy::default(),
        }
    }
}

impl TryFrom<(i64, NaiveTime)> for SchedulingPolicy {
    type Error = &'static str;

    fn try_from((buffer, end): (i64, NaiveTime)) -> Result<Self, Self::Error> {
        Self::new(buffer, end)
    }
}

impl From<SchedulingPolicy> for (i64, NaiveTime) {
    fn from(policy: SchedulingPolicy) -> Self {
        (policy.buffer_minutes, policy.end_of_business)
    }
}

impl SchedulingPolicy {
    pub fn new(buffer_minutes: i64, end_of_business: NaiveTime) -> Result<Self, &'static str> {
        if !(10..=1440).contains(&buffer_minutes) {
            return Err("deadline buffer must be between 10 and 1440 minutes");
        }
        Ok(Self {
            buffer_minutes,
            end_of_business,
            hearing: HearingPolicy::default(),
        })
    }

    #[must_use]
    pub const fn with_hearing_policy(mut self, hearing: HearingPolicy) -> Self {
        self.hearing = hearing;
        self
    }

    #[must_use]
    pub const fn hearing_policy(self) -> HearingPolicy {
        self.hearing
    }

    #[must_use]
    pub const fn end_of_business(self) -> NaiveTime {
        self.end_of_business
    }

    #[must_use]
    pub const fn buffer_minutes(self) -> i64 {
        self.buffer_minutes
    }

    #[must_use]
    pub fn appearance(
        self,
        start: DateTime<FixedOffset>,
        duration_minutes: u32,
    ) -> Option<(DateTime<FixedOffset>, DateTime<FixedOffset>)> {
        appearance_window(start, duration_minutes, self.buffer_minutes)
    }

    #[must_use]
    pub fn hearing(
        self,
        start: DateTime<FixedOffset>,
        details: Option<&Hearing>,
    ) -> Option<(DateTime<FixedOffset>, DateTime<FixedOffset>)> {
        appearance_window(
            start,
            details.map_or(60, Hearing::minutes),
            self.hearing
                .buffer_minutes(details)
                .max(self.buffer_minutes),
        )
    }

    #[must_use]
    pub fn submit_by(
        self,
        due: DateTime<FixedOffset>,
        civil: Option<&DueOn>,
    ) -> Option<DateTime<FixedOffset>> {
        let cutoff = match civil {
            Some(day) if day.cutoff.is_none() => day
                .timezone
                .from_local_datetime(&day.date.and_time(self.end_of_business))
                .earliest()?
                .fixed_offset(),
            Some(day) => due.with_timezone(&day.timezone).fixed_offset(),
            None => due,
        };
        cutoff.checked_sub_signed(chrono::TimeDelta::minutes(self.buffer_minutes))
    }
}

fn appearance_window(
    start: DateTime<FixedOffset>,
    duration_minutes: u32,
    buffer_minutes: i64,
) -> Option<(DateTime<FixedOffset>, DateTime<FixedOffset>)> {
    let buffer = chrono::TimeDelta::minutes(buffer_minutes);
    let end = chrono::TimeDelta::minutes(i64::from(duration_minutes)) + buffer;
    Some((
        start.checked_sub_signed(buffer)?,
        start.checked_add_signed(end)?,
    ))
}

#[must_use]
pub fn is_appearance(role: &str, category: Option<Category>) -> bool {
    role == "hearing" || category.is_some_and(Category::is_appearance)
}

#[must_use]
pub fn is_court_hearing(role: &str, category: Option<Category>) -> bool {
    matches!(
        category,
        Some(Category::Hearing | Category::StatusConference | Category::TrialDay)
    ) || (role == "hearing" && category.is_none())
}

impl Category {
    #[must_use]
    pub const fn is_appearance(self) -> bool {
        matches!(
            self,
            Self::Hearing
                | Self::StatusConference
                | Self::TrialDay
                | Self::Deposition
                | Self::Conference
                | Self::Consult
                | Self::Call
        )
    }

    #[must_use]
    pub const fn default_effort_minutes(self) -> i32 {
        match self {
            Self::Court => 360,
            Self::Discovery => 240,
            Self::Internal => 30,
            Self::Tickler => 15,
            _ => 0,
        }
    }
}

/// Input may inherit the current Project zone. Saved dates always carry the resolved zone.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DueOnInput {
    pub date: NaiveDate,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<Tz>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cutoff: Option<NaiveTime>,
}

/// A civil due date. Only a supplied cutoff carries a legal time of day.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DueOn {
    pub date: NaiveDate,
    pub timezone: Tz,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cutoff: Option<NaiveTime>,
}

impl DueOn {
    #[must_use]
    pub fn display_date(&self) -> String {
        let day = readable_date(self.date);
        match self.cutoff {
            Some(time) => format!(
                "{day} at {} {}",
                readable_time(time),
                zone_name(self.timezone)
            ),
            None => day,
        }
    }

    /// Existing sorting and overdue checks need an instant. A date without a
    /// cutoff stays open through the end of that day in the governing zone.
    pub fn instant(&self) -> Result<DateTime<FixedOffset>, &'static str> {
        if !(1..=9999).contains(&self.date.year())
            || self.cutoff.is_some_and(|time| {
                time.nanosecond() >= 1_000_000_000 || !time.nanosecond().is_multiple_of(1000)
            })
        {
            return Err(
                "calendar date or cutoff is outside the supported range or microsecond precision",
            );
        }
        let end = self
            .date
            .succ_opt()
            .filter(|date| date.year() <= 9999)
            .ok_or("due date has no supported following day")?;
        let local = match self.cutoff {
            Some(time) => self.date.and_time(time),
            None => end.and_time(NaiveTime::MIN),
        };
        let instant = self
            .timezone
            .from_local_datetime(&local)
            .single()
            .ok_or("calendar time is ambiguous or does not exist in the supplied time zone")?;
        Ok(instant.fixed_offset())
    }

    /// The civil date and local cutoff that name exactly `at` in `timezone`,
    /// or `None` when that local time is ambiguous or does not round-trip.
    #[must_use]
    pub fn from_instant(at: DateTime<FixedOffset>, timezone: Tz) -> Option<Self> {
        let local = at.with_timezone(&timezone);
        let day = Self {
            date: local.date_naive(),
            timezone,
            cutoff: Some(local.time()),
        };
        (day.instant().ok()? == at).then_some(day)
    }

    #[must_use]
    pub fn cutoff_description(&self) -> Option<String> {
        self.cutoff
            .map(|time| format!("Cutoff: {time} {}", self.timezone))
    }
}

/// The two accepted forms on Deadline creation and rescheduling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Due {
    At(DateTime<FixedOffset>),
    On(DueOn),
}

impl Due {
    pub fn from_fields(at: Option<&str>, on: Option<DueOn>) -> Result<Self, &'static str> {
        match (at, on) {
            (Some(value), None) => DateTime::parse_from_rfc3339(value.trim())
                .map(Self::At)
                .map_err(|_| "due_at must be an RFC 3339 timestamp with an explicit offset"),
            (None, Some(date)) => {
                date.instant()?;
                Ok(Self::On(date))
            }
            _ => Err("supply exactly one of due_at and due_on"),
        }
    }

    pub fn into_fields(self) -> Result<(String, Option<DueOn>), &'static str> {
        match self {
            Self::At(at) => Ok((at.to_rfc3339(), None)),
            Self::On(on) => Ok((on.instant()?.to_rfc3339(), Some(on))),
        }
    }
}

/// Title shared by the Google Calendar mirror and the iCalendar export.
#[must_use]
pub fn calendar_summary(
    code: &str,
    title: &str,
    role: &str,
    authority_kind: &str,
    category: Option<Category>,
    status: &str,
) -> String {
    let summary = if title.trim().is_empty() {
        crate::projects::calendar_event_title(
            code,
            &default_calendar_title(role, authority_kind, category),
        )
    } else {
        crate::projects::calendar_event_title(code, title)
    };
    if status == "complete" {
        format!("{summary} (complete)")
    } else {
        summary
    }
}

fn default_calendar_title(role: &str, authority_kind: &str, category: Option<Category>) -> String {
    let kind = match (role, authority_kind) {
        ("hearing", _) => "Hearing",
        (_, "statute") => "Statutory deadline",
        (_, "court_rule") => "Court rule deadline",
        (_, "case_law") => "Case law deadline",
        (_, "court_order") => "Court order deadline",
        (_, "contract") => "Contract deadline",
        _ => "Internal deadline",
    };
    let action = if role == "opponent" {
        format!("{kind} (opponent)")
    } else {
        kind.to_owned()
    };
    let category = if role == "hearing" && !category.is_some_and(Category::is_appearance) {
        Some(Category::Hearing)
    } else {
        category
    };
    let Some(category) = category else {
        return action;
    };
    let label = match category {
        Category::Court => "DEADLINE",
        Category::Hearing => "HEARING",
        Category::StatusConference => "STATUS CONFERENCE",
        Category::Discovery => "DISCOVERY",
        Category::Internal => "INTERNAL",
        Category::Tickler => "TICKLER",
        Category::TrialDay => "TRIAL",
        Category::Deposition => "DEPOSITION",
        Category::Conference => "CONFERENCE",
        Category::Consult => "CONSULT",
        Category::Call => "CALL",
    };
    format!("{label} – {action}")
}

/// The reminders, in minutes before, a deadline gets until a lawyer sets its own (Waleed, 2026-12-05), by the kind
/// its color shows: hearings and trial days 1 day and 5 hours; meetings (conference, consult, call) 5 hours; the
/// task-like kinds (internal, tickler) none; every other deadline 1 week, 4 days and 1 day before.
#[must_use]
pub const fn default_reminder_minutes(
    category: Option<Category>,
    authority_kind: &str,
) -> &'static [i64] {
    match category {
        Some(Category::Hearing | Category::StatusConference | Category::TrialDay) => &[1_440, 300],
        Some(Category::Conference | Category::Consult | Category::Call) => &[300],
        Some(Category::Discovery | Category::Deposition) => &[10_080, 5_760, 1_440],
        Some(Category::Internal | Category::Tickler) => &[],
        _ if is_internal(authority_kind) => &[],
        _ => &[10_080, 5_760, 1_440],
    }
}

const fn is_internal(authority_kind: &str) -> bool {
    let bytes = authority_kind.as_bytes();
    let want = b"internal";
    if bytes.len() != want.len() {
        return false;
    }
    let mut i = 0;
    while i < want.len() {
        if bytes[i] != want[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// An open deadline's default popup reminders in minutes, longest first: its kind's defaults and its explicit
/// internal lead. A closed row reminds no one. `None` when the lead is too large to express in minutes.
#[must_use]
pub fn default_reminders(
    status: &str,
    category: Option<Category>,
    authority_kind: &str,
    lead_days: Option<i64>,
) -> Option<Vec<i64>> {
    if status != "open" {
        return Some(Vec::new());
    }
    let mut minutes = default_reminder_minutes(category, authority_kind).to_vec();
    if let Some(days) = lead_days {
        minutes.push(days.checked_mul(24 * 60)?);
    }
    minutes.sort_unstable_by(|a, b| b.cmp(a));
    minutes.dedup();
    Some(minutes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn filing(system: &str, code: Option<&str>, skill: Option<&str>) -> FilingRecord {
        FilingRecord {
            efiling_system: system.into(),
            filing_code: code.map(Into::into),
            court_skill: skill.map(Into::into),
        }
    }

    #[test]
    fn a_filing_record_round_trips_and_drops_a_blank_code() {
        let json = serde_json::json!({"efiling_system": "efilenv", "filing_code": "MOT", "court_skill": "clark-county-nv-efiling"});
        let record: FilingRecord = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(record.validate().unwrap()).unwrap(),
            json
        );
        let blank = filing(" nyscef ", Some("  "), None).validate().unwrap();
        assert_eq!(
            serde_json::to_value(blank).unwrap(),
            serde_json::json!({"efiling_system": "nyscef"})
        );
    }

    #[test]
    fn a_filing_record_refuses_unknown_systems_and_bad_skill_names() {
        let error = filing("pacer", None, None).validate().unwrap_err();
        assert!(
            error.contains("efilenv") && error.contains("cm-ecf"),
            "{error}"
        );
        for skill in ["Clark_County", "clark county", &"a".repeat(101)] {
            assert!(
                filing("efilenv", None, Some(skill)).validate().is_err(),
                "{skill}"
            );
        }
        assert!(filing("efilenv", Some(&"x".repeat(101)), None)
            .validate()
            .is_err());
    }

    #[test]
    fn court_hearings_respect_the_ordinary_buffer_when_it_is_longer() {
        let start = DateTime::parse_from_rfc3339("2026-12-10T10:00:00-08:00").unwrap();
        let policy = SchedulingPolicy::new(45, SchedulingPolicy::default().end_of_business())
            .unwrap()
            .with_hearing_policy(HearingPolicy {
                remote_buffer_minutes: 5,
                ..HearingPolicy::default()
            });
        let (from, until) = policy.hearing(start, None).unwrap();
        assert_eq!(from.to_rfc3339(), "2026-12-10T09:15:00-08:00");
        assert_eq!(until.to_rfc3339(), "2026-12-10T11:45:00-08:00");
        let (from, until) = SchedulingPolicy::default().hearing(start, None).unwrap();
        assert_eq!(from.to_rfc3339(), "2026-12-10T09:30:00-08:00");
        assert_eq!(until.to_rfc3339(), "2026-12-10T11:30:00-08:00");
    }

    #[test]
    fn buffered_windows_preserve_the_appearance_and_filing_times() {
        let policy = SchedulingPolicy::default();
        let start = DateTime::parse_from_rfc3339("2028-07-12T10:00:00-07:00").unwrap();
        let (from, until) = policy.appearance(start, 120).unwrap();
        assert_eq!(from.to_rfc3339(), "2028-07-12T09:45:00-07:00");
        assert_eq!(until.to_rfc3339(), "2028-07-12T12:15:00-07:00");
        let cutoff = DateTime::parse_from_rfc3339("2028-07-12T16:30:00-07:00").unwrap();
        assert_eq!(
            policy.submit_by(cutoff, None).unwrap().to_rfc3339(),
            "2028-07-12T16:15:00-07:00"
        );
        assert!(SchedulingPolicy::new(5, policy.end_of_business).is_err());
        let civil = DueOn {
            date: cutoff.date_naive(),
            timezone: chrono_tz::America::Los_Angeles,
            cutoff: None,
        };
        assert_eq!(
            policy
                .submit_by(civil.instant().unwrap(), Some(&civil))
                .unwrap()
                .to_rfc3339(),
            "2028-07-12T16:45:00-07:00"
        );
    }

    #[test]
    fn deposition_preparation_scales_with_the_deposition_and_can_be_dropped() {
        let start = DateTime::parse_from_rfc3339("2028-07-12T10:00:00-07:00").unwrap();
        let mut details = Hearing {
            duration_minutes: std::num::NonZeroU32::new(180),
            location: Some("Remote".into()),
            appearance: Some(Appearance::Deposition {
                deponent_role: DeponentRole::Party,
                taken_by: TakenBy::Firm,
            }),
            ..Default::default()
        };
        let suggestions = details.preparation(start);
        assert_eq!(suggestions.len(), 2);
        assert_eq!(suggestions[1].effort_minutes, 720);
        details.prep = Some(Vec::new());
        assert!(details
            .validate_appearance(Some(Category::Deposition), start)
            .is_ok());
    }

    #[test]
    fn civil_due_date_and_optional_cutoff_survive_the_utc_day_boundary() {
        let mut date: DueOn = serde_json::from_value(serde_json::json!({
            "date": "2028-07-12", "timezone": "America/Los_Angeles", "cutoff": "23:59:00"
        }))
        .unwrap();
        let (at, saved) = Due::from_fields(None, Some(date.clone()))
            .unwrap()
            .into_fields()
            .unwrap();
        assert_eq!(at, "2028-07-12T23:59:00-07:00");
        assert_eq!(saved.unwrap().date, date.date);
        assert_eq!(
            date.instant().unwrap().with_timezone(&Utc).date_naive(),
            date.date.succ_opt().unwrap()
        );
        assert!(Due::from_fields(Some(&at), Some(date.clone())).is_err());
        date.cutoff = None;
        assert!(date.cutoff_description().is_none());
        assert_eq!(
            date.instant().unwrap().to_rfc3339(),
            "2028-07-13T00:00:00-07:00"
        );
    }

    #[test]
    fn an_instant_becomes_its_local_date_and_cutoff_only_when_it_round_trips() {
        let at = DateTime::parse_from_rfc3339("2026-12-04T01:00:00+00:00").unwrap();
        let day = DueOn::from_instant(at, chrono_tz::America::Los_Angeles).unwrap();
        assert_eq!(day.date.to_string(), "2026-12-03");
        assert_eq!(day.cutoff, NaiveTime::from_hms_opt(17, 0, 0));
        assert_eq!(day.instant().unwrap(), at);
        let overlap = DateTime::parse_from_rfc3339("2028-11-05T01:30:00-07:00").unwrap();
        assert!(DueOn::from_instant(overlap, chrono_tz::America::Los_Angeles).is_none());
    }

    #[test]
    fn local_cutoffs_in_a_dst_gap_or_overlap_require_an_explicit_instant() {
        for (day, time) in [("2028-03-12", "02:30:00"), ("2028-11-05", "01:30:00")] {
            let date: DueOn = serde_json::from_value(
                serde_json::json!({"date":day,"timezone":"America/Los_Angeles","cutoff":time}),
            )
            .unwrap();
            assert!(Due::from_fields(None, Some(date)).is_err());
        }
    }

    fn at(value: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(value).unwrap()
    }

    #[test]
    fn instants_read_in_the_recorded_zone_or_the_matching_united_states_zone() {
        // 20:00 at -05:00 in November is Eastern Standard Time.
        let evening = at("2026-11-02T20:00:00-05:00");
        assert_eq!(
            readable_instant(evening, None),
            "Monday, November 2, 2026 at 8 p.m. Eastern Time"
        );
        assert_eq!(
            readable_instant(evening, Some(chrono_tz::America::Los_Angeles)),
            "Monday, November 2, 2026 at 5 p.m. Pacific Time"
        );
        assert_eq!(
            readable_instant(evening, Some(chrono_tz::Europe::London)),
            "Tuesday, November 3, 2026 at 1 a.m. London time"
        );
        // No United States zone sits at +05:30, so the offset is spelled out.
        assert_eq!(
            readable_instant(at("2026-11-02T00:15:00+05:30"), None),
            "Monday, November 2, 2026 at 12:15 a.m. (UTC+05:30)"
        );
        // Summer -07:00 is both Pacific Daylight and Arizona's Mountain
        // Standard Time; with no recorded zone the first listed match wins.
        assert_eq!(
            readable_instant(at("2026-07-14T12:30:00-07:00"), None),
            "Tuesday, July 14, 2026 at 12:30 p.m. Mountain Time"
        );
        assert_eq!(
            zone_name(chrono_tz::America::Argentina::Buenos_Aires),
            "Buenos Aires time"
        );
    }

    fn pacific() -> Clocks {
        Clocks::with_firm(Some(chrono_tz::America::Los_Angeles))
    }

    #[test]
    fn an_instant_reads_on_its_governing_clock_with_new_yorks_beside_it() {
        assert_eq!(
            pacific().instant(at("2026-12-22T18:00:00Z")),
            "Tuesday, December 22, 2026 at 10 a.m. Pacific Time (1 p.m. Eastern Time)"
        );
        // Daylight saving time: the same wall clock is an hour earlier in UTC.
        assert_eq!(
            pacific().instant(at("2026-07-14T17:00:00Z")),
            "Tuesday, July 14, 2026 at 10 a.m. Pacific Time (1 p.m. Eastern Time)"
        );
        assert_eq!(
            pacific().instant(at("2026-12-23T05:30:00Z")),
            "Tuesday, December 22, 2026 at 9:30 p.m. Pacific Time \
             (12:30 a.m. Eastern Time on Wednesday, December 23, 2026)"
        );
        // Arizona keeps standard time, so New York is two hours ahead in winter and three in summer.
        let arizona = Clocks::with_firm(Some(chrono_tz::America::Phoenix));
        assert!(arizona
            .instant(at("2026-12-22T17:00:00Z"))
            .ends_with("10 a.m. Mountain Time (12 p.m. Eastern Time)"));
        assert!(arizona
            .instant(at("2026-07-14T17:00:00Z"))
            .ends_with("10 a.m. Mountain Time (1 p.m. Eastern Time)")); // pii-scan: allow (time zone names)
        for eastern in [FIRM_CLOCK, chrono_tz::America::Detroit] {
            assert_eq!(
                Clocks::with_firm(Some(eastern)).instant(at("2026-12-22T18:00:00Z")),
                "Tuesday, December 22, 2026 at 1 p.m. Eastern Time"
            );
        }
        assert_eq!(
            submit_by_line(at("2026-12-23T00:45:00Z"), pacific()),
            "Submit by: Tuesday, December 22, 2026 at 4:45 p.m. Pacific Time (7:45 p.m. Eastern Time)"
        );
    }

    #[test]
    fn an_appearance_line_carries_both_clocks_and_one_period() {
        let start = at("2026-12-22T18:00:00Z");
        let (from, until) = (at("2026-12-22T17:30:00Z"), at("2026-12-22T19:30:00Z"));
        assert_eq!(
            appearance_line(start, from, until, pacific()),
            "Starts Tuesday, December 22, 2026 at 10 a.m. Pacific Time (1 p.m. Eastern Time). \
             Busy from 9:30 a.m. until 11:30 a.m. Pacific Time (12:30 p.m. until 2:30 p.m. Eastern Time)."
        );
        assert_eq!(
            appearance_line(start, from, until, Clocks::with_firm(Some(FIRM_CLOCK))),
            "Starts Tuesday, December 22, 2026 at 1 p.m. Eastern Time. \
             Busy from 12:30 p.m. until 2:30 p.m. Eastern Time."
        );
        // New York reaches the next day before the Busy time ends, so each end names its own day.
        assert_eq!(
            appearance_line(
                at("2026-12-23T04:00:00Z"),
                at("2026-12-23T03:30:00Z"),
                at("2026-12-23T05:30:00Z"),
                pacific()
            ),
            "Starts Tuesday, December 22, 2026 at 8 p.m. Pacific Time (11 p.m. Eastern Time). \
             Busy from Tuesday, December 22, 2026 at 7:30 p.m. Pacific Time (10:30 p.m. Eastern Time) until \
             Tuesday, December 22, 2026 at 9:30 p.m. Pacific Time \
             (12:30 a.m. Eastern Time on Wednesday, December 23, 2026)."
        );
        // An offset no United States zone keeps is spelled out, never dropped.
        let unnamed = appearance_line(
            at("2026-11-02T09:00:00+05:30"),
            at("2026-11-02T08:30:00+05:30"),
            at("2026-11-02T10:30:00+05:30"),
            Clocks::with_firm(None),
        );
        assert!(
            unnamed.contains("9 a.m. (UTC+05:30) (10:30 p.m. Eastern Time on Sunday"),
            "{unnamed}"
        );
        assert!(
            unnamed.contains("Busy from Monday, November 2, 2026 at 8:30 a.m."),
            "{unnamed}"
        );
    }

    #[test]
    fn event_details_list_the_deadline_facts_in_one_fixed_order() {
        let due_on = DueOn {
            date: NaiveDate::from_ymd_opt(2026, 7, 14).unwrap(),
            timezone: chrono_tz::America::Denver,
            cutoff: Some(NaiveTime::from_hms_opt(17, 0, 0).unwrap()),
        };
        let hard = EventDetails {
            project_code: "sample-litigation",
            title: Some("  Answer due "),
            authority_kind: "court_rule",
            authority: "Rule 12(a)",
            due_at: at("2026-07-14T17:00:00-06:00"),
            due_on: Some(&due_on),
            clocks: Clocks::with_firm(Some(due_on.timezone)),
            notes: Some(" Confirm service date. "),
            source_document: Some("documents/summons.pdf"),
            origin: Some("https://navigator.example.com"),
        };
        assert_eq!(
            hard.description(),
            "What: Answer due\n\
             Binds: Hard — court rule: Rule 12(a)\n\
             Due: Tuesday, July 14, 2026 at 5 p.m. Mountain Time (7 p.m. Eastern Time)\n\
             Notes: Confirm service date.\n\
             Source document: documents/summons.pdf\n\
             Matter page: https://navigator.example.com/app/projects/sample-litigation"
        );
        let soft = EventDetails {
            title: Some("   "),
            authority_kind: "internal",
            authority: "Draft review",
            due_on: None,
            notes: Some("  "),
            source_document: None,
            origin: None,
            ..hard
        };
        assert_eq!(
            soft.description(),
            "What: Matter deadline\n\
             Binds: Soft — internal target\n\
             Context: Draft review\n\
             Due: Tuesday, July 14, 2026 at 5 p.m. Mountain Time (7 p.m. Eastern Time)"
        );
        let all_day = DueOn {
            cutoff: None,
            ..due_on.clone()
        };
        let dated = EventDetails {
            due_on: Some(&all_day),
            ..soft
        };
        assert!(dated.description().ends_with("Due: Tuesday, July 14, 2026"));
        let bare = EventDetails {
            authority_kind: "contract",
            authority: " ",
            ..soft
        };
        assert!(bare.description().contains("Binds: Hard — contract\n"));
        let internal_without_context = EventDetails {
            authority_kind: "internal",
            ..bare
        };
        assert!(!internal_without_context.description().contains("Context"));
    }

    #[test]
    fn calendar_summaries_fall_back_to_the_role_and_category() {
        let summary = |title: &str, role: &str, kind: &str, category, status: &str| {
            calendar_summary("sample-estate", title, role, kind, category, status)
        };
        assert_eq!(
            summary("File inventory", "deadline", "statute", None, "open"),
            "sample-estate: File inventory"
        );
        assert_eq!(
            summary(
                " ",
                "deadline",
                "statute",
                Some(Category::Court),
                "complete"
            ),
            "sample-estate: DEADLINE – Statutory deadline (complete)"
        );
        assert_eq!(
            summary(
                "",
                "hearing",
                "court_setting",
                Some(Category::Internal),
                "open"
            ),
            "sample-estate: HEARING – Hearing"
        );
        assert_eq!(
            summary(
                "",
                "opponent",
                "court_order",
                Some(Category::Discovery),
                "open"
            ),
            "sample-estate: DISCOVERY – Court order deadline (opponent)"
        );
        for (kind, category, expected) in [
            (
                "court_rule",
                Some(Category::Tickler),
                "TICKLER – Court rule deadline",
            ),
            (
                "case_law",
                Some(Category::TrialDay),
                "TRIAL – Case law deadline",
            ),
            (
                "contract",
                Some(Category::Deposition),
                "DEPOSITION – Contract deadline",
            ),
            (
                "internal",
                Some(Category::Conference),
                "CONFERENCE – Internal deadline",
            ),
            (
                "internal",
                Some(Category::Consult),
                "CONSULT – Internal deadline",
            ),
            ("internal", Some(Category::Call), "CALL – Internal deadline"),
            (
                "internal",
                Some(Category::Internal),
                "INTERNAL – Internal deadline",
            ),
            ("internal", None, "Internal deadline"),
        ] {
            assert_eq!(
                summary("", "deadline", kind, category, "open"),
                format!("sample-estate: {expected}")
            );
        }
    }

    #[test]
    fn default_reminders_follow_the_kind_and_the_internal_lead() {
        assert_eq!(
            default_reminders("open", Some(Category::Hearing), "court_setting", None),
            Some(vec![1_440, 300])
        );
        assert_eq!(
            default_reminders("open", Some(Category::Call), "internal", Some(1)),
            Some(vec![1_440, 300])
        );
        assert_eq!(
            default_reminders("open", None, "internal", None),
            Some(vec![])
        );
        assert_eq!(
            default_reminders("open", None, "internals", None),
            Some(vec![10_080, 5_760, 1_440])
        );
        assert_eq!(
            default_reminders("open", None, "intxrnal", None),
            Some(vec![10_080, 5_760, 1_440])
        );
        assert_eq!(
            default_reminders("open", Some(Category::Deposition), "statute", Some(7)),
            Some(vec![10_080, 5_760, 1_440])
        );
        assert_eq!(
            default_reminders("complete", Some(Category::Hearing), "statute", None),
            Some(vec![])
        );
        assert_eq!(
            default_reminders("open", Some(Category::Tickler), "statute", Some(i64::MAX)),
            None
        );
    }

    #[test]
    fn court_review_and_effort_defaults_follow_the_authority_and_category() {
        assert!(requires_court_review("deadline", "court_order", None));
        assert!(requires_court_review("hearing", "internal", None));
        assert!(requires_court_review(
            "deadline",
            "internal",
            Some("trial_day")
        ));
        assert!(!requires_court_review(
            "deadline",
            "contract",
            Some("internal")
        ));
        assert_eq!(Category::Court.default_effort_minutes(), 360);
        assert_eq!(Category::Discovery.default_effort_minutes(), 240);
        assert_eq!(Category::Internal.default_effort_minutes(), 30);
        assert_eq!(Category::Tickler.default_effort_minutes(), 15);
        assert_eq!(Category::Call.default_effort_minutes(), 0);
        assert_eq!(EffortSource::Reviewed.label(), "Lawyer-reviewed estimate");
    }

    #[test]
    fn due_fields_require_exactly_one_form_and_round_trip() {
        assert_eq!(
            Due::from_fields(None, None),
            Err("supply exactly one of due_at and due_on")
        );
        assert_eq!(
            Due::from_fields(Some("tomorrow"), None),
            Err("due_at must be an RFC 3339 timestamp with an explicit offset")
        );
        let due = Due::from_fields(Some(" 2026-07-14T17:00:00-06:00 "), None).unwrap();
        assert_eq!(
            due.into_fields().unwrap(),
            ("2026-07-14T17:00:00-06:00".to_string(), None)
        );
        let on = DueOn {
            date: NaiveDate::from_ymd_opt(2026, 7, 14).unwrap(),
            timezone: chrono_tz::America::Denver,
            cutoff: None,
        };
        assert_eq!(on.display_date(), "Tuesday, July 14, 2026");
        assert_eq!(on.cutoff_description(), None);
        let (instant, kept) = Due::from_fields(None, Some(on.clone()))
            .unwrap()
            .into_fields()
            .unwrap();
        assert_eq!(instant, "2026-07-15T00:00:00-06:00");
        assert_eq!(kept, Some(on));
    }

    fn refused(hearing: serde_json::Value, category: Category) -> &'static str {
        serde_json::from_value::<Hearing>(hearing)
            .unwrap()
            .validate_appearance(Some(category), at("2026-12-22T10:00:00-08:00"))
            .unwrap_err()
    }

    #[test]
    fn hearing_attendance_needs_reviewed_evidence_that_precedes_the_hearing() {
        let attended = |attendance: serde_json::Value| {
            refused(
                serde_json::json!({ "attendance": attendance }),
                Category::Hearing,
            )
        };
        assert_eq!(
            attended(serde_json::json!({"mode": "remote"})),
            "record the reviewed authorization for remote appearance"
        );
        assert_eq!(
            attended(serde_json::json!({"mode": "in_person", "in_person_reason": " "})),
            "give the reason for appearing in person"
        );
        let far = serde_json::json!({"mode": "in_person", "in_person_reason": "ordered", "travel_minutes": 721});
        assert!(attended(far).starts_with("hearing travel is limited to 720 minutes"));
        let late = serde_json::json!({"remote_allowed": true, "remote_requested_at": "2026-12-22T10:00:00-08:00"});
        assert_eq!(
            attended(late),
            "the remote appearance request must precede the hearing"
        );
        let reviewed: Hearing =
            serde_json::from_value(serde_json::json!({"attendance": {"remote_allowed": true}}))
                .unwrap();
        let start = at("2026-12-22T10:00:00-08:00");
        assert_eq!(
            reviewed.validate_appearance(Some(Category::Hearing), start),
            Ok(())
        );
    }

    #[test]
    fn trial_and_deposition_details_must_fit_their_category() {
        let trial = serde_json::json!({
            "duration_minutes": 60,
            "location": "Department 1",
            "appearance": {"kind": "trial_day", "additional_starts": ["2026-12-21T10:00:00-08:00"]},
        });
        assert_eq!(
            refused(trial.clone(), Category::TrialDay),
            "trial starts must be in date order, with at most 120 days"
        );
        let mismatch = "trial and deposition details must match the deadline category";
        assert_eq!(refused(trial, Category::Hearing), mismatch);
        assert_eq!(
            refused(serde_json::json!({}), Category::Deposition),
            mismatch
        );
        let ordered: Hearing = serde_json::from_value(serde_json::json!({
            "duration_minutes": 60,
            "location": "Department 1",
            "appearance": {"kind": "trial_day", "additional_starts": ["2026-12-23T10:00:00-08:00"]},
        }))
        .unwrap();
        assert_eq!(
            ordered.validate_appearance(Some(Category::TrialDay), at("2026-12-22T10:00:00-08:00")),
            Ok(())
        );
        let deposition = serde_json::json!({
            "appearance": {"kind": "deposition", "deponent_role": "party", "taken_by": "firm"},
        });
        assert_eq!(
            refused(deposition, Category::Deposition),
            "a trial day or deposition requires a duration and location or remote link"
        );
        let prep = serde_json::json!({
            "prep": [{"title": " ", "due_at": "2026-12-01T10:00:00-08:00", "effort_minutes": 30}],
        });
        assert!(refused(prep, Category::Hearing).starts_with("preparation needs a title"));
    }

    #[test]
    fn hearing_policy_bounds_its_cap_and_adds_travel_to_an_in_person_buffer() {
        let policy = HearingPolicy::default().validate().unwrap();
        let zero_cap = HearingPolicy {
            daily_cap: 0,
            ..policy
        };
        assert!(zero_cap
            .validate()
            .unwrap_err()
            .contains("daily cap must be between 1 and 30"));
        let in_person: Hearing = serde_json::from_value(serde_json::json!({
            "attendance": {"mode": "in_person", "in_person_reason": "ordered", "travel_minutes": 45},
        }))
        .unwrap();
        assert_eq!(policy.buffer_minutes(Some(&in_person)), 105);
        assert_eq!(policy.buffer_minutes(None), 30);
        let scheduling = SchedulingPolicy::default().with_hearing_policy(zero_cap);
        assert_eq!(scheduling.hearing_policy(), zero_cap);
        assert_eq!(scheduling.buffer_minutes(), 15);
    }

    #[test]
    fn a_due_date_outside_the_supported_years_has_no_instant() {
        let due = DueOn {
            date: NaiveDate::from_ymd_opt(10_000, 1, 1).unwrap(),
            timezone: chrono_tz::America::Los_Angeles,
            cutoff: None,
        };
        assert!(due
            .instant()
            .unwrap_err()
            .starts_with("calendar date or cutoff is outside"));
        assert!(is_court_hearing("hearing", None));
        assert!(is_court_hearing(
            "hearing",
            Some(Category::StatusConference)
        ));
        assert_eq!(
            default_reminder_minutes(Some(Category::StatusConference), "internal"),
            default_reminder_minutes(Some(Category::Hearing), "internal")
        );
        assert!(!is_court_hearing("filing", Some(Category::Court)));
    }

    #[test]
    fn an_estimate_names_its_source_and_a_status_conference_names_itself() {
        assert_eq!(EffortSource::CategoryDefault.label(), "Category default");
        assert_eq!(EffortSource::Entered.label(), "Entered estimate");
        let title = default_calendar_title("firm", "court_rule", Some(Category::StatusConference));
        assert!(title.contains("STATUS CONFERENCE"));
    }

    #[test]
    fn a_trial_suggests_its_preparation_and_an_ordinary_hearing_suggests_none() {
        let start = DateTime::parse_from_rfc3339("2028-07-12T10:00:00-07:00").unwrap();
        let later = start + chrono::TimeDelta::days(1);
        let trial: Hearing = serde_json::from_value(serde_json::json!({
            "location": "Department A",
            "appearance": {"kind": "trial_day", "additional_starts": [later]},
        }))
        .unwrap();
        let days: Vec<_> = trial
            .preparation(start)
            .iter()
            .map(|task| (start - task.due_at).num_days())
            .collect();
        assert_eq!(days, [28, 21, 14]);
        assert!(Hearing::default().preparation(start).is_empty());
        assert!(trial
            .validate_appearance(Some(Category::Deposition), start)
            .unwrap_err()
            .contains("must match the deadline category"));
        assert!(trial
            .validate_appearance(Some(Category::TrialDay), later)
            .unwrap_err()
            .contains("date order"));
    }

    #[test]
    fn a_cutoff_reads_with_its_time_zone() {
        let day: DueOn = serde_json::from_value(serde_json::json!({
            "date": "2028-07-12", "timezone": "America/Los_Angeles", "cutoff": "17:00:00"
        }))
        .unwrap();
        assert_eq!(
            day.cutoff_description().as_deref(),
            Some("Cutoff: 17:00:00 America/Los_Angeles")
        );
    }
}
