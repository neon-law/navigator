//! The hearing coverage board and its per-Hearing Matter Page.

use dioxus::prelude::*;
use model::hearing_coverage::{Board, Flag, Mode};
use serde::{Deserialize, Serialize};

use crate::app_chrome::HEARINGS_PATH;
use crate::components::{Choice, Field, FormCard};

#[cfg(feature = "server")]
pub struct Reader {
    pub board: Box<dyn Fn(Viewer, model::hearing_coverage::Filter) -> Read<Board> + Send + Sync>,
    pub page: Box<dyn Fn(Viewer, uuid::Uuid) -> Read<Option<Page>> + Send + Sync>,
}

#[cfg(feature = "server")]
pub type Read<T> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + Send>>;

#[cfg(feature = "server")]
pub struct Viewer {
    pub role: crate::people::ViewerRole,
    pub person: Option<uuid::Uuid>,
    pub brand: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub heading: String,
    pub back: String,
    pub sections: Vec<Section>,
    pub forms: Option<HearingForms>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HearingForms {
    pub action: String,
    pub csrf: String,
    pub objectives: Vec<String>,
    pub can_edit_objectives: bool,
    pub can_report: bool,
    pub coverage: Option<CoverageForms>,
    pub brief: Option<BriefForm>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefForm {
    pub revision: model::hearing_work::HearingRevision,
    pub details: model::hearing_work::BriefInput,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageForms {
    pub offer_id: uuid::Uuid,
    pub candidates: Vec<(uuid::Uuid, String)>,
    pub accept_offer_id: Option<uuid::Uuid>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    pub title: String,
    pub facts: Vec<Fact>,
    pub prompt: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    pub label: String,
    pub value: Option<String>,
    pub source: Option<String>,
    pub href: Option<String>,
}

#[cfg(feature = "server")]
async fn context() -> Result<(std::sync::Arc<Reader>, Viewer), ServerFnError> {
    use axum::Extension;
    use dioxus_fullstack_core::FullstackContext;
    let Extension(reader) =
        FullstackContext::extract::<Extension<std::sync::Arc<Reader>>, _>().await?;
    let Extension(role) =
        FullstackContext::extract::<Extension<crate::people::ViewerRole>, _>().await?;
    let Extension(brand) =
        FullstackContext::extract::<Extension<views::brand::BrandKey>, _>().await?;
    Ok((
        reader,
        Viewer {
            role,
            person: crate::admin_listing::injected_person_id().await,
            brand: brand.as_str().to_owned(),
        },
    ))
}

#[server]
async fn load_board() -> Result<Board, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(load_board_data())).await
}

#[cfg(feature = "server")]
async fn load_board_data() -> Result<Board, ServerFnError> {
    use axum::extract::RawQuery;
    use dioxus_fullstack_core::FullstackContext;
    let (reader, viewer) = context().await?;
    let RawQuery(raw) = FullstackContext::extract::<RawQuery, _>().await?;
    let mut query = serde_json::Map::new();
    for (key, value) in url::form_urlencoded::parse(raw.as_deref().unwrap_or_default().as_bytes()) {
        if !value.is_empty() {
            let value = if key == "needs_coverage" {
                serde_json::Value::Bool(value == "true")
            } else {
                serde_json::Value::String(value.into_owned())
            };
            query.insert(key.into_owned(), value);
        }
    }
    let filter = serde_json::from_value(serde_json::Value::Object(query))
        .map_err(crate::lawyer_project_detail::server_error)?;
    (reader.board)(viewer, filter)
        .await
        .map_err(ServerFnError::new)
}

#[server]
async fn load_page() -> Result<Option<Page>, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(load_page_data())).await
}

#[cfg(feature = "server")]
async fn load_page_data() -> Result<Option<Page>, ServerFnError> {
    use axum::extract::Path;
    use dioxus_fullstack_core::FullstackContext;
    let (reader, viewer) = context().await?;
    let Path(id) = FullstackContext::extract::<Path<uuid::Uuid>, _>().await?;
    let mut page = (reader.page)(viewer, id)
        .await
        .map_err(ServerFnError::new)?;
    if let Some(forms) = page.as_mut().and_then(|page| page.forms.as_mut()) {
        forms.csrf = crate::inbox::csrf_token().await;
    }
    if page.is_none() {
        FullstackContext::commit_http_status(axum::http::StatusCode::NOT_FOUND, None);
    }
    Ok(page)
}

