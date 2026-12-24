//! The workbench's upcoming Deadlines table across the caller's visible open
//! matters. Court appearances stay on the Project calendar; this table lists
//! obligations from today forward.

use chrono::{DateTime, FixedOffset};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// Upcoming Deadlines shown on one workbench page.
pub const PER_PAGE: u64 = 10;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    id: String,
    project_code: String,
    project_name: String,
    title: String,
    due: DateTime<FixedOffset>,
    civil_label: Option<String>,
    authority: String,
    notes: String,
}

impl Entry {
    /// The due date alone, for the Active list's "Next due" column.
    pub fn due_label(&self) -> String {
        self.civil_label
            .clone()
            .unwrap_or_else(|| self.due.format("%Y-%m-%d %H:%M %:z").to_string())
    }
}

/// Upcoming open Deadlines on visible open matters, one `page[deadline_offset]`
/// at a time. Returns the rows, the offset actually read, and the match total.
#[cfg(feature = "server")]
pub(super) async fn load(
    projects: &[store::projects::Project],
    today: chrono::NaiveDate,
    offset: u64,
) -> Result<(Vec<Entry>, u64, u64), ServerFnError> {
    let open: std::collections::HashMap<uuid::Uuid, &store::projects::Project> = projects
        .iter()
        .filter(|project| project.status == "open")
        .map(|project| (project.id, project))
        .collect();
    let ids: Vec<uuid::Uuid> = open.keys().copied().collect();
    let page_rows = store::project_deadlines::upcoming_page_for_projects(
        &ids,
        today,
        i64::try_from(PER_PAGE).unwrap_or(10),
        i64::try_from(offset).unwrap_or(i64::MAX),
    )
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "dashboard: open deadlines failed");
        dioxus_fullstack_core::FullstackContext::commit_http_status(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            None,
        );
        ServerFnError::new("Could not load Deadlines")
    })?;
    let mut entries = Vec::with_capacity(page_rows.rows.len());
    for row in page_rows.rows {
        let project = open[&row.project_id];
        let due = DateTime::parse_from_rfc3339(&row.due_at)
            .map_err(|_| ServerFnError::new("A Deadline has an unreadable due date"))?;
        entries.push(Entry {
            id: row.id.to_string(),
            project_code: project.code.clone(),
            project_name: project.name.clone(),
            title: row.title.unwrap_or_else(|| {
                if row.calendar_role == "hearing" {
                    "Hearing".into()
                } else {
                    "Deadline".into()
                }
            }),
            due: row
                .due_on
                .as_ref()
                .map_or(due, |day| due.with_timezone(&day.timezone).fixed_offset()),
            civil_label: row
                .due_on
                .as_ref()
                .map(store::project_deadlines::DueOn::display_date),
            authority: if row.authority.trim().is_empty() {
                crate::project_deadlines::authority_kind_label(&row.authority_kind).into()
            } else {
                row.authority
            },
            notes: notes(row.description.unwrap_or_default()),
        });
    }
    let offset = u64::try_from(page_rows.offset).unwrap_or(0);
    let total = u64::try_from(page_rows.total).unwrap_or(0);
    Ok((entries, offset, total))
}

/// A proposal's description is JSON; show only the note a lawyer wrote.
#[cfg(feature = "server")]
fn notes(description: String) -> String {
    serde_json::from_str::<serde_json::Value>(&description)
        .ok()
        .filter(|value| value.get("deadline_proposal").is_some())
        .map_or(description, |value| {
            value["notes"].as_str().unwrap_or_default().to_owned()
        })
}

#[component]
pub fn WorkbenchDeadlines(
    entries: Vec<Entry>,
    page: u64,
    total_pages: u64,
    status: String,
    sort: String,
    dir: String,
    project_page: u64,
) -> Element {
    rsx! {
        section { id: "workbench-deadlines", class: "project-deadlines", aria_labelledby: "workbench-deadlines-title",
            h2 { id: "workbench-deadlines-title", "Upcoming deadlines" }
            if entries.is_empty() {
                p { class: "nav-muted", "No upcoming Deadlines on your open matters." }
            } else {
                div { class: "nav-table-wrap",
                    table { class: "nav-table upcoming-deadlines-table",
                        thead { tr {
                            th { scope: "col", "Due" }
                            th { scope: "col", "Deadline" }
                            th { scope: "col", "Project" }
                            th { scope: "col", "Authority" }
                            th { scope: "col", "Notes" }
                        } }
                        tbody {
                            for entry in entries.iter() {
                                tr { key: "{entry.id}",
                                    td { "{entry.due_label()}" }
                                    td { a { href: "/app/projects/{entry.project_code}/deadlines#deadline-{entry.id}", "{entry.title}" } }
                                    td { a { href: "/app/projects/{entry.project_code}", "{entry.project_name}" } }
                                    td { "{entry.authority}" }
                                    td { "{entry.notes}" }
                                }
                            }
                        }
                    }
                }
                DeadlinePagination { page, total_pages, status, sort, dir, project_page }
            }
        }
    }
}

