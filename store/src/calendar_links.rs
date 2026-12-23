//! Which Google Calendar event mirrors which deadline or task, so the two-way sync can tell an event deleted in Google
//! from one Navigator removed itself (Waleed, 2026-12-08). See `project_calendar_event_link`.
use uuid::Uuid;

use crate::postgres::PostgresDb;

/// What a linked event mirrors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedItem {
    Deadline(Uuid),
    Task(Uuid),
}

impl LinkedItem {
    fn parts(self) -> (&'static str, Uuid) {
        match self {
            Self::Deadline(id) => ("deadline", id),
            Self::Task(id) => ("task", id),
        }
    }
}

/// One recorded link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub event_id: String,
    pub item: LinkedItem,
}

/// Record that `event_id` mirrors `item`, or refresh the record.
///
/// # Errors
/// PostgreSQL refuses the write.
pub async fn record(
    pg: &PostgresDb,
    project_id: Uuid,
    calendar_id: &str,
    event_id: &str,
    item: LinkedItem,
) -> Result<(), sqlx::Error> {
    let (kind, id) = item.parts();
    sqlx::query(
        "INSERT INTO project_calendar_event_link (project_id, calendar_id, event_id, item_kind, item_id) \
         VALUES ($1,$2,$3,$4,$5) ON CONFLICT (calendar_id, event_id) DO UPDATE \
         SET project_id=EXCLUDED.project_id, item_kind=EXCLUDED.item_kind, item_id=EXCLUDED.item_id, \
             seen_at=clock_timestamp()",
    )
    .bind(project_id)
    .bind(calendar_id)
    .bind(event_id)
    .bind(kind)
    .bind(id)
    .execute(pg.pool())
    .await?;
    Ok(())
}

/// Forget an event Navigator removed itself, or one whose deletion in Google has been applied.
///
/// # Errors
/// PostgreSQL refuses the write.
pub async fn forget(pg: &PostgresDb, calendar_id: &str, event_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM project_calendar_event_link WHERE calendar_id=$1 AND event_id=$2")
        .bind(calendar_id)
        .bind(event_id)
        .execute(pg.pool())
        .await?;
    Ok(())
}

/// The links recorded for one matter calendar and one kind of item.
///
/// # Errors
/// PostgreSQL refuses the read.
pub async fn for_calendar(
    pg: &PostgresDb,
    calendar_id: &str,
    deadlines: bool,
) -> Result<Vec<Link>, sqlx::Error> {
    let kind = if deadlines { "deadline" } else { "task" };
    let rows: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT event_id, item_id FROM project_calendar_event_link WHERE calendar_id=$1 AND item_kind=$2 \
         ORDER BY event_id",
    )
    .bind(calendar_id)
    .bind(kind)
    .fetch_all(pg.pool())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(event_id, id)| Link {
            event_id,
            item: if deadlines {
                LinkedItem::Deadline(id)
            } else {
                LinkedItem::Task(id)
            },
        })
        .collect())
}

/// Whether Google holds the later edit: the event changed in Google after the item last changed in Navigator. An
/// event with no recorded change time never wins (Waleed, 2026-12-08: the latest edit wins).
#[must_use]
pub fn google_is_newer(
    google: Option<chrono::DateTime<chrono::Utc>>,
    navigator: Option<chrono::DateTime<chrono::Utc>>,
) -> bool {
    google
        .zip(navigator)
        .is_some_and(|(google, navigator)| google > navigator)
}

/// The note an item carries once its event was deleted in Google Calendar.
#[must_use]
pub fn deleted_note(at: chrono::DateTime<chrono::Utc>, zone: chrono_tz::Tz) -> String {
    format!(
        "Deleted in Google Calendar on {}.",
        at.with_timezone(&zone).format("%b %-d, %Y")
    )
}

/// Notes with `note` added on its own paragraph.
#[must_use]
pub fn with_note(notes: Option<&str>, note: &str) -> String {
    match notes.map(str::trim).filter(|notes| !notes.is_empty()) {
        Some(notes) => format!("{notes}\n\n{note}"),
        None => note.to_string(),
    }
}

/// An event description as plain text. Google Calendar on the web saves an edited description as simple HTML.
#[must_use]
pub fn plain_text(description: &str) -> String {
    const TAGS: [&str; 9] = [
        "<br", "<p>", "<p ", "<div", "<b>", "<i>", "<u>", "<a ", "<span",
    ];
    let lower = description.to_ascii_lowercase();
    if !TAGS.iter().any(|tag| lower.contains(tag)) {
        return description.replace("\r\n", "\n");
    }
    let mut text = String::with_capacity(description.len());
    let mut rest = description;
    while let Some(open) = rest.find('<') {
        text.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('>') else {
            text.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let tag = rest[open + 1..open + close].trim().to_ascii_lowercase();
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or_default();
        if name == "br" || (tag.starts_with('/') && matches!(name, "p" | "div" | "li")) {
            text.push('\n');
        }
        rest = &rest[open + close + 1..];
    }
    text.push_str(rest);
    text.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

pub(crate) fn ambiguous_sources(
    events: &[cloud::calendar::StoredEvent],
    source: impl Fn(&cloud::calendar::StoredEvent) -> Option<Uuid>,
) -> std::collections::BTreeSet<Uuid> {
    let mut seen = std::collections::BTreeSet::new();
    events
        .iter()
        .filter_map(source)
        .filter(|id| !seen.insert(*id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_description_edited_on_the_web_reads_as_plain_text() {
        assert_eq!(plain_text("a < b\r\nc"), "a < b\nc");
        assert_eq!(
            plain_text("Notes: call the clerk<br>then file<br/>&amp; serve</p><p>x</p>"),
            "Notes: call the clerk\nthen file\n& serve\nx\n"
        );
    }

    #[test]
    fn the_later_edit_wins_and_an_unknown_time_never_does() {
        let earlier = chrono::DateTime::from_timestamp(1_000, 0);
        let later = chrono::DateTime::from_timestamp(2_000, 0);
        assert!(google_is_newer(later, earlier));
        assert!(!google_is_newer(earlier, later));
        assert!(!google_is_newer(None, earlier));
        assert_eq!(
            with_note(Some(" Two pages. "), "Gone."),
            "Two pages.\n\nGone."
        );
        assert_eq!(with_note(None, "Gone."), "Gone.");
        let at = chrono::DateTime::from_timestamp(1_796_700_000, 0).unwrap();
        assert!(deleted_note(at, chrono_tz::America::New_York)
            .starts_with("Deleted in Google Calendar on "));
    }

    #[test]
    fn a_description_cut_off_inside_a_tag_keeps_its_words() {
        assert_eq!(
            plain_text("Bring notes<br>Room 2 <a hre"),
            "Bring notes\nRoom 2 <a hre"
        );
    }
}