#[component]
pub fn HearingBoard() -> Element {
    let data = use_server_future(load_board)?;
    let data = data.read();
    rsx! {
        document::Title { "Hearings · Navigator" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        crate::redesign::AppShell { active: "Hearings", path: HEARINGS_PATH,
            div { id: "workspace-main", tabindex: "-1", class: "workspace-agenda nav-theme",
                header { class: "page-header",
                    h1 { "Hearings" }
                    a { href: "/app/deadlines", "Deadlines" }
                }
                match data.as_ref() {
                    Some(Ok(board)) => board_body(board),
                    Some(Err(_)) => rsx! { p { role: "alert", "Hearings could not be loaded." } },
                    None => rsx! { p { "Loading hearings…" } }
                }
            }
        }
    }
}

const MODES: [(Mode, &str); 4] = [
    (Mode::RemoteApproved, "remote_approved"),
    (Mode::RemoteRequested, "remote_requested"),
    (Mode::InPerson, "in_person"),
    (Mode::Unknown, "unknown"),
];

fn board_body(board: &Board) -> Element {
    let filter = &board.filter;
    let from = filter.from.map(|date| date.to_string()).unwrap_or_default();
    let through = filter
        .through
        .map(|date| date.to_string())
        .unwrap_or_default();
    let lawyer = filter.lawyer.map(|id| id.to_string()).unwrap_or_default();
    let state = filter.state.as_deref().unwrap_or_default();
    let days: std::collections::BTreeSet<_> = board
        .rows
        .iter()
        .map(|row| row.starts_at.date_naive())
        .collect();
    rsx! {
        form { action: HEARINGS_PATH, method: "get", class: "filters",
            label { "From" input { class: "nav-input", name: "from", r#type: "date", value: "{from}" } }
            label { "Through" input { class: "nav-input", name: "through", r#type: "date", value: "{through}" } }
            label { "Lawyer" input { class: "nav-input", name: "lawyer", value: "{lawyer}", placeholder: "Person ID" } }
            label { "State" input { class: "nav-input", name: "state", value: "{state}" } }
            label { "Mode" select { class: "nav-select", name: "mode",
                option { value: "", "All modes" }
                for (mode, value) in MODES {
                    option { value, selected: filter.mode == Some(mode), {mode.label()} }
                }
            } }
            label { input { class: "nav-checkbox", name: "needs_coverage", r#type: "checkbox", value: "true", checked: filter.needs_coverage } "Needs coverage" }
            button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Apply" }
        }
        if !board.unreadable_calendars.is_empty() {
            p { role: "status", "Some Project Calendars could not be read. Calendar-only hearings may be missing." }
        }
        if board.rows.is_empty() { p { "No hearings in this date range." } }
        for day in days {
            section {
                h2 { {day.format("%A, %B %-d").to_string()} }
                table { class: "nav-table",
                    thead { tr { th { "Time" } th { "Matter and hearing" } th { "Court" } th { "Mode" } th { "Lawyers" } th { "Coverage" } th { "Readiness" } } }
                    tbody {
                        for row in board.rows.iter().filter(|row| row.starts_at.date_naive() == day) {
                            tr {
                                td { {row.starts_at.format("%H:%M %:z").to_string()} if let Some(zone) = &row.zone { div { "{zone}" } } }
                                td {
                                    if let Some(href) = row.href() { a { href, "{row.project}" } }
                                    else { "{row.project}" }
                                    div { "{row.title}" }
                                    if let Some(evidence) = &row.setting_evidence { div { "{evidence}" } }
                                }
                                td { {row.court.as_deref().unwrap_or("Unverified")} if let Some(judge) = &row.judicial_officer { div { "{judge}" } } }
                                td { {row.mode.label()} if let Some(travel) = row.travel_minutes { div { "{travel} min travel" } } }
                                td {
                                    div { "Responsible: " {row.responsible_name.as_deref().unwrap_or("Unassigned")} }
                                    div { "Covering: " {row.covering_name.as_deref().unwrap_or("—")} }
                                }
                                td { {row.coverage_status()}
                                    for flag in &row.flags { div { {Flag::label(*flag)} } }
                                }
                                td {
                                    for (item, status) in row.readiness() {
                                        div { "{item}: {status}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn HearingPage() -> Element {
    let data = use_server_future(load_page)?;
    let data = data.read();
    rsx! {
        document::Title { "Hearing · Navigator" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        main { class: "workspace-agenda nav-theme",
            match data.as_ref() {
                Some(Ok(Some(page))) => page_body(page),
                Some(Ok(None)) => rsx! { h1 { "Hearing not found" } },
                Some(Err(_)) => rsx! { h1 { "Hearing could not be loaded" } },
                None => rsx! { p { "Loading hearing…" } }
            }
        }
    }
}

fn page_body(page: &Page) -> Element {
    rsx! {
        a { href: "{page.back}", "Back" }
        h1 { "{page.heading}" }
        for section in &page.sections {
            section {
                h2 { "{section.title}" }
                if let Some(prompt) = &section.prompt { p { "{prompt}" } }
                if let Some(forms) = &page.forms {
                    if section.title == "Objectives" && forms.can_edit_objectives {
                        {objectives_form(forms)}
                    }
                    if section.title == "Who" {
                        if let Some(coverage) = &forms.coverage {
                            {coverage_forms(forms, coverage)}
                        }
                    }
                    if section.title == "Bring and say" {
                        if let Some(brief) = &forms.brief {
                            {brief_form(forms, brief)}
                        }
                    }
                    if section.title == "After" && forms.can_report {
                        {report_form(forms)}
                    }
                }
                dl {
                    for fact in &section.facts {
                        dt { "{fact.label}" }
                        dd {
                            if let Some(href) = &fact.href { a { href, {fact.value.as_deref().unwrap_or("Unverified")} } }
                            else { {fact.value.as_deref().unwrap_or("Unverified")} }
                            if fact.value.is_some() {
                                small { " · " {fact.source.as_deref().unwrap_or("Unverified")} }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn brief_form(forms: &HearingForms, brief: &BriefForm) -> Element {
    let details = &brief.details;
    let source_document_id = if details.source_document_id.is_nil() {
        String::new()
    } else {
        details.source_document_id.to_string()
    };
    let mut fields = vec![Field::text(
        "Source document ID",
        "source_document_id",
        source_document_id,
    )
    .required()];
    fields.extend(
        [
            ("Department", "department", &details.department),
            ("Meeting ID", "meeting_id", &details.meeting_id),
            ("Passcode", "passcode", &details.passcode),
            ("Dial-in", "dial_in", &details.dial_in),
            (
                "Client attendance",
                "client_attendance",
                &details.client_attendance,
            ),
            ("Client day-of phone", "client_phone", &details.client_phone),
            (
                "Opposing party or prosecutor and counsel",
                "opposition",
                &details.opposition,
            ),
            (
                "What the court decides",
                "hearing_scope",
                &details.hearing_scope,
            ),
            (
                "What is outside the scope",
                "outside_scope",
                &details.outside_scope,
            ),
            (
                "What to bring (client-visible)",
                "what_to_bring",
                &details.what_to_bring,
            ),
            (
                "Stipulations and offers",
                "stipulations",
                &details.stipulations,
            ),
        ]
        .map(|(label, name, value)| {
            Field::text(label, name, value.as_deref().unwrap_or_default()).maxlength(500)
        }),
    );
    fields.push(Field::select(
        "Client attendance confirmation",
        "client_confirmed",
        vec![
            Choice::new("", "Unverified"),
            Choice::new("true", "Confirmed"),
            Choice::new("false", "Awaiting confirmation"),
        ],
        details
            .client_confirmed
            .map(|confirmed| confirmed.to_string()),
    ));
    fields.push(
        Field::textarea(
            "File-Ready document IDs",
            "paper_ids",
            details
                .paper_ids
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
            3,
        )
        .help("Enter one document ID per line."),
    );
    let start = brief.revision.starts_at.to_rfc3339();
    rsx! {
        FormCard {
            title: "Edit hearing brief".to_owned(),
            action: forms.action.clone(),
            csrf_token: Some(forms.csrf.clone()),
            submit_label: "Save hearing brief".to_owned(),
            disclosure: Some(false),
            fields,
            extra_fields: Some(rsx! {
                input { r#type: "hidden", name: "action", value: "brief" }
                input { r#type: "hidden", name: "brief_starts_at", value: "{start}" }
                if let Some(sequence) = brief.revision.calendar_sequence {
                    input { r#type: "hidden", name: "brief_sequence", value: "{sequence}" }
                }
            }),
        }
    }
}

fn coverage_forms(forms: &HearingForms, coverage: &CoverageForms) -> Element {
    rsx! {
        if !coverage.candidates.is_empty() {
            form { method: "post", action: "{forms.action}",
                input { r#type: "hidden", name: "action", value: "offer_coverage" }
                input { r#type: "hidden", name: "_csrf", value: "{forms.csrf}" }
                input { r#type: "hidden", name: "offer_id", value: "{coverage.offer_id}" }
                label { "Covering lawyer"
                    select { class: "nav-select", name: "substitute", required: true,
                        option { value: "", "Choose a lawyer" }
                        for (id, name) in &coverage.candidates {
                            option { value: "{id}", "{name}" }
                        }
                    }
                }
                button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Offer coverage" }
            }
        }
        if let Some(offer_id) = coverage.accept_offer_id {
            form { method: "post", action: "{forms.action}",
                input { r#type: "hidden", name: "action", value: "accept_coverage" }
                input { r#type: "hidden", name: "_csrf", value: "{forms.csrf}" }
                input { r#type: "hidden", name: "offer_id", value: "{offer_id}" }
                button { class: "nav-btn nav-btn--primary", r#type: "submit", "Accept coverage" }
            }
        }
    }
}

fn objectives_form(forms: &HearingForms) -> Element {
    rsx! {
        form { method: "post", action: "{forms.action}",
            input { r#type: "hidden", name: "action", value: "objectives" }
            input { r#type: "hidden", name: "_csrf", value: "{forms.csrf}" }
            for index in 1..=3 {
                label { "Objective {index}"
                    input { class: "nav-input", name: "objective{index}", maxlength: "240",
                        value: forms.objectives.get(index - 1).map_or("", String::as_str),
                        required: index == 1,
                    }
                }
            }
            button { class: "nav-btn nav-btn--primary", r#type: "submit", "Save objectives" }
        }
    }
}

fn report_form(forms: &HearingForms) -> Element {
    rsx! {
        form { method: "post", action: "{forms.action}",
            input { r#type: "hidden", name: "action", value: "report" }
            input { r#type: "hidden", name: "_csrf", value: "{forms.csrf}" }
            label { input { class: "nav-checkbox", r#type: "checkbox", name: "appeared", value: "true", required: true } "I appeared at this hearing" }
            label { "Appearance mode"
                select { class: "nav-select", name: "mode", required: true,
                    option { value: "", "Choose a mode" }
                    option { value: "in_person", "In person" }
                    option { value: "remote", "Remote" }
                }
            }
            label { "Who appeared and how" textarea { class: "nav-input", name: "appearances", maxlength: "500", required: true } }
            for (index, objective) in forms.objectives.iter().enumerate() {
                label { "{objective}"
                    select { class: "nav-select", name: format!("result{}", index + 1), required: true,
                        option { value: "", "Choose an outcome" }
                        option { value: "met", "Met" }
                        option { value: "partly_met", "Partly met" }
                        option { value: "not_met", "Not met" }
                    }
                }
            }
            label { "What the court ordered" textarea { class: "nav-input", name: "order", maxlength: "4000", required: true } }
            label { "Next date stated in court"
                input { class: "nav-input", name: "next_at", placeholder: "YYYY-MM-DDTHH:MM:SS±HH:MM" }
            }
            button { class: "nav-btn nav-btn--primary", r#type: "submit", "File outcome report" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hearing_brief_uses_a_native_revision_bound_form() {
        let source = uuid::Uuid::now_v7();
        let paper = uuid::Uuid::now_v7();
        let forms = HearingForms {
            action: "/app/hearings/example/work".into(),
            csrf: "local-form-proof".into(),
            objectives: vec![],
            can_edit_objectives: false,
            can_report: false,
            coverage: None,
            brief: Some(BriefForm {
                revision: model::hearing_work::HearingRevision {
                    starts_at: "2030-07-16T10:00:00-04:00".parse().unwrap(),
                    calendar_sequence: Some(4),
                },
                details: model::hearing_work::BriefInput {
                    source_document_id: source,
                    paper_ids: vec![paper],
                    department: Some("Department A".into()),
                    ..Default::default()
                },
            }),
        };
        let html = dioxus_ssr::render_element(page_body(&Page {
            heading: "Synthetic Hearing".into(),
            back: "/app/lawyer/hearings".into(),
            sections: vec![Section {
                title: "Bring and say".into(),
                facts: vec![],
                prompt: None,
            }],
            forms: Some(forms),
        }));
        for value in [
            "name=\"_csrf\"",
            "local-form-proof",
            "name=\"brief_sequence\"",
            "2030-07-16T10:00:00-04:00",
            "Department A",
            "What to bring (client-visible)",
        ] {
            assert!(html.contains(value), "{value}");
        }
        assert!(html.contains(&source.to_string()));
        assert!(html.contains(&paper.to_string()));
    }
}