#[component]
fn DeadlinePagination(
    page: u64,
    total_pages: u64,
    status: String,
    sort: String,
    dir: String,
    project_page: u64,
) -> Element {
    let project_offset = project_page
        .saturating_sub(1)
        .saturating_mul(super::PROJECTS_PER_PAGE as u64);
    rsx! {
        crate::components::Pagination {
            current: u32::try_from(page).unwrap_or(u32::MAX),
            total: u32::try_from(total_pages.max(1)).unwrap_or(u32::MAX),
            page_size: u32::try_from(PER_PAGE).unwrap_or(u32::MAX),
            base_path: "/app/lawyer".to_string(),
            extra_query: vec![
                ("status".to_string(), status),
                ("sort".to_string(), sort),
                ("dir".to_string(), dir),
                ("page[offset]".to_string(), project_offset.to_string()),
            ],
            page_param: Some("page[deadline_offset]".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, due: &str) -> Entry {
        Entry {
            id: id.into(),
            project_code: "synthetic-matter".into(),
            project_name: "Synthetic matter".into(),
            title: format!("Due {id}"),
            due: DateTime::parse_from_rfc3339(due).unwrap(),
            civil_label: None,
            authority: "Synthetic scheduling order".into(),
            notes: "Moves to May 6 if the order is entered.".into(),
        }
    }

    #[test]
    fn upcoming_deadline_table_orders_and_links_rows() {
        let entries = vec![
            entry("a", "2028-05-05T12:00:00Z"),
            entry("b", "2028-05-20T12:00:00Z"),
        ];
        let html = dioxus_ssr::render_element(rsx! {
            WorkbenchDeadlines {
                entries,
                page: 1,
                total_pages: 3,
                status: "open".to_string(),
                sort: "project".to_string(),
                dir: "asc".to_string(),
                project_page: 2,
            }
        });
        for expected in [
            "Upcoming deadlines",
            "href=\"/app/projects/synthetic-matter/deadlines#deadline-a\"",
            "Page 1 of 3",
            "href=\"/app/lawyer?dir=asc&#38;page%5Boffset%5D=10&#38;sort=project&#38;status=open&#38;page%5Bdeadline_offset%5D=10\"",
            "Synthetic scheduling order",
            "Moves to May 6 if the order is entered.",
        ] {
            assert!(html.contains(expected), "missing {expected}");
        }
    }

    #[test]
    fn no_open_deadlines_names_its_empty_state() {
        let html = dioxus_ssr::render_element(rsx! { WorkbenchDeadlines {
            entries: vec![], page: 1, total_pages: 1,
            status: "open".to_string(), sort: "date".to_string(),
            dir: "asc".to_string(), project_page: 1,
        } });
        assert!(html.contains("No upcoming Deadlines on your open matters."));
    }

    #[test]
    fn a_civil_label_replaces_the_timestamp_and_a_huge_page_stays_in_range() {
        let mut row = entry("c", "2028-05-06T17:00:00-07:00");
        row.civil_label = Some("Wednesday, 6 May 2028".into());
        assert_eq!(row.due_label(), "Wednesday, 6 May 2028");
        let html = dioxus_ssr::render_element(rsx! {
            WorkbenchDeadlines {
                entries: vec![row],
                page: u64::from(u32::MAX) + 1,
                total_pages: u64::from(u32::MAX) + 1,
                status: "open".to_string(),
                sort: "date".to_string(),
                dir: "asc".to_string(),
                project_page: u64::MAX,
            }
        });
        assert!(html.contains("Wednesday, 6 May 2028"));
        assert!(html.contains("Page 4294967295 of 4294967295"));
    }

    #[cfg(feature = "server")]
    #[test]
    fn proposal_notes_keep_the_lawyer_text_and_leave_other_descriptions_alone() {
        assert_eq!(notes("Moves to May 6.".into()), "Moves to May 6.");
        assert_eq!(
            notes(r#"{"deadline_proposal":true,"notes":"Lawyer note"}"#.into()),
            "Lawyer note"
        );
        assert_eq!(notes(r#"{"deadline_proposal":true}"#.into()), "");
        assert_eq!(notes(r#"{"other":1}"#.into()), r#"{"other":1}"#);
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn the_workbench_page_names_hearings_blank_authority_and_proposal_notes() {
        use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};

        with_postgres(async {
            let (empty, offset, total) = load(
                &[],
                chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
                99,
            )
            .await
            .unwrap();
            assert!(empty.is_empty());
            assert_eq!((offset, total), (0, 0));

            let db = store::application_store::ApplicationStore::uninitialized();
            let (firm_id, _) = seed_firm_with_new_brand(&db, "neon").await;
            let open = seed_project_on_firm(&db, Some(firm_id), "Open deadlines").await;
            let mut closed = seed_project_on_firm(&db, Some(firm_id), "Closed deadlines").await;
            closed.status = "closed".into();
            store::project_deadlines::create(
                &db,
                &store::project_deadlines::NewDeadline {
                    project_id: open.id,
                    title: None,
                    description: Some(
                        r#"{"deadline_proposal":true,"notes":"Confirm the call"}"#.into(),
                    ),
                    due_at: "2028-05-06T15:00:00Z".into(),
                    due_on: None,
                    hearing: None,
                    effort_minutes: None,
                    authority_kind: "court_order".into(),
                    authority: "   ".into(),
                    source: "lawyer".into(),
                    source_document_id: None,
                    owner_person_id: None,
                    calendar_role: "hearing".into(),
                    category: Some("hearing".into()),
                    internal_lead_days: None,
                    client_lead_days: None,
                    replay_key: None,
                    filing: None,
                },
            )
            .await
            .unwrap();
            store::project_deadlines::create(
                &db,
                &store::project_deadlines::NewDeadline {
                    project_id: open.id,
                    title: None,
                    description: None,
                    due_at: "2028-06-01T15:00:00Z".into(),
                    due_on: None,
                    hearing: None,
                    effort_minutes: None,
                    authority_kind: "court_order".into(),
                    authority: "Standing order".into(),
                    source: "lawyer".into(),
                    source_document_id: None,
                    owner_person_id: None,
                    calendar_role: "firm".into(),
                    category: Some("court".into()),
                    internal_lead_days: None,
                    client_lead_days: None,
                    replay_key: None,
                    filing: None,
                },
            )
            .await
            .unwrap();
            let named = store::project_deadlines::create(
                &db,
                &store::project_deadlines::NewDeadline {
                    project_id: open.id,
                    title: Some("File the response".into()),
                    description: Some("Bring the exhibit.".into()),
                    due_at: "2028-05-20T15:00:00Z".into(),
                    due_on: None,
                    hearing: None,
                    effort_minutes: None,
                    authority_kind: "statute".into(),
                    authority: "RCW 4.16".into(),
                    source: "lawyer".into(),
                    source_document_id: None,
                    owner_person_id: None,
                    calendar_role: "firm".into(),
                    category: Some("court".into()),
                    internal_lead_days: None,
                    client_lead_days: None,
                    replay_key: None,
                    filing: None,
                },
            )
            .await
            .unwrap();
            let today = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
            let (entries, offset, total) = load(&[open.clone(), closed], today, 0).await.unwrap();
            assert_eq!(total, 3);
            assert_eq!(offset, 0);
            assert_eq!(entries[0].title, "Hearing");
            assert_eq!(entries[0].authority, "Court order");
            assert_eq!(entries[0].notes, "Confirm the call");
            assert_eq!(entries[0].project_code, open.code);
            assert!(entries[0].civil_label.is_none());
            assert_eq!(entries[1].id, named.id.to_string());
            assert_eq!(entries[1].title, "File the response");
            assert_eq!(entries[1].notes, "Bring the exhibit.");
            assert_eq!(entries[1].authority, "RCW 4.16");
            assert_eq!(entries[2].title, "Deadline");
            assert_eq!(entries[2].authority, "Standing order");
            assert!(entries.iter().all(|entry| entry.project_code == open.code));

            // PostgreSQL holds a day without end, which no reader can place on a calendar.
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            sqlx::query("UPDATE project_deadlines SET due_at = 'infinity' WHERE id = $1")
                .bind(named.id)
                .execute(pg.pool())
                .await
                .unwrap();
            let endless = load(std::slice::from_ref(&open), today, 0).await;
            assert!(endless
                .err()
                .unwrap()
                .to_string()
                .contains("unreadable due date"));

            store::test_support::hide_table(&pg, "project_deadlines").await;
            let refused = crate::workspace_agenda::server_harness::serve(
                crate::people::ViewerRole::Admin,
                None,
                "",
                db.clone(),
                async {
                    load(std::slice::from_ref(&open), today, 0)
                        .await
                        .map(|_| ())
                },
            )
            .await;
            store::test_support::restore_table(&pg, "project_deadlines").await;
            assert!(refused
                .unwrap_err()
                .to_string()
                .contains("Could not load Deadlines"));
        })
        .await;
    }
}
