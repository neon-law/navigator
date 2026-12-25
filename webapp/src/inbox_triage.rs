//! The triage human-review queue.
//!
//! The portal surface over `store::inbox_triage`: triage rows still waiting
//! for a person, with the classifier's suggestion, confidence, and rationale
//! shown, and one-click confirm / override / resolve / re-run actions. The
//! pages follow the inbox list's Dioxus pattern; every action posts to an
//! axum door in `portal` that re-checks authority server-side.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::{AppLogo, Choice, Field, FormCard, Heading};
use crate::people::ViewerRole;

/// The firm-side review queue.
pub const TRIAGE_QUEUE_PATH: &str = "/app/inbox/triage";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageRowView {
    pub triage_id: String,
    /// The conversation the triaged message landed in.
    pub conversation_href: String,
    pub sender: String,
    pub channel: String,
    pub brand: String,
    pub privilege: String,
    #[serde(default)]
    pub privilege_confidence: Option<String>,
    pub disposition: String,
    /// The classifier's suggested Project, when one still resolves.
    #[serde(default)]
    pub suggested_project: Option<String>,
    #[serde(default)]
    pub project_confidence: Option<String>,
    /// The model's audit rationale, shown so a person can judge it.
    #[serde(default)]
    pub rationale: Option<String>,
    /// This row's Firm's projects — the override form's choices.
    #[serde(default)]
    pub projects: Vec<ProjectChoiceView>,
    /// Confirm posts to a path carrying the suggested project's id; absent
    /// when the row names no suggestion.
    #[serde(default)]
    pub confirm_action: Option<String>,
    #[serde(default)]
    pub filing_action: Option<FilingActionView>,
    #[serde(default)]
    pub attachment_filings: Vec<AttachmentFilingView>,
    pub override_action: String,
    pub resolve_action: String,
    pub rerun_action: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilingActionView {
    pub action: String,
    pub message_id: String,
    pub review_revision: String,
    pub assignment_id: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentFilingView {
    pub action: String,
    pub filename: String,
    pub position: i64,
    pub kinds: Vec<String>,
    pub status: Option<String>,
    pub retry_kind: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectChoiceView {
    pub id: String,
    pub name: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageQueuePage {
    pub role: ViewerRole,
    pub title: String,
    pub rows: Vec<TriageRowView>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub filing_queued: bool,
    #[serde(default)]
    pub csrf_token: String,
    #[serde(default)]
    pub logo: Option<AppLogo>,
    #[serde(default)]
    pub tokens_href: String,
    #[serde(default)]
    pub firm_name: String,
    /// The redesigned shell's person menu, Firms and sidebar counts.
    #[serde(default)]
    pub(crate) shell: crate::inbox::InboxShell,
}

#[cfg(feature = "server")]
fn filing_action_view(
    href: &str,
    approval: &store::inbox_triage::FilingApproval,
) -> FilingActionView {
    FilingActionView {
        action: format!(
            "{href}/triage/{}/file/{}",
            approval.triage_id, approval.project_id
        ),
        message_id: approval.message_id.to_string(),
        review_revision: approval.review_revision.to_rfc3339(),
        assignment_id: approval.assignment_id.map(|id| id.to_string()),
    }
}

#[cfg(feature = "server")]
async fn attachment_filing_views(
    db: &store::application_store::ApplicationStore,
    triage: &store::inbox_triage::InboxTriage,
    filing: &FilingActionView,
    approval: &store::inbox_triage::FilingApproval,
) -> Result<Vec<AttachmentFilingView>, ServerFnError> {
    let kinds = rules::kind::Kind::ALL
        .iter()
        .copied()
        .filter(|kind| kind.valid_for(rules::kind::Lane::Asset))
        .map(|kind| kind.as_str().to_owned())
        .collect::<Vec<_>>();
    let assets = store::inbox::message_assets(db, triage.firm_id, triage.message_id)
        .await
        .map_err(|_| ServerFnError::new("could not load attachment filing proposals"))?;
    let statuses = store::inbox_triage::attachment_filing_statuses(db, approval)
        .await
        .map_err(|_| ServerFnError::new("could not load attachment filing status"))?;
    Ok(assets
        .into_iter()
        .map(|asset| {
            let outcome = statuses
                .iter()
                .find(|status| status.asset_id == asset.asset_id);
            let retry_kind = outcome
                .filter(|status| status.failure_code.as_deref() == Some("unavailable"))
                .map(|status| status.kind.clone());
            let status = outcome.map(|status| {
                match status.failure_code.as_deref() {
                    Some("approval_expired") => "Approval expired. Review the current proposal.",
                    Some("oversized") => "The attachment is too large to scan.",
                    Some("invalid_source") => "The archived attachment failed its integrity check.",
                    Some("malware") => "The scanner rejected this attachment.",
                    Some(_) => "Filing is temporarily unavailable.",
                    None if status.state == "filed" => "Filed internally.",
                    None => "Filing queued.",
                }
                .to_owned()
            });
            AttachmentFilingView {
                action: format!("{}/attachment/{}", filing.action, asset.asset_id),
                filename: asset.filename,
                position: asset.position,
                kinds: kinds.clone(),
                status,
                retry_kind,
            }
        })
        .collect())
}

#[cfg(feature = "server")]
#[derive(Deserialize)]
struct FilingFlash {
    filing_queued: Option<bool>,
}

/// The queue's rows for this viewer, firm-scoped exactly as the store
/// decides. A Client never reaches the route (the Rego layer denies it) and
/// the store denies them again here.
#[server]
pub async fn triage_queue_page() -> Result<TriageQueuePage, ServerFnError> {
    let role = crate::admin_listing::require_firm_person().await?;
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let actor = crate::inbox::person_id()
        .await
        .ok_or_else(|| ServerFnError::new("firm access required"))?;
    let rows = store::inbox_triage::list_for_review(&application_store, actor)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?;
    let attachment_filing_enabled = workflows::trigger::inbox_attachment_filing_enabled();
    let available = store::access::active_participating_projects(
        &application_store,
        Some(actor),
        crate::lawyer_dashboard::store_role(role),
    )
    .await
    .map_err(ServerFnError::new)?;
    let mut views = Vec::with_capacity(rows.len());
    for row in rows {
        let mut projects: Vec<_> = available
            .iter()
            .filter(|project| project.firm_id == Some(row.triage.firm_id))
            .map(|project| ProjectChoiceView {
                id: project.id.to_string(),
                name: project.name.clone(),
            })
            .collect();
        projects.sort_by(|a, b| a.name.cmp(&b.name));
        let href = format!("/app/inbox/{}", row.conversation_id);
        let approval =
            store::inbox_triage::filing_action_for_review(&application_store, actor, &row)
                .await
                .map_err(|_| ServerFnError::new("could not load the filing proposal"))?;
        let filing_action = approval.map(|approval| filing_action_view(&href, &approval));
        let attachment_filings = if let Some((filing, approval)) = filing_action
            .as_ref()
            .zip(approval)
            .filter(|_| attachment_filing_enabled)
        {
            attachment_filing_views(&application_store, &row.triage, filing, &approval).await?
        } else {
            Vec::new()
        };
        views.push(TriageRowView {
            triage_id: row.triage.id.to_string(),
            conversation_href: href.clone(),
            sender: row.sender,
            channel: row.channel.clone(),
            brand: row.brand_key.unwrap_or_else(|| "unbranded".into()),
            privilege: row.triage.privilege.as_str().replace('_', " "),
            privilege_confidence: row
                .triage
                .privilege_confidence
                .map(|confidence| format!("{confidence:.2}")),
            disposition: row.triage.disposition.as_str().replace('_', " "),
            suggested_project: row.suggested_project_name,
            project_confidence: row
                .triage
                .project_confidence
                .map(|confidence| format!("{confidence:.2}")),
            rationale: row.triage.rationale,
            projects,
            confirm_action: row
                .triage
                .suggested_project_id
                .filter(|_| row.channel != store::inbox::channel::EMAIL)
                .map(|project_id| {
                    // The id rides the path — the same shape the assign form's
                    // action uses — so the form itself needs no hidden field.
                    format!("{href}/triage/{}/confirm/{}", row.triage.id, project_id)
                }),
            filing_action,
            attachment_filings,
            override_action: format!("{href}/triage/{}/override", row.triage.id),
            resolve_action: format!("{href}/triage/{}/resolve", row.triage.id),
            rerun_action: format!("{href}/triage/{}/rerun", row.triage.id),
        });
    }
    let filing_queued =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<FilingFlash>, _>()
            .await
            .ok()
            .and_then(|axum::extract::Query(flash)| flash.filing_queued)
            .unwrap_or(false);
    let (logo, tokens_href, firm_name) = crate::inbox::chrome().await;
    Ok(TriageQueuePage {
        role,
        title: "Triage review".into(),
        rows: views,
        error: crate::inbox::query_error().await,
        filing_queued,
        csrf_token: crate::inbox::csrf_token().await,
        logo,
        tokens_href,
        firm_name,
        shell: crate::inbox::inbox_shell(role).await,
    })
}

#[component]
pub fn TriageQueue() -> Element {
    let resource = use_server_future(triage_queue_page)?;
    let page = match &*resource.read() {
        Some(Ok(page)) => page.clone(),
        Some(Err(_)) => {
            return rsx! { main { id: "triage", p { "Failed to load the triage review queue." } } };
        }
        None => return rsx! { main { id: "triage", p { "Loading…" } } },
    };
    triage_queue_body(&page)
}

fn filing_form(filing: &FilingActionView, csrf: &str) -> Element {
    rsx! {
        FormCard {
            title: "Approve internal filing".to_string(),
            action: filing.action.clone(),
            submit_label: "File this message internally".to_string(),
            heading: Heading::Hidden,
            csrf_token: Some(csrf.to_string()),
            fields: vec![],
            extra_fields: Some(rsx! {
                input { r#type: "hidden", name: "message_id", value: "{filing.message_id}" }
                input { r#type: "hidden", name: "review_revision", value: "{filing.review_revision}" }
                if let Some(assignment_id) = &filing.assignment_id {
                    input { r#type: "hidden", name: "assignment_id", value: "{assignment_id}" }
                }
            }),
        }
    }
}

fn attachment_filing_form(
    filing: &FilingActionView,
    attachment: &AttachmentFilingView,
    csrf: &str,
) -> Element {
    if let Some(status) = attachment
        .status
        .as_ref()
        .filter(|_| attachment.retry_kind.is_none())
    {
        return rsx! { p { "{attachment.filename}: {status}" } };
    }
    let fields = if attachment.retry_kind.is_none() {
        let kinds = std::iter::once(Choice::new("", "Select a document kind"))
            .chain(
                attachment
                    .kinds
                    .iter()
                    .map(|kind| Choice::new(kind, kind.replace('-', " "))),
            )
            .collect();
        vec![Field::select("Document kind", "kind", kinds, None).required()]
    } else {
        Vec::new()
    };
    rsx! {
        FormCard {
            title: attachment.filename.clone(),
            action: attachment.action.clone(),
            submit_label: if attachment.retry_kind.is_some() {
                "Retry attachment filing".to_string()
            } else {
                "File this attachment internally".to_string()
            },
            csrf_token: Some(csrf.to_string()),
            fields,
            extra_fields: Some(rsx! {
                if let Some(kind) = &attachment.retry_kind {
                    p { "Filing is temporarily unavailable." }
                    input { r#type: "hidden", name: "kind", value: "{kind}" }
                    input { r#type: "hidden", name: "retry", value: "true" }
                }
                input { r#type: "hidden", name: "message_id", value: "{filing.message_id}" }
                input { r#type: "hidden", name: "review_revision", value: "{filing.review_revision}" }
                input { r#type: "hidden", name: "attachment_position", value: "{attachment.position}" }
                if let Some(assignment_id) = &filing.assignment_id {
                    input { r#type: "hidden", name: "assignment_id", value: "{assignment_id}" }
                }
            }),
        }
    }
}

fn confirm_suggestion(row: &TriageRowView, csrf: &str) -> Option<Element> {
    row.confirm_action.clone().map(|action| {
        let project = row.suggested_project.clone().unwrap_or_default();
        rsx! {
            FormCard {
                title: "Confirm the suggestion".to_string(),
                action,
                submit_label: format!("Assign to {project}"),
                heading: Heading::Hidden,
                csrf_token: Some(csrf.to_string()),
                fields: vec![],
            }
        }
    })
}

/// The form that assigns the row to a different project, with the reason why: an email row's Project proposal.
fn reassign_form(row: &TriageRowView, csrf: &str) -> Element {
    let override_choices = row
        .projects
        .iter()
        .map(|project| Choice::new(project.id.clone(), project.name.clone()))
        .collect();
    let rationale_label = "Why this project instead";
    rsx! {
            FormCard {
                title: "Assign a different project".to_string(),
                action: row.override_action.clone(),
                submit_label: if row.channel == "email" {
                    "Update Project proposal".to_string()
                } else {
                    "Override".to_string()
                },
                heading: Heading::Hidden,
                csrf_token: Some(csrf.to_string()),
                fields: vec![
                    Field::select("Project", "project_id", override_choices, None)
                        .id(format!("triage-{}-override-project", row.triage_id))
                        .required(),
                    Field::textarea(rationale_label, "rationale", "", 2)
                        .id(format!("triage-{}-override-reason", row.triage_id))
                        .required(),
                ],
            }
    }
}

/// One awaiting triage row and its four doors. Confirm is offered only when
/// a suggestion still resolves; the override form carries the row's Firm's
/// projects and requires a rationale; the resolve form settles an uncertain
/// privilege label; re-run hands the row back to the rule layer.
fn triage_row(row: &TriageRowView, csrf: &str) -> Element {
    let project_confidence = row
        .project_confidence
        .clone()
        .map(|confidence| format!(" · confidence {confidence}"))
        .unwrap_or_default();
    let reassign = reassign_form(row, csrf);
    // With no suggestion to confirm, reassigning the project is the row's main action rather than one of the others.
    let reassign_first = row.confirm_action.is_none();
    rsx! {
        li { class: "card triage-review__row", id: "triage-row-{row.triage_id}",
            div { class: "card-head",
                h2 { class: "triage-review__sender", a { href: "{row.conversation_href}", "{row.sender}" } }
                div { class: "right triage-review__context",
                    span { class: "tag grey", "{row.channel}" }
                    span { class: "tag grey", "{row.brand}" }
                    span { class: if row.privilege == "uncertain" { "tag amber" } else { "tag grey" }, "{row.privilege}" }
                    if let Some(confidence) = row.privilege_confidence.as_ref() {
                        span { class: "small muted triage-review__confidence", "confidence {confidence}" }
                    }
                }
            }
            div { class: "card-body stack", style: "gap:10px",
            p { class: "triage-review__disposition", style: "margin:0", b { "{row.disposition}" } }
            if let Some(project) = row.suggested_project.as_ref() {
                p { class: "triage-review__suggestion", style: "margin:0",
                    "Suggested project: {project}{project_confidence}"
                }
            }
            if let Some(rationale) = row.rationale.as_ref() {
                p { class: "triage-review__rationale small muted", style: "margin:0", "{rationale}" }
            }
            {confirm_suggestion(row, csrf)}
            if let Some(filing) = &row.filing_action {
                {filing_form(filing, csrf)}
                for attachment in &row.attachment_filings {
                    {attachment_filing_form(filing, attachment, csrf)}
                }
            }
            if reassign_first {
                {reassign.clone()}
            }
            details { class: "triage-review__more",
                summary { class: "btn sm ghost", "Other actions" }
                div { class: "stack", style: "gap:10px;margin-top:10px",
            if !reassign_first {
                {reassign}
            }
            FormCard {
                title: "Settle the privilege label".to_string(),
                action: row.resolve_action.clone(),
                submit_label: "Resolve".to_string(),
                heading: Heading::Hidden,
                csrf_token: Some(csrf.to_string()),
                fields: vec![
                    Field::select(
                        "Privilege",
                        "privilege",
                        vec![
                            Choice::new("privileged", "Privileged"),
                            Choice::new("not_privileged", "Not privileged"),
                        ],
                        None,
                    )
                    .id(format!("triage-{}-resolve-privilege", row.triage_id))
                    .required(),
                    Field::textarea("Reason", "rationale", "", 2)
                        .id(format!("triage-{}-resolve-reason", row.triage_id))
                        .required(),
                ],
            }
            FormCard {
                title: "Re-run the rule layer".to_string(),
                action: row.rerun_action.clone(),
                submit_label: "Re-run triage".to_string(),
                heading: Heading::Hidden,
                csrf_token: Some(csrf.to_string()),
                fields: vec![],
            }
                }
            }
            }
        }
    }
}

/// The queue body: a heading, the shared error flash, and one card list per
/// awaiting row — empty-state prose when the queue is clear.
pub fn triage_queue_body(page: &TriageQueuePage) -> Element {
    let rows = page
        .rows
        .iter()
        .map(|row| triage_row(row, &page.csrf_token));
    rsx! {
        document::Title { "{page.title} · Navigator" }
        crate::redesign::Shell {
            destinations: page.shell.counts.destinations(page.role, None, false),
            active: "Inbox",
            logo: page.logo.clone(),
            person: page.shell.person.clone(),
            firms: crate::redesign::ShellFirms { firms: page.shell.firms.clone(), selected: None, path: TRIAGE_QUEUE_PATH.into() },
            alerts: page.shell.counts.overdue(),
            div { id: "triage",
                a { class: "pm-back", href: "/app/inbox", {crate::redesign::ic("left")} "Inbox" }
                div { class: "page-head",
                    div {
                        h1 { "{page.title}" }
                        p { "Messages triage could not settle on its own: an uncertain privilege label or no clear matter. Accept what triage suggests, choose another matter, or settle the label." }
                    }
                    if page.role.is_lawyer_tier() {
                        div { class: "actions", a { class: "btn", href: crate::plan_intake::PLAN_INTAKE_PATH, "Plan intake" } }
                    }
                }
                if page.filing_queued {
                    div { class: "callout accent", role: "status", style: "margin-bottom:12px", "Filing queued." }
                }
                if let Some(error) = page.error.as_ref() {
                    div { class: "callout warn nav-error", role: "alert", style: "margin-bottom:12px", "{error}" }
                }
                if page.rows.is_empty() {
                    div { class: "card", div { class: "empty",
                        "No messages are waiting for review. Triage sends uncertain or unassigned messages here."
                    } }
                } else {
                    ul { class: "triage-review plain stack", {rows} }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> TriageRowView {
        TriageRowView {
            triage_id: "019a0000-0000-7000-8000-000000000001".into(),
            conversation_href: "/app/inbox/019a0000-0000-7000-8000-0000000000aa".into(),
            sender: "synthetic sender".into(),
            channel: "email".into(),
            brand: "neon".into(),
            privilege: "uncertain".into(),
            privilege_confidence: None,
            disposition: "needs human".into(),
            suggested_project: Some("Synthetic Project".into()),
            project_confidence: Some("0.82".into()),
            rationale: Some("The sender references an ongoing trust.".into()),
            projects: vec![ProjectChoiceView {
                id: "019a0000-0000-7000-8000-0000000000bb".into(),
                name: "Synthetic Project".into(),
            }],
            confirm_action: Some(
                "/app/inbox/019a0000-0000-7000-8000-0000000000aa/triage/019a0000-0000-7000-8000-000000000001/confirm/019a0000-0000-7000-8000-0000000000bb"
                    .into(),
            ),
            filing_action: Some(FilingActionView {
                action: "/app/inbox/019a0000-0000-7000-8000-0000000000aa/triage/019a0000-0000-7000-8000-000000000001/file/019a0000-0000-7000-8000-0000000000bb".into(),
                message_id: "019a0000-0000-7000-8000-000000000002".into(),
                review_revision: "2026-11-16T00:00:00Z".into(),
                assignment_id: None,
            }),
            attachment_filings: vec![],
            override_action: "/app/inbox/019a0000-0000-7000-8000-0000000000aa/triage/019a0000-0000-7000-8000-000000000001/override".into(),
            resolve_action: "/app/inbox/019a0000-0000-7000-8000-0000000000aa/triage/019a0000-0000-7000-8000-000000000001/resolve".into(),
            rerun_action: "/app/inbox/019a0000-0000-7000-8000-0000000000aa/triage/019a0000-0000-7000-8000-000000000001/rerun".into(),
        }
    }

    fn page(rows: Vec<TriageRowView>) -> TriageQueuePage {
        TriageQueuePage {
            role: ViewerRole::Owner,
            title: "Triage review".into(),
            rows,
            error: None,
            filing_queued: false,
            csrf_token: "csrf-token-1".into(),
            logo: None,
            tokens_href: "/tokens.css".into(),
            firm_name: "Neon Law".into(),
            shell: crate::inbox::InboxShell::default(),
        }
    }

    #[test]
    fn an_awaiting_row_shows_its_context_suggestion_and_doors() {
        let html = dioxus_ssr::render_element(triage_queue_body(&page(vec![row()])));
        crate::components::form::assert_forms_accessible(&html, "triage review");
        for expected in [
            "synthetic sender",
            "neon",
            "uncertain",
            "Suggested project: Synthetic Project · confidence 0.82",
            "The sender references an ongoing trust.",
            "File this message internally",
            r#"name="review_revision""#,
            r#"name="message_id""#,
            "/triage/019a0000-0000-7000-8000-000000000001/file/019a0000-0000-7000-8000-0000000000bb",
            "/triage/019a0000-0000-7000-8000-000000000001/confirm/019a0000-0000-7000-8000-0000000000bb",
            "/triage/019a0000-0000-7000-8000-000000000001/override",
            "/triage/019a0000-0000-7000-8000-000000000001/resolve",
            "/triage/019a0000-0000-7000-8000-000000000001/rerun",
        ] {
            assert!(html.contains(expected), "missing {expected}: {html}");
        }
    }

    #[test]
    fn a_row_without_a_suggestion_offers_no_confirm() {
        let mut view = row();
        view.suggested_project = None;
        view.confirm_action = None;
        view.filing_action = None;
        let html = dioxus_ssr::render_element(triage_queue_body(&page(vec![view])));
        assert!(!html.contains("Confirm the suggestion"), "{html}");
        assert!(!html.contains("File this message internally"), "{html}");
        assert!(html.contains("Assign a different project"), "{html}");
        // With nothing to confirm, the project proposal is the row's own action, not one folded under Other actions.
        let proposal = html
            .find("Update Project proposal")
            .expect("proposal action");
        let fold = html.find("triage-review__more").expect("other actions");
        assert!(proposal < fold, "{html}");
    }

    #[test]
    fn a_suggested_row_folds_the_reassignment_under_other_actions() {
        let html = dioxus_ssr::render_element(triage_queue_body(&page(vec![row()])));
        let proposal = html
            .find("Update Project proposal")
            .expect("proposal action");
        let fold = html.find("triage-review__more").expect("other actions");
        assert!(fold < proposal, "{html}");
    }

    #[test]
    fn the_empty_queue_says_so() {
        let html = dioxus_ssr::render_element(triage_queue_body(&page(Vec::new())));
        assert!(
            html.contains("No messages are waiting for review"),
            "{html}"
        );
        assert!(!html.contains("Assign a different project"), "{html}");
    }
}
