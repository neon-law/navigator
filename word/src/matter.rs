//! The shared facts of a litigation matter, and the caption they compose.
//!
//! A pleading's caption is not authored per filing. The court, the case
//! number, the judicial officer, the parties, and the counsel block are one
//! [`Matter`], declared once under `matter:` in the Project's
//! `navigator.yaml`; what changes from paper to paper is a [`Filing`]
//! — the caption title, the footer title, and an optional hearing — read
//! from the notation's frontmatter. [`compose`] joins the two into the
//! [`Caption`] both the PDF and the Word render already print, so a case
//! number or counsel address changed in the manifest changes every paper
//! on the next render.
//!
//! Every field is checked by [`Matter::missing`] and [`Filing::missing`],
//! which name the field by the path an author writes, so a refusal says
//! what to add rather than that something is wrong.

use serde::{Deserialize, Serialize};

use crate::paper::Caption;

/// One party, printed in the left cell of the caption.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Party {
    #[serde(default)]
    pub name: String,
    /// The party's role as the court prints it: `Plaintiff`, `Defendant`.
    #[serde(default)]
    pub role: String,
}

/// A cross-complaint's own caption block: its parties, each with only its
/// role in the cross-action (`Cross-Complainant`, `Cross-Defendant`), and
/// its fictitious cross-defendants. A party in both actions is listed in
/// both, under the role it has in each.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrossAction {
    #[serde(default)]
    pub parties: Vec<Party>,
    /// `ROES 1 through 20, inclusive`, printed after the last
    /// cross-defendant.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fictitious: String,
}

impl CrossAction {
    /// Whether the matter declares no cross-action.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The lawyer of record, or the party appearing for themselves.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counsel {
    #[serde(default)]
    pub name: String,
    /// The jurisdiction of the bar, as a name (`California`, `Nevada`).
    #[serde(default)]
    pub bar_jurisdiction: String,
    #[serde(default)]
    pub bar_number: String,
    #[serde(default)]
    pub firm: String,
    #[serde(default)]
    pub address: Vec<String>,
    #[serde(default)]
    pub telephone: String,
    #[serde(default)]
    pub email: String,
    /// Who counsel appears for: `Plaintiff SAMPLE PLAINTIFF`.
    #[serde(default)]
    pub appears_for: String,
    /// No lawyer has appeared; the block is the party's own, with no bar
    /// number and an "in pro per" last line.
    #[serde(default)]
    pub pro_per: bool,
}

/// The facts every filing in one matter shares.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Matter {
    /// The court's title, one printed line per entry (name, then branch).
    #[serde(default)]
    pub court: Vec<String>,
    #[serde(default)]
    pub case_number: String,
    /// Blank when the court assigns none: the caption leaves the line out.
    #[serde(default)]
    pub judicial_officer: String,
    /// Blank when the court assigns none: the caption leaves the line out.
    #[serde(default)]
    pub department: String,
    /// `YYYY-MM-DD`; blank leaves the action-filed and trial lines out.
    #[serde(default)]
    pub filed_on: String,
    /// `YYYY-MM-DD`; printed only when declared.
    #[serde(default)]
    pub trial_on: Option<String>,
    /// `YYYY-MM-DD`; the date the signature block's "Dated this …" line
    /// carries (LAW-242). A draft without one prints a highlighted
    /// placeholder, and a final render without one is refused.
    #[serde(default)]
    pub signed_on: Option<String>,
    /// What an "In re" caption is about — `the Marriage of` — for a case
    /// captioned by its subject rather than as one side against another.
    /// Blank captions the parties `A v. B`.
    #[serde(default)]
    pub in_re: String,
    #[serde(default)]
    pub parties: Vec<Party>,
    /// The main action's fictitious defendants, `DOES 1 through 50,
    /// inclusive`, printed after the last named defendant.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fictitious: String,
    /// A cross-complaint, captioned as its own block under a rule.
    #[serde(default, skip_serializing_if = "CrossAction::is_empty")]
    pub cross_action: CrossAction,
    #[serde(default)]
    pub counsel: Counsel,
    /// The court's clerk wants the total page count at the top left of
    /// page 1 (a county local rule).
    #[serde(default)]
    pub page_count: bool,
    /// Local export preferences; the synchronized Matter Caption carries its caption facts.
    #[serde(default, skip_serializing)]
    pub court_paper_style: crate::paper::CourtPaperStyle,
}

/// How a court lays out the caption [`compose`] builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptionStyle {
    /// California trial paper divides the sheet at its physical center.
    California,
    /// Counsel block top left, `Case No.`, department, judge, and the
    /// action-filed and trial dates (California, federal).
    Trial,
    /// Nevada district court (LAW-243): counsel block top left, a right
    /// cell of only `Case No.` and `Dept. No.`, and the parties joined by
    /// `vs.`. The paper's title prints once, as the body's own heading.
    Nevada,
    /// Washington superior court (GR 14): no counsel block above the
    /// caption — counsel's office prints in every page's footer — and a
    /// right cell of `No.` and the title.
    Washington,
}

/// What differs from one filing to the next: read from the notation's
/// frontmatter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filing {
    /// Use the first party on each side and indicate additional parties.
    pub short_caption: bool,
    /// The full title in the caption's right cell.
    pub caption_title: String,
    /// The short title in the footer (CRC 2.110).
    pub footer_title: String,
    /// `YYYY-MM-DD`.
    pub hearing_date: Option<String>,
    pub hearing_time: Option<String>,
    pub reservation_id: Option<String>,
    /// The court's filing code (`SAO`, `NOA`, `NEOJ`), printed as the first
    /// line above the counsel block (LAW-243).
    pub document_code: Option<String>,
    /// The copy of an order handed to the judicial officer, not the one
    /// filed with the Clerk: Clark County's LCR 7(b)(2)(B) wants no
    /// "proposed" in its caption or footer.
    pub presentation_copy: bool,
}

