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
        let Some(project) = open.get(&row.project_id) else {
            continue;
        };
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
            "Offset 0",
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
}
