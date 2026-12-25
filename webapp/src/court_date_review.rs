//! The Project lawyer's proposed court dates and their exact source pages.
//!
//! The queue is server-rendered: every proposal, its sources, and, for a
//! lawyer who may decide, native Confirm and Return forms posting to the
//! Project's court-date-proposals endpoint with the CSRF token. The
//! `<court-date-review>` script is an optional workbench (keyboard movement,
//! evidence crops) that replaces the server-rendered detail when it loads.
use crate::components::citation_highlight::citation_highlight_assets;
use crate::components::{StatusCell, StatusStrip};
use crate::keyboard::{court_date_shortcuts, PageShortcuts};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// One proposal's source, as the server-rendered queue shows it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
pub struct CourtDateSource {
    pub role: String,
    /// The filed record's name or the Authority's citation, when known.
    pub label: String,
    /// The original page, when this viewer may open it.
    pub href: Option<String>,
    /// A filed clerk email's exact excerpt.
    pub excerpt: Option<String>,
}

/// One proposal in the server-rendered queue.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
pub struct CourtDateRow {
    pub id: String,
    pub revision: i64,
    /// `pending`, `returned`, `approved`, or `published`.
    pub status: String,
    pub kind: String,
    pub title: String,
    pub when: String,
    /// Why a returned proposal came back.
    pub reason: Option<String>,
    /// Why a proposal cannot be confirmed as it stands.
    pub problem: Option<String>,
    /// A court setting is confirmed only as the operative setting.
    pub court_setting: bool,
    pub sources: Vec<CourtDateSource>,
}

#[component]
pub fn CourtDateReview(
    project_id: String,
    project_code: String,
    csrf: String,
    #[props(default)] supervised: bool,
    #[props(default)] rows: Vec<CourtDateRow>,
) -> Element {
    let endpoint = format!("/app/api/projects/{project_id}/court-date-proposals");
    let pending = rows.iter().filter(|row| row.status == "pending").count();
    rsx! {
        {citation_highlight_assets()}
        document::Stylesheet { href: "/public/css/court-date-review.css" }
        document::Script { src: "/public/js/court-date-review.js", defer: true }
        PageShortcuts { shortcuts: court_date_shortcuts(supervised) }
        court-date-review {
            "data-endpoint": "{endpoint}",
            "data-csrf": "{csrf}",
            "data-project-code": "{project_code}",
            "data-supervised": "{supervised}",
            header { class: "court-review__heading",
                h2 { "Court date review" }
                StatusStrip { cells: vec![StatusCell::new("Pending", pending.to_string())] }
            }
            div { "data-queue-views": "true", class: "court-review__actions" }
            div { class: "court-review__grid",
                nav { "aria-label": "Proposed dates", "data-queue": "true" }
                section { "aria-label": "Selected proposal", "data-detail": "true",
                    if rows.is_empty() {
                        p { "No court dates to review." }
                    }
                    for row in rows {
                        CourtDateProposal { row, endpoint: endpoint.clone(), csrf: csrf.clone(), decide: !supervised }
                    }
                }
            }
            p { "data-message": "true", role: "status", aria_live: "polite" }
            p { class: "court-review__keys nav-muted",
                span { kbd { "J" } " / " kbd { "K" } " Move" }
                span { kbd { "R" } " Record" }
                if !supervised { span { kbd { "A" } " Authority" } }
                span { kbd { "?" } " Shortcuts" }
            }
            dialog { "aria-label": "Court date review", "data-review-dialog": "true" }
        }
    }
}