/// Whether the court's title names Clark County Superior Court,
/// Washington, whose Clerk wants the total page count on page 1 and whose
/// LCR 7(b)(2) sets the proposed-order labels.
#[must_use]
pub fn is_clark_county_washington(court: &[String]) -> bool {
    let title = court.join(" ").to_ascii_uppercase();
    title.contains("SUPERIOR")
        && title.contains("WASHINGTON")
        && (title.contains("COUNTY OF CLARK") || title.contains("CLARK COUNTY"))
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A `YYYY-MM-DD` date as the court prints it (`August 14, 2026`), or
/// `None` when the text is not a real calendar date.
#[must_use]
pub fn display_date(iso: &str) -> Option<String> {
    let mut parts = iso.trim().split('-');
    let year: u32 = parts.next()?.parse().ok()?;
    let month: usize = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || year < 1000 || !(1..=12).contains(&month) {
        return None;
    }
    let leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let last = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (1..=last)
        .contains(&day)
        .then(|| format!("{} {day}, {year}", MONTHS[month - 1]))
}

/// `Dated this 11th day of November, 2026.` — the line a pleading's
/// signature block carries (LAW-242), sourced only from the matter's
/// `signed_on`. `None` when that is not a real calendar date.
#[must_use]
pub fn date_line(signed_on: &str) -> Option<String> {
    let date = display_date(signed_on)?;
    let (month, rest) = date.split_once(' ')?;
    let (day, year) = rest.split_once(',')?;
    let day: u32 = day.parse().ok()?;
    Some(format!(
        "Dated this {} day of {month},{year}.",
        ordinal(day)
    ))
}

/// A day of the month as a court writes it: `11th`, `1st`, `23rd`. The
/// teens (11th–13th) all end in `th`.
fn ordinal(day: u32) -> String {
    let teen = (11..=13).contains(&day);
    match (day % 10, teen) {
        (1, false) => format!("{day}st"),
        (2, false) => format!("{day}nd"),
        (3, false) => format!("{day}rd"),
        _ => format!("{day}th"),
    }
}

fn blank(text: &str) -> bool {
    text.trim().is_empty()
}

/// The value a matter declares for a department or judicial officer the court
/// has not yet assigned. It satisfies `Y019` and the caption prints it as
/// "To be assigned"; a guessed name would be worse than a stated gap.
pub const PENDING: &str = "pending";

fn is_pending(text: &str) -> bool {
    text.trim().eq_ignore_ascii_case(PENDING)
}

/// A department or judge as the caption prints it.
fn assignment(text: &str) -> &str {
    if is_pending(text) {
        "To be assigned"
    } else {
        text
    }
}

fn single_line(text: &str) -> bool {
    !text.contains('\n') && !text.contains('\r')
}

impl Matter {
    /// Whether the block declares nothing at all: `matter: {}`.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The case's short title, `A CORP v. B CORP, et al.`: the first party
    /// of each role in declared order, with `et al.` after a role that has
    /// more. Empty when no party is named.
    #[must_use]
    pub fn short_title(&self) -> String {
        let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
        for party in self.parties.iter().filter(|p| !blank(&p.name)) {
            match groups.last_mut() {
                Some((role, names)) if *role == party.role => names.push(party.name.trim()),
                _ => groups.push((party.role.as_str(), vec![party.name.trim()])),
            }
        }
        groups
            .iter()
            .map(|(_, names)| {
                if names.len() > 1 {
                    format!("{}, et al.", names[0])
                } else {
                    names[0].to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" v. ")
    }

    /// Every required field that is absent or malformed, by the path an
    /// author writes it under `matter:`. Empty when the matter can caption
    /// a pleading.
    #[must_use]
    pub fn missing(&self) -> Vec<String> {
        let mut missing = Vec::new();
        let mut need = |ok: bool, path: &str| {
            if !ok {
                missing.push(format!("matter.{path}"));
            }
        };
        need(
            !self.court.is_empty() && self.court.iter().all(|l| !blank(l) && single_line(l)),
            "court",
        );
        need(
            blank(&self.filed_on) || display_date(&self.filed_on).is_some(),
            "filed_on",
        );
        if let Some(trial) = &self.trial_on {
            need(display_date(trial).is_some(), "trial_on");
        }
        need(
            self.parties
                .iter()
                .all(|p| !blank(&p.name) && !blank(&p.role))
                && self.parties.len() >= 2,
            "parties",
        );
        let cross = &self.cross_action;
        if !cross.is_empty() {
            need(
                cross
                    .parties
                    .iter()
                    .all(|p| !blank(&p.name) && !blank(&p.role))
                    && cross.parties.len() >= 2,
                "cross_action.parties",
            );
        }
        need(single_line(&self.fictitious), "fictitious");
        need(single_line(&cross.fictitious), "cross_action.fictitious");
        let c = &self.counsel;
        need(!blank(&c.name), "counsel.name");
        need(!blank(&c.appears_for), "counsel.appears_for");
        need(
            !c.address.is_empty() && c.address.iter().all(|l| !blank(l)),
            "counsel.address",
        );
        need(!blank(&c.telephone), "counsel.telephone");
        need(!blank(&c.email), "counsel.email");
        if !c.pro_per {
            need(!blank(&c.bar_jurisdiction), "counsel.bar_jurisdiction");
            need(!blank(&c.bar_number), "counsel.bar_number");
        }
        missing
    }
}

impl Filing {
    /// Every required frontmatter field that is absent or malformed.
    #[must_use]
    pub fn missing(&self, jurisdiction: &str) -> Vec<String> {
        let mut missing = Vec::new();
        if blank(&self.caption_title) {
            missing.push("caption_title".to_string());
        }
        if jurisdiction != "WA" && blank(&self.footer_title) {
            missing.push("footer_title".to_string());
        }
        if let Some(date) = &self.hearing_date {
            if display_date(date).is_none() {
                missing.push("hearing_date".to_string());
            }
        }
        missing
    }

    fn has_hearing(&self) -> bool {
        self.hearing_date.is_some() || self.hearing_time.is_some() || self.reservation_id.is_some()
    }
}

/// The text a court-paper line carries when a field is unset: a hearing
/// field, or the case number of a paper filed before the clerk assigns one.
const FILL: &str = "__________";

fn bar_label(jurisdiction: &str) -> String {
    if jurisdiction.eq_ignore_ascii_case("california") {
        "SBN".to_string()
    } else if jurisdiction.eq_ignore_ascii_case("WA")
        || jurisdiction.eq_ignore_ascii_case("Washington")
    {
        "WSBA No.".to_string()
    } else {
        format!("{jurisdiction} Bar No.")
    }
}

fn counsel_lines(counsel: &Counsel) -> Vec<String> {
    let mut lines = Vec::new();
    // The Nevada convention puts the name and the bar number on their own
    // lines, not parenthesized into one (LAW-242). A self-represented party
    // with no bar number is not Esq. and carries no bar line.
    if counsel.pro_per && blank(&counsel.bar_number) {
        lines.push(counsel.name.clone());
    } else {
        lines.push(format!("{}, Esq.", counsel.name));
        lines.push(format!(
            "{} {}",
            bar_label(&counsel.bar_jurisdiction),
            counsel.bar_number
        ));
    }
    if !blank(&counsel.firm) {
        lines.push(counsel.firm.clone());
    }
    lines.extend(counsel.address.iter().cloned());
    lines.push(format!("Telephone: {}", counsel.telephone));
    lines.push(format!("Email: {}", counsel.email));
    // One lawyer signs; the singular is always right here.
    lines.push(if counsel.pro_per {
        format!("{}, in pro per", counsel.appears_for)
    } else {
        format!("Attorney for {}", counsel.appears_for)
    });
    lines
}

/// An "In re" caption: what the case is about, then each side's role and
/// names, the second side introduced by "And".
fn in_re_lines(in_re: &str, parties: &[Party]) -> Vec<String> {
    let mut lines = vec![format!("In re {}:", in_re.trim())];
    let mut role: Option<&str> = None;
    for party in parties {
        if role != Some(party.role.as_str()) {
            let and = if role.is_some() { "And " } else { "" };
            lines.push(format!("{and}{}:", party.role));
            role = Some(party.role.as_str());
        }
        lines.push(party.name.clone());
    }
    lines
}

/// The office lines a Washington paper prints in its footer: the firm (or
/// counsel's own name when appearing alone), the address, and how to reach
/// counsel.
fn office_lines(counsel: &Counsel) -> Vec<String> {
    let mut lines = vec![if blank(&counsel.firm) {
        counsel.name.clone()
    } else {
        counsel.firm.clone()
    }];
    lines.extend(counsel.address.iter().cloned());
    lines.push(format!("Tel. {} · {}", counsel.telephone, counsel.email));
    lines
}

/// A role as the court prints it for more than one party: each role of a
/// combined one (`Plaintiff and Cross-Defendant`) takes its own plural, on
/// its head noun (`Real Parties in Interest`).
fn plural(role: &str) -> String {
    role.split(" and ")
        .map(|part| {
            let (head, tail) = part
                .split_once(" in ")
                .map_or((part, ""), |(h, _)| (h, &part[h.len()..]));
            let noun = if let Some(stem) = head
                .strip_suffix('y')
                .filter(|stem| !stem.ends_with(['a', 'e', 'i', 'o', 'u']))
            {
                format!("{stem}ies")
            } else if head.ends_with(['s', 'x']) || head.ends_with("ch") || head.ends_with("sh") {
                format!("{head}es")
            } else {
                format!("{head}s")
            };
            format!("{noun}{tail}")
        })
        .collect::<Vec<_>>()
        .join(" and ")
}

/// One action's side of the caption: each run of a role, its members, then
/// the role (plural for more than one), with `versus` between the runs.
/// `fictitious` parties (`DOES 1 through 50, inclusive`) follow the last
/// run's members, which makes that role plural.
fn party_lines(parties: &[Party], versus: &str, short: bool, fictitious: &str) -> Vec<String> {
    let mut groups: Vec<(&str, Vec<&Party>)> = Vec::new();
    for party in parties {
        match groups.last_mut() {
            Some((role, members)) if *role == party.role => members.push(party),
            _ => groups.push((party.role.as_str(), vec![party])),
        }
    }
    let fictitious = fictitious.trim();
    let last = groups.len().saturating_sub(1);
    let mut lines = Vec::new();
    for (index, (role, members)) in groups.iter().enumerate() {
        let does = index == last && !fictitious.is_empty();
        let count = members.len() + usize::from(does);
        if short && count > 1 {
            lines.push(format!("{}, et al.,", members[0].name));
        } else {
            lines.extend(members.iter().map(|party| format!("{},", party.name)));
            if does {
                lines.push(format!("and {fictitious},"));
            }
        }
        let role = if count > 1 {
            plural(role)
        } else {
            (*role).to_string()
        };
        let stop = if index == last { "." } else { "," };
        lines.push(format!("{role}{stop}"));
        if index != last {
            lines.push(versus.to_string());
        }
    }
    lines
}

/// Join a matter and a filing into the caption both renders print, laid
/// out as `style` lays a caption out.
///
/// The caption's `footer` is the filing's short title. The right cell runs
/// case number — a blank fill line before the clerk assigns one —
/// department, judicial officer, the filing's title, any hearing, then (in
/// the trial style) the action-filed and trial dates. A department or
/// judicial officer the matter leaves blank prints no line, and each date
/// prints only when declared. A hearing prints when any of its three fields is declared, with
/// each unset one a blank fill line; a filing declaring none prints no
/// hearing lines.
#[must_use]
pub fn compose(matter: &Matter, filing: &Filing, style: CaptionStyle) -> Caption {
    let number = if blank(&matter.case_number) {
        FILL
    } else {
        matter.case_number.as_str()
    };
    let mut case = vec![match style {
        CaptionStyle::California | CaptionStyle::Trial | CaptionStyle::Nevada => {
            format!("Case No. {number}")
        }
        CaptionStyle::Washington => format!("No. {number}"),
    }];
    if style == CaptionStyle::Nevada {
        let department = if blank(&matter.department) {
            FILL.to_string()
        } else {
            assignment(&matter.department).to_string()
        };
        case.push(format!("Dept. No. {department}"));
    } else {
        if style == CaptionStyle::California {
            case.push(filing.caption_title.clone());
        }
        if !blank(&matter.department) {
            let department = assignment(&matter.department).trim();
            if department
                .split_whitespace()
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case("courtroom"))
            {
                case.push(department.to_string());
            } else {
                case.push(format!("Dept. {department}"));
            }
        }
        if !blank(&matter.judicial_officer) {
            case.push(format!("Judge: {}", assignment(&matter.judicial_officer)));
        }
        if style != CaptionStyle::California {
            case.push(filing.caption_title.clone());
        }
    }
    if filing.has_hearing() {
        let shown = |value: &Option<String>| value.clone().unwrap_or_else(|| FILL.to_string());
        let date = filing
            .hearing_date
            .as_deref()
            .and_then(display_date)
            .unwrap_or_else(|| FILL.to_string());
        case.push(format!("Hearing Date: {date}"));
        case.push(format!("Time: {}", shown(&filing.hearing_time)));
        case.push(format!("Reservation ID: {}", shown(&filing.reservation_id)));
    }
    if matches!(style, CaptionStyle::California | CaptionStyle::Trial) {
        if let Some(filed) = display_date(&matter.filed_on) {
            case.push(format!("Action Filed: {filed}"));
        }
        if let Some(trial) = matter.trial_on.as_deref().and_then(display_date) {
            case.push(format!("Trial Date: {trial}"));
        }
    }
    let versus = if style == CaptionStyle::Nevada {
        "vs."
    } else {
        "v."
    };
    let short = style == CaptionStyle::California && filing.short_caption;
    let (parties, cross_parties) = if blank(&matter.in_re) {
        let cross = &matter.cross_action;
        (
            party_lines(&matter.parties, versus, short, &matter.fictitious),
            party_lines(&cross.parties, versus, short, &cross.fictitious),
        )
    } else {
        (in_re_lines(&matter.in_re, &matter.parties), Vec::new())
    };
    let (mut counsel, office) = match style {
        CaptionStyle::California | CaptionStyle::Trial | CaptionStyle::Nevada => {
            (counsel_lines(&matter.counsel), Vec::new())
        }
        CaptionStyle::Washington => (Vec::new(), office_lines(&matter.counsel)),
    };
    if let Some(code) = filing.document_code.as_deref().filter(|code| !blank(code)) {
        counsel.insert(0, code.trim().to_string());
    }
    Caption {
        california: style == CaptionStyle::California,
        counsel,
        court: matter.court.clone(),
        parties,
        cross_parties,
        case,
        footer: Some(filing.footer_title.trim().to_string()),
        office,
        page_count: matter.page_count
            || (style == CaptionStyle::Washington && is_clark_county_washington(&matter.court)),
        court_paper_style: matter.court_paper_style,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn party(name: &str, role: &str) -> Party {
        Party {
            name: name.into(),
            role: role.into(),
        }
    }

    fn matter() -> Matter {
        Matter {
            court: vec!["SUPERIOR COURT".into(), "COUNTY OF SAMPLE".into()],
            case_number: "00CV000000".into(),
            judicial_officer: "Hon. Sample Jurist".into(),
            department: "12".into(),
            filed_on: "2026-02-02".into(),
            trial_on: None,
            signed_on: None,
            in_re: String::new(),
            page_count: false,
            court_paper_style: crate::paper::CourtPaperStyle::default(),
            parties: vec![
                party("A CORP", "Plaintiff"),
                party("B CORP", "Defendant"),
                party("C CORP", "Defendant"),
            ],
            fictitious: String::new(),
            cross_action: CrossAction::default(),
            counsel: Counsel {
                name: "Pat Sample".into(),
                bar_jurisdiction: "California".into(),
                bar_number: "000000".into(),
                firm: "SAMPLE LAW".into(),
                address: vec!["1 Example Way".into(), "Sampleton, CA 90000".into()],
                telephone: "(000) 555-0100".into(),
                email: "pat@example.invalid".into(),
                appears_for: "Plaintiff A CORP".into(),
                pro_per: false,
            },
        }
    }

    fn filing() -> Filing {
        Filing {
            caption_title: "NOTICE".into(),
            footer_title: "NOTICE".into(),
            ..Filing::default()
        }
    }

    /// A synthetic case with a cross-complaint: two plaintiffs, four
    /// defendants and their DOES, one cross-complainant, and four
    /// cross-defendants and their ROES.
    pub(crate) fn cross_complaint_matter() -> Matter {
        Matter {
            parties: vec![
                party("ALPHA SAMPLE", "Plaintiff"),
                party("BETA SAMPLE", "Plaintiff"),
                party("GAMMA CORP", "Defendant"),
                party("DELTA CORP", "Defendant"),
                party("EPSILON LLC", "Defendant"),
                party("ZETA SAMPLE", "Defendant"),
            ],
            fictitious: "DOES 1 through 20, inclusive".into(),
            cross_action: CrossAction {
                parties: vec![
                    party("GAMMA CORP", "Cross-Complainant"),
                    party("ALPHA SAMPLE", "Cross-Defendant"),
                    party("BETA SAMPLE", "Cross-Defendant"),
                    party("KAPPA SAMPLE", "Cross-Defendant"),
                    party("THETA LLC", "Cross-Defendant"),
                ],
                fictitious: "ROES 1 through 20, inclusive".into(),
            },
            ..matter()
        }
    }

    /// LAW-738: each action is its own block, each party carries only its
    /// role in that block, and each role takes its own correct plural.
    #[test]
    fn a_cross_complaint_captions_as_its_own_block_word_for_word() {
        let caption = compose(
            &cross_complaint_matter(),
            &filing(),
            CaptionStyle::California,
        );
        assert_eq!(
            caption.parties,
            [
                "ALPHA SAMPLE,",
                "BETA SAMPLE,",
                "Plaintiffs,",
                "v.",
                "GAMMA CORP,",
                "DELTA CORP,",
                "EPSILON LLC,",
                "ZETA SAMPLE,",
                "and DOES 1 through 20, inclusive,",
                "Defendants.",
            ]
        );
        assert_eq!(
            caption.cross_parties,
            [
                "GAMMA CORP,",
                "Cross-Complainant,",
                "v.",
                "ALPHA SAMPLE,",
                "BETA SAMPLE,",
                "KAPPA SAMPLE,",
                "THETA LLC,",
                "and ROES 1 through 20, inclusive,",
                "Cross-Defendants.",
            ]
        );
        let all = caption.parties.join(" ") + " " + &caption.cross_parties.join(" ");
        assert!(!all.contains(" and Cross-"), "{all}");
        let reparsed = crate::paper::parse(&format!("{}# Answer\n", caption.to_fence()))
            .unwrap()
            .caption
            .unwrap();
        assert_eq!(reparsed.cross_parties, caption.cross_parties);
    }

    /// LAW-738 in `notation word`: one left cell holds both blocks in order,
    /// the rule is a bottom border on `Defendants.`, the party column widens
    /// to 5400 of 9360 twips, and the caption row fits page 1 unsplit.
    #[test]
    fn the_word_caption_rules_off_the_cross_complaint_and_fits_page_one() {
        use std::io::Read;

        let caption = compose(
            &cross_complaint_matter(),
            &filing(),
            CaptionStyle::California,
        );
        let frame = crate::PleadingFrame {
            face: "Tinos",
            type_size_half_points: 29,
            top_margin_twips: 1440,
            first_page_clearance_twips: 0,
            bottom_margin_twips: 960,
            left_margin_twips: 2160,
            right_margin_twips: 720,
            line_pitch_twips: 480,
            rail_lines: Some(28),
        };
        let package = crate::render::render_notation(
            &format!("{}# ANSWER\n\nThe body begins.\n", caption.to_fence()),
            None,
            &crate::RenderOptions {
                pleading: Some(frame),
                ..crate::RenderOptions::default()
            },
        )
        .unwrap();
        let mut document = String::new();
        zip::ZipArchive::new(std::io::Cursor::new(package))
            .unwrap()
            .by_name("word/document.xml")
            .unwrap()
            .read_to_string(&mut document)
            .unwrap();
        let table = document
            .split("<w:tbl>")
            .find(|table| table.contains("Cross-Defendants."))
            .unwrap();
        assert!(
            table.contains(r#"<w:gridCol w:w="5400"/><w:gridCol w:w="3960"/>"#),
            "{table}"
        );
        assert!(
            table.contains("<w:cantSplit/>"),
            "the caption row splits off page 1"
        );
        let left = &table[..table.find("</w:tc>").unwrap()];
        let paragraphs: Vec<&str> = left.split("<w:p>").skip(1).collect();
        let text = |paragraph: &str| {
            let start = paragraph.find(r#"<w:t xml:space="preserve">"#).unwrap() + 26;
            paragraph[start..paragraph.find("</w:t>").unwrap()].to_string()
        };
        let lines: Vec<String> = paragraphs.iter().map(|p| text(p)).collect();
        let expected: Vec<String> = caption
            .parties
            .iter()
            .chain(&caption.cross_parties)
            .cloned()
            .collect();
        assert_eq!(lines, expected);
        let ruled: Vec<String> = paragraphs
            .iter()
            .filter(|p| p.contains("<w:pBdr><w:bottom"))
            .map(|p| text(p))
            .collect();
        assert_eq!(ruled, ["Defendants."]);
    }

    #[test]
    fn a_short_cross_complaint_caption_abbreviates_each_side() {
        let short = Filing {
            short_caption: true,
            ..filing()
        };
        let caption = compose(&cross_complaint_matter(), &short, CaptionStyle::California);
        assert_eq!(
            caption.cross_parties,
            [
                "GAMMA CORP,",
                "Cross-Complainant,",
                "v.",
                "ALPHA SAMPLE, et al.,",
                "Cross-Defendants.",
            ]
        );
    }

    /// A combined role pluralizes each of its roles, and the fictitious
    /// parties count toward the plural and toward a short caption's et al.
    #[test]
    fn party_lines_pluralize_combined_roles_and_count_fictitious_parties() {
        let parties = [
            party("ALPHA SAMPLE", "Plaintiff and Cross-Defendant"),
            party("BETA SAMPLE", "Plaintiff and Cross-Defendant"),
            party("GAMMA CORP", "Defendant"),
        ];
        assert_eq!(
            party_lines(&parties, "v.", false, "DOES 1 through 5"),
            [
                "ALPHA SAMPLE,",
                "BETA SAMPLE,",
                "Plaintiffs and Cross-Defendants,",
                "v.",
                "GAMMA CORP,",
                "and DOES 1 through 5,",
                "Defendants.",
            ]
        );
        assert_eq!(
            party_lines(&parties, "v.", true, "DOES 1 through 5"),
            [
                "ALPHA SAMPLE, et al.,",
                "Plaintiffs and Cross-Defendants,",
                "v.",
                "GAMMA CORP, et al.,",
                "Defendants.",
            ]
        );
    }

    #[test]
    fn a_role_takes_the_plural_of_its_head_noun() {
        for (role, expected) in [
            ("Plaintiff", "Plaintiffs"),
            ("Cross-Defendant", "Cross-Defendants"),
            (
                "Plaintiff and Cross-Defendant",
                "Plaintiffs and Cross-Defendants",
            ),
            ("Real Party in Interest", "Real Parties in Interest"),
            ("Attorney", "Attorneys"),
            ("Witness", "Witnesses"),
        ] {
            assert_eq!(plural(role), expected);
        }
    }

    #[test]
    fn a_matter_without_a_cross_action_captions_no_second_block() {
        let caption = compose(&matter(), &filing(), CaptionStyle::California);
        assert!(caption.cross_parties.is_empty());
        assert!(!caption.to_fence().contains("cross_parties"));
    }

    #[test]
    fn y019_checks_the_cross_action_parties_too() {
        let mut matter = cross_complaint_matter();
        assert!(matter.missing().is_empty(), "{:?}", matter.missing());
        matter.cross_action.parties.truncate(1);
        assert_eq!(matter.missing(), ["matter.cross_action.parties"]);
        matter.cross_action.parties = vec![party("", "Cross-Complainant"), party("X", "")];
        assert_eq!(matter.missing(), ["matter.cross_action.parties"]);
    }

    #[test]
    fn a_manifest_without_a_cross_action_still_parses_and_serializes_unchanged() {
        let old = serde_json::json!({"parties": [
            {"name": "A", "role": "Plaintiff"},
            {"name": "B", "role": "Defendant"},
        ]});
        let parsed: Matter = serde_json::from_value(old).unwrap();
        assert!(parsed.cross_action.is_empty() && parsed.fictitious.is_empty());
        let json = serde_json::to_value(&parsed).unwrap();
        assert!(json.get("cross_action").is_none() && json.get("fictitious").is_none());
        let cross = serde_json::json!({"cross_action": {
            "parties": [{"name": "C", "role": "Cross-Complainant"}],
            "fictitious": "ROES 1 through 5",
        }});
        let parsed: Matter = serde_json::from_value(cross).unwrap();
        assert_eq!(parsed.cross_action.fictitious, "ROES 1 through 5");
    }

    #[test]
    fn court_paper_preferences_round_trip_through_the_shared_caption() {
        use crate::paper::{parse, PageNumberPosition};

        let mut project = matter();
        project.court_paper_style.page_number_position = Some(PageNumberPosition::BottomCenter);
        project.court_paper_style.roman_front_matter = true;
        let caption = compose(&project, &filing(), CaptionStyle::California);
        let paper = parse(&format!("{}# Motion\n", caption.to_fence())).unwrap();
        let parsed = paper.caption.unwrap();
        assert_eq!(
            parsed.court_paper_style.page_number_position,
            Some(PageNumberPosition::BottomCenter)
        );
        assert!(parsed.court_paper_style.roman_front_matter);

        project.court = vec!["SUPERIOR COURT OF WASHINGTON, COUNTY OF CLARK".into()];
        let local = compose(&project, &filing(), CaptionStyle::Washington);
        assert!(local.page_count);
        assert_eq!(
            local.court_paper_style.page_number_position,
            Some(PageNumberPosition::BottomCenter)
        );
    }

    #[test]
    fn california_keeps_initial_parties_and_abbreviates_only_when_requested() {
        let matter = matter();
        let mut filing = filing();
        let initial = compose(&matter, &filing, CaptionStyle::California);
        assert!(initial.california);
        assert_eq!(initial.case[1], filing.caption_title);
        assert!(initial.parties.iter().any(|line| line == "C CORP,"));
        filing.short_caption = true;
        let later = compose(&matter, &filing, CaptionStyle::California);
        assert!(later.parties.iter().any(|line| line.contains("et al.")));
        assert!(later.parties.len() < initial.parties.len());
        assert_eq!(
            compose(&matter, &filing, CaptionStyle::Trial).parties,
            initial.parties
        );
    }

    /// LAW-243: a Clark County caption carries the filing code above the
    /// counsel block, only `Case No.` and `Dept. No.` on the right, and
    /// `vs.` between the sides; the title prints once, in the body.
    #[test]
    fn a_nevada_caption_matches_a_clark_county_paper() {
        let mut m = matter();
        m.court = vec![
            "DISTRICT COURT".into(),
            "FAMILY DIVISION".into(),
            "CLARK COUNTY, NEVADA".into(),
        ];
        m.trial_on = Some("2026-09-01".into());
        let mut f = filing();
        f.document_code = Some("SAO".into());
        let caption = compose(&m, &f, CaptionStyle::Nevada);
        assert_eq!(caption.counsel[0], "SAO");
        assert!(
            caption.counsel[1].contains("Pat Sample"),
            "{:?}",
            caption.counsel
        );
        assert_eq!(caption.case, vec!["Case No. 00CV000000", "Dept. No. 12"]);
        assert!(caption.parties.contains(&"vs.".to_string()));
        assert!(!caption.parties.contains(&"v.".to_string()));

        m.department = String::new();
        let trial = compose(&m, &filing(), CaptionStyle::Trial);
        assert!(!trial.counsel.contains(&"SAO".to_string()));
        assert_eq!(
            compose(&m, &f, CaptionStyle::Nevada).case[1],
            format!("Dept. No. {FILL}")
        );
    }

    #[test]
    fn the_short_title_names_the_first_party_of_each_side() {
        assert_eq!(matter().short_title(), "A CORP v. B CORP, et al.");
        assert_eq!(Matter::default().short_title(), "");
        assert!(Matter::default().is_empty());
        assert!(!matter().is_empty());
    }

    #[test]
    fn a_pending_assignment_gates_and_captions_as_to_be_assigned() {
        let mut m = matter();
        m.department = "pending".into();
        m.judicial_officer = " Pending ".into();
        assert!(m.missing().is_empty());
        let caption = compose(&m, &filing(), CaptionStyle::Trial);
        assert!(caption.case.contains(&"Dept. To be assigned".to_string()));
        assert!(caption.case.contains(&"Judge: To be assigned".to_string()));
    }

    /// LAW-361: a Washington family case may never get a judicial officer or
    /// department, and counsel appearing in an existing case may not yet know
    /// the filed date. Blank, they gate clean and the caption leaves them out.
    #[test]
    fn an_unassigned_court_leaves_department_judge_and_dates_out_of_the_caption() {
        let mut m = matter();
        m.department.clear();
        m.judicial_officer = " ".into();
        m.filed_on.clear();
        assert!(m.missing().is_empty(), "{:?}", m.missing());
        let caption = compose(&m, &filing(), CaptionStyle::Trial);
        assert_eq!(caption.case, ["Case No. 00CV000000", "NOTICE"]);
        m.filed_on = "2026-02-02".into();
        assert_eq!(
            compose(&m, &filing(), CaptionStyle::Trial).case,
            [
                "Case No. 00CV000000",
                "NOTICE",
                "Action Filed: February 2, 2026",
            ]
        );
    }

    #[test]
    fn a_washington_infraction_caption_keeps_only_the_declared_hearing_and_footer_details() {
        let mut m = matter();
        m.department = " Courtroom 8 ".into();
        m.counsel.bar_jurisdiction = "WA".into();
        let mut f = filing();
        f.footer_title = " ".into();
        f.hearing_date = Some("2026-03-02".into());
        assert!(f.missing("WA").is_empty());
        assert_eq!(f.missing("CA"), ["footer_title"]);
        let caption = compose(&m, &f, CaptionStyle::Trial);
        assert!(caption.case.iter().any(|line| line == "Courtroom 8"));
        assert!(caption
            .case
            .iter()
            .any(|line| line == "Hearing Date: March 2, 2026"));
        assert!(caption
            .case
            .iter()
            .all(|line| !line.starts_with("Trial Date")));
        assert!(caption.counsel.iter().any(|line| line == "WSBA No. 000000"));
        let paper = crate::paper::parse(&format!("{}# Notice\n", caption.to_fence())).unwrap();
        assert_eq!(paper.footer(), None);
    }

    #[test]
    fn a_complete_matter_and_filing_miss_nothing() {
        assert!(matter().missing().is_empty());
        assert!(filing().missing("CA").is_empty());
    }

    #[test]
    fn each_missing_field_is_named_by_its_manifest_path() {
        let mut m = matter();
        m.counsel.email = " ".into();
        m.filed_on = "2026-02-30".into();
        m.parties.truncate(1);
        assert_eq!(
            m.missing(),
            ["matter.filed_on", "matter.parties", "matter.counsel.email"]
        );
        let none = Filing::default();
        assert_eq!(none.missing("CA"), ["caption_title", "footer_title"]);
    }

    #[test]
    fn a_pro_per_block_needs_no_bar_number() {
        let mut m = matter();
        m.counsel.pro_per = true;
        m.counsel.bar_number.clear();
        m.counsel.bar_jurisdiction.clear();
        assert!(m.missing().is_empty());
        let lines = compose(&m, &filing(), CaptionStyle::Trial).counsel;
        assert_eq!(lines[0], "Pat Sample");
        assert_eq!(lines.last().unwrap(), "Plaintiff A CORP, in pro per");
    }

    #[test]
    fn the_counsel_block_prints_the_bar_on_its_own_line_for_its_jurisdiction() {
        let caption = compose(&matter(), &filing(), CaptionStyle::Trial);
        assert_eq!(caption.counsel.len(), 8);
        assert_eq!(caption.counsel[0], "Pat Sample, Esq.");
        assert_eq!(caption.counsel[1], "SBN 000000");
        assert_eq!(caption.counsel[7], "Attorney for Plaintiff A CORP");
        let mut nv = matter();
        nv.counsel.bar_jurisdiction = "Nevada".into();
        assert_eq!(
            compose(&nv, &filing(), CaptionStyle::Trial).counsel[1],
            "Nevada Bar No. 000000"
        );
    }

    #[test]
    fn parties_print_each_role_once_with_the_versus_line_between() {
        assert_eq!(
            compose(&matter(), &filing(), CaptionStyle::Trial).parties,
            [
                "A CORP,",
                "Plaintiff,",
                "v.",
                "B CORP,",
                "C CORP,",
                "Defendants."
            ]
        );
    }

    #[test]
    fn dates_print_as_a_court_writes_them_and_bad_dates_are_refused() {
        assert_eq!(
            display_date("2026-08-14").as_deref(),
            Some("August 14, 2026")
        );
        assert_eq!(
            display_date("2028-02-29").as_deref(),
            Some("February 29, 2028")
        );
        assert_eq!(display_date("2026-02-29"), None);
        assert_eq!(display_date("14 August 2026"), None);
        assert_eq!(display_date("2026-13-01"), None);
    }

    #[test]
    fn the_date_line_writes_the_ordinal_the_court_prints() {
        assert_eq!(
            date_line("2026-11-11").as_deref(),
            Some("Dated this 11th day of November, 2026.")
        );
        assert_eq!(
            date_line("2026-08-01").as_deref(),
            Some("Dated this 1st day of August, 2026.")
        );
        assert_eq!(
            date_line("2027-01-22").as_deref(),
            Some("Dated this 22nd day of January, 2027.")
        );
        assert_eq!(
            date_line("2026-10-23").as_deref(),
            Some("Dated this 23rd day of October, 2026.")
        );
        assert_eq!(
            date_line("2026-12-13").as_deref(),
            Some("Dated this 13th day of December, 2026.")
        );
        assert_eq!(
            date_line("2026-10-31").as_deref(),
            Some("Dated this 31st day of October, 2026.")
        );
        assert_eq!(date_line("2026-02-30"), None);
        assert_eq!(date_line("14 August 2026"), None);
        assert_eq!(date_line(""), None);
    }

    #[test]
    fn the_right_cell_runs_case_filing_title_hearing_then_dates() {
        let mut f = filing();
        f.hearing_date = Some("2026-08-14".into());
        let caption = compose(&matter(), &f, CaptionStyle::Trial);
        assert_eq!(
            caption.case,
            [
                "Case No. 00CV000000",
                "Dept. 12",
                "Judge: Hon. Sample Jurist",
                "NOTICE",
                "Hearing Date: August 14, 2026",
                "Time: __________",
                "Reservation ID: __________",
                "Action Filed: February 2, 2026",
            ]
        );
        assert_eq!(caption.footer.as_deref(), Some("NOTICE"));
    }

    #[test]
    fn a_filing_without_a_hearing_prints_no_hearing_lines() {
        let caption = compose(&matter(), &filing(), CaptionStyle::Trial);
        assert!(caption.case.iter().all(|l| !l.contains("Hearing")));
    }

    /// LAW-327: a Washington superior-court caption — "In re the Marriage
    /// of", each side introduced by its role, `No.` with a fill line before
    /// the clerk assigns a number, no trial-court dates, and counsel's office
    /// in the footer instead of a block above the court's title.
    #[test]
    fn a_washington_caption_is_in_re_with_no_and_counsel_in_the_footer() {
        let mut m = matter();
        m.court = vec!["SUPERIOR COURT OF WASHINGTON, COUNTY OF SAMPLE".into()];
        m.in_re = "the Marriage of".into();
        m.parties = vec![
            party("PAT ONE", "Petitioner"),
            party("SAM TWO", "Respondent"),
        ];
        m.case_number.clear();
        m.department.clear();
        m.judicial_officer.clear();
        m.page_count = true;
        assert!(m.missing().is_empty(), "{:?}", m.missing());
        let caption = compose(&m, &filing(), CaptionStyle::Washington);
        assert!(caption.counsel.is_empty());
        assert_eq!(
            caption.parties,
            [
                "In re the Marriage of:",
                "Petitioner:",
                "PAT ONE",
                "And Respondent:",
                "SAM TWO"
            ]
        );
        assert_eq!(caption.case, ["No. __________", "NOTICE"]);
        assert_eq!(
            caption.office,
            [
                "SAMPLE LAW",
                "1 Example Way",
                "Sampleton, CA 90000",
                "Tel. (000) 555-0100 · pat@example.invalid"
            ]
        );
        assert!(caption.page_count);
        assert_eq!(
            compose(&m, &filing(), CaptionStyle::Trial).case[0],
            "Case No. __________"
        );
    }

    /// Clark County's Clerk wants the page count on every Washington
    /// superior-court paper, so the court's title turns it on without a
    /// manifest flag; another county's paper keeps it off.
    #[test]
    fn a_clark_county_washington_caption_counts_its_pages_without_a_flag() {
        let mut m = matter();
        m.page_count = false;
        m.court = vec![
            "SUPERIOR COURT OF WASHINGTON".into(),
            "COUNTY OF CLARK".into(),
        ];
        assert!(compose(&m, &filing(), CaptionStyle::Washington).page_count);
        m.court = vec!["Superior Court of Washington for Clark County".into()];
        assert!(compose(&m, &filing(), CaptionStyle::Washington).page_count);
        m.court = vec!["SUPERIOR COURT OF WASHINGTON, COUNTY OF SAMPLE".into()];
        assert!(!compose(&m, &filing(), CaptionStyle::Washington).page_count);
        m.court = vec!["EIGHTH JUDICIAL DISTRICT COURT, CLARK COUNTY, NEVADA".into()];
        assert!(!is_clark_county_washington(&m.court));
    }

    #[test]
    fn an_impossible_trial_or_hearing_date_is_named_and_prints_as_a_blank() {
        let mut m = matter();
        m.trial_on = Some("2026-02-30".into());
        assert_eq!(m.missing(), ["matter.trial_on"]);
        let mut f = filing();
        f.hearing_date = Some("2026-02-30".into());
        assert_eq!(f.missing("CA"), ["hearing_date"]);
        let case = compose(&matter(), &f, CaptionStyle::Trial).case;
        assert!(case.contains(&format!("Hearing Date: {FILL}")));
    }

    #[test]
    fn an_in_re_side_names_its_role_once_and_a_solo_counsel_heads_the_footer() {
        let parties = [
            party("SAMPLE ONE", "Petitioner"),
            party("SAMPLE TWO", "Petitioner"),
            party("SAMPLE THREE", "Respondent"),
        ];
        assert_eq!(
            in_re_lines("the Estate of Sample", &parties),
            [
                "In re the Estate of Sample:",
                "Petitioner:",
                "SAMPLE ONE",
                "SAMPLE TWO",
                "And Respondent:",
                "SAMPLE THREE",
            ]
        );
        let mut counsel = matter().counsel;
        counsel.firm.clear();
        assert_eq!(office_lines(&counsel)[0], counsel.name);
    }
}