/// One proposal with its sources and, while it is pending, the decisions.
#[component]
fn CourtDateProposal(row: CourtDateRow, endpoint: String, csrf: String, decide: bool) -> Element {
    let action = format!("{endpoint}/{}", row.id);
    let confirm = if row.court_setting {
        "Confirm operative hearing setting"
    } else {
        "Confirm date"
    };
    rsx! {
        article { class: "court-review__proposal", id: "proposal-{row.id}",
            small { "{row.kind} · {row.status}" }
            h3 { class: "court-review__date", "{row.when}" }
            p { "{row.title}" }
            if let Some(reason) = &row.reason {
                h4 { "Returned for correction" }
                p { "{reason}" }
            }
            for source in row.sources.iter() {
                section { class: "court-review__source",
                    h4 { "{source.role}" }
                    if !source.label.is_empty() { p { "{source.label}" } }
                    if let Some(excerpt) = &source.excerpt { blockquote { "{excerpt}" } }
                    if let Some(href) = &source.href {
                        a { class: "nav-link", href: "{href}", "Open the original page" }
                    } else if source.excerpt.is_none() {
                        p { class: "nav-muted", "Source available to the reviewing lawyer." }
                    }
                }
            }
            if let Some(problem) = &row.problem { p { "{problem}" } }
            if decide && row.status == "pending" {
                form { class: "court-review__actions", method: "post", action: "{action}/confirm",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    input { r#type: "hidden", name: "revision", value: "{row.revision}" }
                    if row.court_setting {
                        label {
                            input { class: "nav-checkbox", r#type: "checkbox", name: "operative_setting", value: "true", required: true }
                            " The setting is operative: service and origin are verified."
                        }
                    }
                    button { r#type: "submit", class: "nav-btn nav-btn--primary", "{confirm}" }
                    small { class: "court-review__calendar-note nav-muted",
                        "Confirmed dates appear on the matter’s shared calendar after the next sync."
                    }
                }
                form { class: "court-review__actions", method: "post", action: "{action}/return",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    input { r#type: "hidden", name: "revision", value: "{row.revision}" }
                    label { r#for: "return-{row.id}", "What needs correction?" }
                    textarea { class: "nav-input", id: "return-{row.id}", name: "reason", required: true }
                    button { r#type: "submit", class: "nav-btn nav-btn--secondary", "Return for correction" }
                }
            }
        }
    }
}

/// Load the Project's court-date queue when the review view is `shown` and
/// the viewer may review it; otherwise none. The same scope and source
/// visibility as `GET /app/api/projects/{id}/court-date-proposals`.
///
/// # Errors
///
/// A participation, proposal, or source read failed.
#[cfg(feature = "server")]
pub async fn load_rows(
    application_store: &store::application_store::ApplicationStore,
    role: store::persons::Role,
    person: Option<uuid::Uuid>,
    project: uuid::Uuid,
    shown: bool,
) -> Result<Vec<CourtDateRow>, String> {
    use store::deadline_proposals as proposals;
    let Some(person) = person.filter(|_| shown) else {
        return Ok(Vec::new());
    };
    if !proposals::may_review(application_store, role, person, project).await? {
        return Ok(Vec::new());
    }
    let lawyer = role.is_lawyer_tier();
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(|e| e.to_string())?;
    let rows = proposals::list(&pg, project)
        .await
        .map_err(|e| e.to_string())?;
    let labels = proposals::source_labels(&pg, project, &rows, lawyer)
        .await
        .map_err(|e| e.to_string())?;
    let available = proposals::available_evidence(&pg, project, lawyer)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .iter()
        .map(|proposal| row(proposal, project, lawyer, &labels, &available))
        .collect())
}

#[cfg(feature = "server")]
fn row(
    proposal: &store::deadline_proposals::Proposal,
    project: uuid::Uuid,
    lawyer: bool,
    labels: &store::deadline_proposals::SourceLabels,
    available: &std::collections::HashMap<(uuid::Uuid, i64, usize), bool>,
) -> CourtDateRow {
    use model::deadline_proposals::{Kind, Role, Status};
    let draft = &proposal.draft;
    let sources = draft
        .evidence
        .iter()
        .enumerate()
        .map(|(index, source)| {
            let role = match source.role {
                Role::SignedOrder => "Signed order",
                Role::Trigger => "Trigger",
                Role::Authority => "Governing authority",
                Role::HearingNotice => "Filed hearing notice",
                Role::ProofOfService => "Proof of service",
                Role::CourtCalendar => "Court calendar",
                Role::ClerkConfirmation => "Clerk confirmation",
            };
            if source.role.requires_lawyer() && !lawyer {
                return CourtDateSource {
                    role: role.into(),
                    ..CourtDateSource::default()
                };
            }
            let label = labels
                .get(&(
                    source.role == Role::Authority,
                    source.id,
                    source.sha256_hex.clone(),
                ))
                .cloned()
                .unwrap_or_default();
            let href = (source.role != Role::ClerkConfirmation
                && available.contains_key(&(proposal.id, proposal.revision, index)))
            .then(|| {
                format!(
                    "/app/api/projects/{project}/court-date-proposals/{}/evidence/{index}?revision={}",
                    proposal.id, proposal.revision
                )
            });
            CourtDateSource {
                role: role.into(),
                label,
                href,
                excerpt: source.excerpt.clone(),
            }
        })
        .collect();
    CourtDateRow {
        id: proposal.id.to_string(),
        revision: proposal.revision,
        status: match proposal.status {
            Status::Pending => "pending",
            Status::Returned => "returned",
            Status::Approved => "approved",
            Status::Published => "published",
        }
        .into(),
        kind: match draft.kind {
            Kind::CourtSetting => "Court setting",
            Kind::Reported => "Unverified hearing date",
            Kind::SignedOrder => "Express date",
            Kind::Calculated => "Calculated date",
        }
        .into(),
        title: draft.title.clone(),
        when: when(draft),
        reason: proposal.reason.clone(),
        problem: draft.reviewed_due().err().map(str::to_owned),
        court_setting: draft.kind == Kind::CourtSetting,
        sources,
    }
}

/// The proposed date in the proposal's own timezone.
#[cfg(feature = "server")]
fn when(draft: &store::deadline_proposals::Draft) -> String {
    let zone = draft.timezone;
    let at = match (draft.due_on, draft.due_at) {
        (Some(day), _) => {
            let cutoff = draft
                .cutoff
                .map(|cutoff| format!(" · Cutoff {}", cutoff.format("%-I:%M %p")))
                .unwrap_or_default();
            format!("{} · All day{cutoff}", day.format("%B %-d, %Y"))
        }
        (None, Some(at)) => at
            .with_timezone(&zone)
            .format("%B %-d, %Y · %-I:%M %p")
            .to_string(),
        (None, None) => "Date unavailable".into(),
    };
    let location = draft
        .hearing
        .as_ref()
        .and_then(|hearing| hearing.location.as_deref())
        .map(|location| format!(" · {location}"))
        .unwrap_or_default();
    format!("{at} · {zone}{location}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(supervised: bool, rows: Vec<CourtDateRow>) -> String {
        let mut dom = VirtualDom::new_with_props(
            CourtDateReview,
            CourtDateReviewProps {
                project_id: "synthetic-project".into(),
                project_code: "sample-litigation".into(),
                csrf: "test-token".into(),
                supervised,
                rows,
            },
        );
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    fn setting() -> CourtDateRow {
        CourtDateRow {
            id: "proposal-1".into(),
            revision: 3,
            status: "pending".into(),
            kind: "Court setting".into(),
            title: "Hearing on the motion".into(),
            when: "March 4, 2030 · 9:00 AM · America/Los_Angeles".into(),
            court_setting: true,
            sources: vec![CourtDateSource {
                role: "Filed hearing notice".into(),
                label: "notice.pdf".into(),
                href: Some("/app/api/projects/synthetic-project/court-date-proposals/proposal-1/evidence/0?revision=3".into()),
                excerpt: None,
            }],
            ..CourtDateRow::default()
        }
    }

    #[test]
    fn court_review_renders_the_project_endpoint_scoped_shortcuts_and_inert_dialog() {
        let html = render(false, Vec::new());
        for expected in [
            "/app/api/projects/synthetic-project/court-date-proposals",
            "test-token",
            "Proposed dates",
            "Selected proposal",
            "nav-status-strip",
            "Mod+Enter",
            "data-review-dialog",
            "No court dates to review.",
        ] {
            assert!(html.contains(expected), "{html}");
        }
    }

    #[test]
    fn a_pending_proposal_carries_native_decisions_on_its_revision() {
        let html = render(false, vec![setting()]);
        for expected in [
            r#"action="/app/api/projects/synthetic-project/court-date-proposals/proposal-1/confirm""#,
            r#"action="/app/api/projects/synthetic-project/court-date-proposals/proposal-1/return""#,
            r#"name="revision" value="3""#,
            r#"name="operative_setting""#,
            r#"name="_csrf" value="test-token""#,
            "Confirm operative hearing setting",
            "notice.pdf",
            "evidence/0?revision=3",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
    }

    #[cfg(feature = "server")]
    fn proposal(
        kind: &str,
        status: &str,
        when: serde_json::Value,
    ) -> store::deadline_proposals::Proposal {
        let source = |role: &str| {
            serde_json::json!({
                "role": role, "id": uuid::Uuid::nil(), "sha256_hex": "ab", "page": 1,
            })
        };
        let mut value: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": uuid::Uuid::nil(), "project_id": uuid::Uuid::nil(), "revision": 2,
                "status": status, "deadline_id": null, "reviewer_id": null, "reviewed_at": null,
                "reason": null, "kind": kind, "title": "Synthetic hearing",
                "timezone": "America/Los_Angeles", "due_on": null, "due_at": null, "cutoff": null,
                "category": null, "calendar_role": null, "hearing": null, "calculation": null,
                "evidence": [
                    source("hearing_notice"), source("authority"),
                    {"role": "clerk_confirmation", "id": uuid::Uuid::nil(), "sha256_hex": "cd",
                     "page": 1, "excerpt": "Synthetic clerk note"},
                ],
            }))
            .unwrap();
        let changes: serde_json::Map<_, _> = serde_json::from_value(when).unwrap();
        value.extend(changes);
        serde_json::from_value(value.into()).unwrap()
    }

    #[cfg(feature = "server")]
    #[test]
    fn every_source_role_reads_in_words() {
        let source = |role: &str| serde_json::json!({"role": role, "id": uuid::Uuid::nil(), "sha256_hex": "ab", "page": 1});
        let ordered = proposal(
            "signed_order",
            "pending",
            serde_json::json!({
                "due_on": "2030-03-04",
                "evidence": [
                    source("signed_order"), source("trigger"),
                    source("proof_of_service"), source("court_calendar"),
                ],
            }),
        );
        let available = (0..4)
            .map(|index| ((uuid::Uuid::nil(), 2, index), true))
            .collect();
        let lawyer = row(
            &ordered,
            uuid::Uuid::nil(),
            true,
            &store::deadline_proposals::SourceLabels::default(),
            &available,
        );
        let roles: Vec<_> = lawyer.sources.iter().map(|s| s.role.as_str()).collect();
        assert_eq!(
            roles,
            [
                "Signed order",
                "Trigger",
                "Proof of service",
                "Court calendar"
            ]
        );
    }

    #[test]
    fn a_queue_row_hides_lawyer_only_sources_from_a_clerk_and_names_the_local_date() {
        let project = uuid::Uuid::nil();
        let labels = [(
            (false, uuid::Uuid::nil(), "ab".to_string()),
            "notice.pdf".to_string(),
        )]
        .into();
        let available = [
            ((uuid::Uuid::nil(), 2, 0), true),
            ((uuid::Uuid::nil(), 2, 2), true),
        ]
        .into();
        let timed = proposal(
            "court_setting",
            "pending",
            serde_json::json!({
                "due_at": "2030-03-04T17:00:00Z",
                "hearing": {"duration_minutes": 30, "location": "Dept. 9"},
            }),
        );

        let lawyer = row(&timed, project, true, &labels, &available);
        assert_eq!(lawyer.status, "pending");
        assert_eq!(lawyer.kind, "Court setting");
        assert!(lawyer.court_setting);
        assert_eq!(
            lawyer.when,
            "March 4, 2030 · 9:00 AM · America/Los_Angeles · Dept. 9"
        );
        assert!(lawyer.problem.is_some());
        let roles: Vec<_> = lawyer.sources.iter().map(|s| s.role.as_str()).collect();
        assert_eq!(
            roles,
            [
                "Filed hearing notice",
                "Governing authority",
                "Clerk confirmation"
            ]
        );
        assert_eq!(lawyer.sources[0].label, "notice.pdf");
        assert_eq!(
            lawyer.sources[0].href.as_deref(),
            Some("/app/api/projects/00000000-0000-0000-0000-000000000000/court-date-proposals/00000000-0000-0000-0000-000000000000/evidence/0?revision=2")
        );
        assert!(lawyer.sources[1].href.is_none());
        assert!(
            lawyer.sources[2].href.is_none(),
            "a clerk email is quoted, not linked"
        );
        assert_eq!(
            lawyer.sources[2].excerpt.as_deref(),
            Some("Synthetic clerk note")
        );

        let clerk = row(&timed, project, false, &labels, &available);
        assert_eq!(
            clerk.sources[1],
            CourtDateSource {
                role: "Governing authority".into(),
                ..CourtDateSource::default()
            }
        );
        assert_eq!(clerk.sources[2].excerpt, None);
        assert_eq!(clerk.sources[0].label, "notice.pdf");

        for (kind, status, when, expected_kind, expected_status, expected_when) in [
            (
                "signed_order",
                "returned",
                serde_json::json!({"due_on": "2030-03-04", "cutoff": "17:00:00"}),
                "Express date",
                "returned",
                "March 4, 2030 · All day · Cutoff 5:00 PM · America/Los_Angeles",
            ),
            (
                "calculated",
                "approved",
                serde_json::json!({"due_on": "2030-03-04"}),
                "Calculated date",
                "approved",
                "March 4, 2030 · All day · America/Los_Angeles",
            ),
            (
                "reported",
                "published",
                serde_json::json!({}),
                "Unverified hearing date",
                "published",
                "Date unavailable · America/Los_Angeles",
            ),
        ] {
            let other = row(
                &proposal(kind, status, when),
                project,
                true,
                &labels,
                &available,
            );
            assert_eq!(other.kind, expected_kind);
            assert_eq!(other.status, expected_status);
            assert_eq!(other.when, expected_when);
            assert!(!other.court_setting);
        }
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn the_queue_loads_only_when_shown_to_a_participating_lawyer() {
        use store::persons::Role;
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, uninitialized_store, with_postgres,
        };
        with_postgres(async {
            let db = uninitialized_store();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "court-review-rows").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Court review matter").await;
            store::projects::designate_dri(
                &db,
                matter.id,
                lawyer,
                store::projects::DriSide::Lawyer,
            )
            .await
            .unwrap();
            let order = uuid::Uuid::now_v7();
            sqlx::query(
                "INSERT INTO asset (id, project_id, slug, filename, storage_key, content_type, byte_size, \
                 sha256_hex, kind) VALUES ($1, $2, 'order', 'order.pdf', 'order', 'application/pdf', 1, $3, \
                 'order')",
            )
            .bind(order)
            .bind(matter.id)
            .bind("ab".repeat(32))
            .execute(pg.pool())
            .await
            .unwrap();
            let draft: store::deadline_proposals::Draft =
                serde_json::from_value(serde_json::json!({
                    "kind": "signed_order", "title": "Synthetic response deadline",
                    "timezone": "America/Los_Angeles", "due_on": "2030-03-10",
                    "evidence": [{"role": "signed_order", "id": order,
                        "sha256_hex": "ab".repeat(32), "page": 1}],
                }))
                .unwrap();
            store::deadline_proposals::stage(&pg, matter.id, uuid::Uuid::now_v7(), None, &draft)
                .await
                .unwrap();

            let rows = load_rows(&db, Role::Lawyer, Some(lawyer), matter.id, true)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].title, "Synthetic response deadline");
            assert_eq!(
                rows[0].when,
                "March 10, 2030 · All day · America/Los_Angeles"
            );
            for (role, person, shown) in [
                (Role::Lawyer, Some(lawyer), false),
                (Role::Lawyer, None, true),
                (Role::Lawyer, Some(uuid::Uuid::now_v7()), true),
                (Role::Client, Some(lawyer), true),
            ] {
                assert!(load_rows(&db, role, person, matter.id, shown)
                    .await
                    .unwrap()
                    .is_empty());
            }
            for table in ["deadline_proposal", "asset"] {
                store::test_support::hide_table(&pg, table).await;
                assert!(load_rows(&db, Role::Lawyer, Some(lawyer), matter.id, true)
                    .await
                    .is_err());
                store::test_support::restore_table(&pg, table).await;
            }
            // No read is left out quietly: whichever one the database refuses, the queue is refused.
            let id = matter.id;
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                Box::pin(async move {
                    load_rows(&db, Role::Lawyer, Some(lawyer), id, true)
                        .await
                        .is_err()
                })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
            let closing = store::faulty_postgres::answers_as_the_pool_closes(&pg, &|| {
                Box::pin(async {
                    load_rows(&db, Role::Lawyer, Some(lawyer), id, true)
                        .await
                        .is_err()
                })
            })
            .await;
            assert!(closing.contains(&true));
        })
        .await;
    }

    #[test]
    fn a_supervised_queue_shows_the_proposal_without_decisions() {
        let html = render(true, vec![setting()]);
        assert!(html.contains("Hearing on the motion"), "{html}");
        assert!(
            !html.contains("/confirm") && !html.contains("/return"),
            "{html}"
        );
    }
}
