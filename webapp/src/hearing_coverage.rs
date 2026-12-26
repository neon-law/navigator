//! The hearing coverage board and its per-Hearing Matter Page.

use dioxus::prelude::*;
use model::hearing_coverage::{Board, Flag, Mode};
use serde::{Deserialize, Serialize};

use crate::app_chrome::HEARINGS_PATH;
use crate::components::{Choice, Field, FormCard};

pub const OUTCOME_REPORT_ID: &str = "hearing-outcome-report";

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
    /// The matter's documents, for the brief's source.
    pub documents: Vec<(uuid::Uuid, String)>,
    /// The matter's current File-Ready documents, to bring or file.
    pub papers: Vec<(uuid::Uuid, String)>,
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

#[server]
async fn load_csrf() -> Result<String, ServerFnError> {
    Ok(crate::inbox::csrf_token().await)
}

/// How current the matter calendars are, and a way to read them again now.
fn calendar_sync(board: &Board, csrf: &str) -> Element {
    rsx! {
        form { class: "small muted", method: "post", action: model::hearing_coverage::SYNC_PATH, style: "margin-bottom:12px",
            input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
            "Google Calendar last synced at: "
            b { "{board.synced_label()}" }
            " "
            button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Sync now" }
        }
    }
}

#[component]
pub fn HearingBoard() -> Element {
    let csrf = use_server_future(load_csrf)?;
    let csrf = csrf.read();
    let csrf = csrf
        .as_ref()
        .and_then(|token| token.as_ref().ok())
        .map_or("", String::as_str);
    let data = use_server_future(load_board)?;
    let data = data.read();
    rsx! {
        document::Title { "Court Dates · Navigator" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        crate::redesign::AppShell { active: "Court Dates", path: HEARINGS_PATH,
            div { class: "page-head",
                div {
                    h1 { "Court Dates" }
                    p { "Upcoming court dates on your matters: who is appearing, and what still needs attention." }
                }
            }
            match data.as_ref() {
                Some(Ok(board)) => rsx! { {calendar_sync(board, csrf)} {board_body(board)} },
                _ => rsx! { p { role: "alert", "Court dates could not be loaded." } },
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

/// The filters, as the Deadlines page lays them out: each menu applies when it changes, the dates on Apply.
fn board_filters(board: &Board) -> Element {
    let filter = &board.filter;
    let lawyer = filter.lawyer;
    let state = filter.state.as_deref().unwrap_or_default();
    let filtered = *filter != model::hearing_coverage::Filter::default();
    rsx! {
        form { action: HEARINGS_PATH, method: "get", class: "filters",
            select { class: "nav-select field", name: "lawyer", "data-matter-switch": "true", "aria-label": "Lawyer",
                option { value: "", "All lawyers" }
                if let Some(id) = lawyer.filter(|id| !board.lawyers.iter().any(|(other, _)| other == id)) {
                    option { value: "{id}", selected: true, "Selected lawyer" }
                }
                for (id, name) in &board.lawyers { option { value: "{id}", selected: lawyer == Some(*id), "{name}" } }
            }
            select { class: "nav-select field", name: "state", "data-matter-switch": "true", "aria-label": "State",
                option { value: "", "All states" }
                if !state.is_empty() && !board.states.iter().any(|other| other.eq_ignore_ascii_case(state)) {
                    option { value: "{state}", selected: true, "{state}" }
                }
                for other in &board.states { option { value: "{other}", selected: other.eq_ignore_ascii_case(state), "{other}" } }
            }
            select { class: "nav-select field", name: "mode", "data-matter-switch": "true", "aria-label": "Attendance",
                option { value: "", "Any attendance" }
                for (mode, value) in MODES {
                    option { value, selected: filter.mode == Some(mode), {attendance(mode)} }
                }
            }
            select { class: "nav-select field", name: "needs_coverage", "data-matter-switch": "true", "aria-label": "Coverage",
                option { value: "", "Any coverage" }
                option { value: "true", selected: filter.needs_coverage, "Needs coverage" }
            }
            span { class: "court-dates__range",
            label { class: "small muted", "From " input { class: "nav-input field", style: "width:128px", name: "from", r#type: "date", value: filter.from.map(|date| date.to_string()) } }
            label { class: "small muted", "to " input { class: "nav-input field", style: "width:128px", name: "through", r#type: "date", value: filter.through.map(|date| date.to_string()) } }
            button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Apply" }
            }
            if filtered { a { class: "small", href: HEARINGS_PATH, "Clear" } }
        }
    }
}

const fn attendance(mode: Mode) -> &'static str {
    match mode {
        Mode::Unknown => "Not recorded",
        mode => mode.label(),
    }
}

fn flag_tag(flag: Flag) -> (&'static str, &'static str) {
    match flag {
        Flag::Overlap => ("amber", "Schedule conflict"),
        Flag::Uncovered => ("red", "Needs coverage"),
        Flag::Unrecorded => ("amber", "Not on the Deadlines list"),
        Flag::Unverified => ("amber", "Awaiting review"),
    }
}

/// What is known to be missing, then what nobody has recorded yet.
fn preparation(row: &model::hearing_coverage::Row) -> (Vec<&'static str>, Vec<&'static str>) {
    let mut missing = Vec::new();
    let mut open = Vec::new();
    if row.objectives_missing && !row.objectives_written {
        missing.push("Objectives missing");
    } else if !row.objectives_written {
        open.push("objectives");
    }
    for (value, gap, name) in [
        (row.papers_ready, "Papers not ready", "papers"),
        (row.client_confirmed, "Client not confirmed", "client"),
    ] {
        match value {
            Some(false) => missing.push(gap),
            None => open.push(name),
            Some(true) => {}
        }
    }
    if row.mode != Mode::InPerson {
        match row.remote_request_on_time {
            Some(false) => missing.push("Remote request late"),
            None => open.push("remote request"),
            Some(true) => {}
        }
    }
    (missing, open)
}

fn board_row(row: &model::hearing_coverage::Row) -> Element {
    let href = row.href();
    let zone = row.zone_label();
    let time = format!("{} {zone}", row.starts_at.format("%-I:%M %p"));
    let matter = if row.matter_name.is_empty() {
        &row.project
    } else {
        &row.matter_name
    };
    let (missing, open) = preparation(row);
    // A court date found only on a matter's Google Calendar has no record to open, so its row carries its facts.
    let facts = href.is_none().then(|| {
        crate::item_drawer::facts(
            "Court date",
            &row.title,
            &[
                (
                    "When",
                    &format!("{} · {time}", row.starts_at.format("%A, %B %-d, %Y")),
                ),
                ("Matter", matter),
                ("Court", row.court.as_deref().unwrap_or_default()),
                ("Source", "The matter’s Google Calendar"),
            ],
            "",
        )
    });
    rsx! {
        tr { "data-href": href.clone(), "data-facts": facts,
            td { style: "white-space:nowrap", b { style: "font-weight:600", {row.starts_at.format("%-I:%M %p").to_string()} } " " span { class: "muted", "{zone}" }
                if let Some(minutes) = row.duration_minutes { div { class: "small muted", "{minutes} min" } }
            }
            td { class: "m-name",
                if let Some(href) = &href { a { href: "{href}", b { "{row.title}" } } } else { b { "{row.title}" } }
                span { title: "{row.project}", "{matter}" }
            }
            td { class: "hide-sm small",
                if let Some(court) = &row.court { "{court}" } else { span { class: "muted", "Not recorded" } }
                if let Some(judge) = &row.judicial_officer { div { class: "muted", "{judge}" } }
            }
            td { class: "hide-sm small",
                if row.mode == Mode::Unknown { span { class: "muted", {attendance(row.mode)} } } else { {attendance(row.mode)} }
                if let Some(travel) = row.travel_minutes { div { class: "muted", "{travel} min travel" } }
            }
            td { class: "small",
                {row.responsible_name.as_deref().unwrap_or("Unassigned")}
                if let Some(name) = &row.covering_name {
                    div { class: "muted", if row.coverage_accepted { "Covered by {name}" } else { "Asked {name} to cover" } }
                }
            }
            td { class: "small",
                div { class: "court-dates__tags",
                    for flag in &row.flags {
                        span { class: "tag {flag_tag(*flag).0}", {flag_tag(*flag).1} }
                    }
                    for gap in &missing { span { class: "tag red", "{gap}" } }
                    if row.flags.is_empty() && missing.is_empty() && open.is_empty() { span { class: "tag green", "Ready" } }
                }
                if !open.is_empty() { div { class: "muted", "Still to record: {open.join(\", \")}" } }
            }
        }
    }
}

fn board_body(board: &Board) -> Element {
    let mut days: Vec<(chrono::NaiveDate, Vec<&model::hearing_coverage::Row>)> = Vec::new();
    let mut rows: Vec<_> = board.rows.iter().collect();
    rows.sort_by_key(|row| (row.starts_at.date_naive(), row.starts_at));
    for row in rows {
        let day = row.starts_at.date_naive();
        match days.last_mut() {
            Some((last, rows)) if *last == day => rows.push(row),
            _ => days.push((day, vec![row])),
        }
    }
    rsx! {
        {board_filters(board)}
        if !board.unreadable_calendars.is_empty() {
            div { class: "callout warn", role: "status", style: "margin-bottom:12px",
                "Some matter calendars have not synced in the last two hours, so court dates recorded only in Google Calendar may be missing or out of date: {board.unreadable_calendars.join(\", \")}."
            }
        }
        div { class: "card table-wrap",
            if days.is_empty() {
                div { class: "empty", "No court dates in this date range." }
            } else {
                table { class: "table court-dates",
                    thead { tr { th { "Time" } th { "Court date" } th { class: "hide-sm", "Court" } th { class: "hide-sm", "Attendance" } th { "Lawyer" } th { "Needs attention" } } }
                    tbody {
                        for (day, rows) in days {
                            tr { class: "grp", td { colspan: "6", {day.format("%A, %B %-d").to_string()} } }
                            for row in rows { {board_row(row)} }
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
        document::Title { "Court date · Navigator" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        crate::redesign::AppShell { active: "Court Dates", path: HEARINGS_PATH,
            div { class: "court-date nav-theme",
                match data.as_ref() {
                    Some(Ok(Some(page))) => page_body(page),
                    Some(Ok(None)) => rsx! { h1 { "Court date not found" } },
                    _ => rsx! { h1 { "Court date could not be loaded" } },
                }
            }
        }
    }
}

/// The page in two columns: the work on the left, when and where and who on the right.
fn page_body(page: &Page) -> Element {
    let start = page
        .sections
        .iter()
        .flat_map(|section| &section.facts)
        .find(|fact| fact.label == "Start")
        .and_then(|fact| fact.value.as_deref());
    let (side, work): (Vec<_>, Vec<_>) = page
        .sections
        .iter()
        .partition(|section| matches!(section.title.as_str(), "When and where" | "Who"));
    // What happened comes first once the date has passed: the form to record it, then the report itself.
    let reporting = page.forms.as_ref().is_some_and(|forms| forms.can_report);
    let (first, rest): (Vec<_>, Vec<_>) = work
        .into_iter()
        .partition(|section| section.title == "After" && (reporting || !section.facts.is_empty()));
    let columns = if first.is_empty() {
        "two"
    } else {
        "two court-date__reporting"
    };
    rsx! {
        crate::components::BackBreadcrumb {
            href: page.back.clone(),
            label: if page.back == HEARINGS_PATH { "Court Dates".to_string() } else { "Matter".to_string() },
        }
        div { class: "page-head",
            div {
                h1 { "{page.heading}" }
                if let Some(start) = start { p { "{start}" } }
            }
        }
        div { class: "{columns}",
            div { class: "court-date__column",
                for section in first.into_iter().chain(rest) { {section_card(section, &page.heading, page.forms.as_ref())} }
            }
            div { class: "court-date__column",
                for section in side { {section_card(section, &page.heading, page.forms.as_ref())} }
            }
        }
    }
}

fn section_card(section: &Section, heading: &str, forms: Option<&HearingForms>) -> Element {
    let title = match section.title.as_str() {
        "After" => "Outcome report",
        "Bring and say" => "Preparation",
        title => title,
    };
    let report_id =
        (section.title == "After" && !section.facts.is_empty()).then_some(OUTCOME_REPORT_ID);
    // The page's heading already says what the event is.
    let (known, missing): (Vec<_>, Vec<_>) = section
        .facts
        .iter()
        .filter(|fact| fact.value.as_deref() != Some(heading))
        .partition(|fact| fact.value.is_some());
    let unverified: Vec<_> = known
        .iter()
        .filter(|fact| fact.source.is_none())
        .map(|fact| fact.label.as_str())
        .collect();
    let missing: Vec<_> = missing.iter().map(|fact| fact.label.as_str()).collect();
    let form = forms.and_then(|forms| section_form(&section.title, forms));
    let prompt = match (
        section.title.as_str(),
        section.prompt.as_deref(),
        form.is_some(),
    ) {
        ("Objectives", Some(_), false) => Some("No objectives recorded."),
        ("After", _, true) => None,
        (_, prompt, _) => prompt,
    };
    let empty = known.is_empty() && missing.is_empty() && prompt.is_none() && form.is_none();
    rsx! {
        section { class: "card", id: report_id,
            div { class: "card-head", h2 { "{title}" } }
            div { class: "card-body",
                if let Some(prompt) = prompt { p { class: "muted small", "{prompt}" } }
                if !known.is_empty() {
                    dl { class: "facts",
                        for fact in known {
                            dt { "{fact.label}" }
                            dd {
                                if let Some(href) = &fact.href { a { class: "link", href: "{href}", {fact.value.as_deref().unwrap_or_default()} } }
                                else { {fact.value.as_deref().unwrap_or_default()} }
                                if let Some(source) = fact.source.as_ref().filter(|source| *source != title) { span { class: "muted small", "{source}" } }
                            }
                        }
                    }
                }
                if !unverified.is_empty() {
                    p { class: "muted small", "Unverified: {unverified.join(\", \")}" }
                }
                if !missing.is_empty() {
                    p { class: "muted small", "Not recorded: {missing.join(\", \")}" }
                }
                if empty { p { class: "muted small", "Nothing recorded." } }
                {form}
            }
        }
    }
}

/// The form a section carries for this reader, closed until it is wanted; the outcome report opens by itself.
fn section_form(title: &str, forms: &HearingForms) -> Option<Element> {
    match title {
        "Objectives" if forms.can_edit_objectives => {
            let summary = if forms.objectives.is_empty() {
                "Add objectives"
            } else {
                "Edit objectives"
            };
            Some(rsx! { details { summary { "{summary}" } {objectives_form(forms)} } })
        }
        "Who" => forms.coverage.as_ref().map(|coverage| {
            let offered = coverage.accept_offer_id.is_some();
            let summary = if offered { "Accept coverage" } else { "Ask another lawyer to cover" };
            rsx! { details { open: offered, summary { "{summary}" } {coverage_forms(forms, coverage)} } }
        }),
        "Bring and say" => forms.brief.as_ref().map(|brief| brief_form(forms, brief)),
        "After" if forms.can_report => Some(report_form(forms)),
        _ => None,
    }
}

fn source_choices(brief: &BriefForm) -> Vec<Choice> {
    std::iter::once(Choice::new("", "Choose a document"))
        .chain(
            brief
                .documents
                .iter()
                .map(|(id, name)| Choice::new(id.to_string(), name.clone())),
        )
        .collect()
}

fn brief_form(forms: &HearingForms, brief: &BriefForm) -> Element {
    let details = &brief.details;
    let mut fields = vec![Field::select(
        "Source document",
        "source_document_id",
        source_choices(brief),
        (!details.source_document_id.is_nil()).then(|| details.source_document_id.to_string()),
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
    let start = brief.revision.starts_at.to_rfc3339();
    rsx! {
        FormCard {
            title: "Edit details and what to bring".to_owned(),
            action: forms.action.clone(),
            csrf_token: Some(forms.csrf.clone()),
            submit_label: "Save details".to_owned(),
            disclosure: Some(false),
            fields,
            extra_fields: Some(rsx! {
                if !brief.papers.is_empty() {
                    fieldset { class: "court-date__papers",
                        legend { "File-Ready papers and exhibits" }
                        for (id, name) in &brief.papers {
                            label { class: "check-label",
                                input {
                                    class: "nav-checkbox",
                                    r#type: "checkbox",
                                    name: "paper",
                                    value: "{id}",
                                    checked: details.paper_ids.contains(id),
                                }
                                "{name}"
                            }
                        }
                    }
                }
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
            form { class: "court-date__form", method: "post", action: "{forms.action}",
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
            form { class: "court-date__form", method: "post", action: "{forms.action}",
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
        form { class: "court-date__form", method: "post", action: "{forms.action}",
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
        form { class: "court-date__form", method: "post", action: "{forms.action}",
            input { r#type: "hidden", name: "action", value: "report" }
            input { r#type: "hidden", name: "_csrf", value: "{forms.csrf}" }
            fieldset {
                legend { "Appearance" }
                label { class: "check-label",
                    input { class: "nav-checkbox", r#type: "checkbox", name: "appeared", value: "true", required: true }
                    " I appeared"
                }
                label { "How"
                    select { class: "nav-select", name: "mode", required: true,
                        option { value: "", "Choose one" }
                        option { value: "in_person", "In person" }
                        option { value: "remote", "Remote" }
                    }
                }
                label { "Who appeared"
                    textarea { class: "nav-input", name: "appearances", rows: 2, maxlength: "500", required: true, placeholder: "Each person who appeared, and whether in person or remotely" }
                }
            }
            if !forms.objectives.is_empty() {
                fieldset {
                    legend { "Objectives" }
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
                }
            }
            fieldset {
                legend { "Result" }
                label { "What the court ordered"
                    textarea { class: "nav-input", name: "order", rows: 4, maxlength: "4000", required: true }
                }
                label { "Next date, if the court set one"
                    input { class: "nav-input", name: "next_at", r#type: "datetime-local" }
                }
                p { class: "muted small", "A next date goes to court date review before it reaches the calendar." }
            }
            button { class: "nav-btn nav-btn--primary", r#type: "submit", "File outcome report" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_names_people_and_what_needs_attention() {
        let lawyer = uuid::Uuid::now_v7();
        let row = model::hearing_coverage::Row {
            deadline_id: Some(uuid::Uuid::now_v7()),
            project: "sample-litigation".into(),
            matter_name: "Cruller v. Prine".into(),
            title: "Status conference".into(),
            starts_at: "2030-05-01T09:30:00-07:00".parse().unwrap(),
            zone: Some("America/Los_Angeles".into()),
            responsible: Some(lawyer),
            responsible_name: Some("Synthetic Lawyer".into()),
            objectives_missing: true,
            papers_ready: Some(true),
            flags: vec![Flag::Uncovered],
            ..Default::default()
        };
        let calendar_only = model::hearing_coverage::Row {
            deadline_id: None,
            title: "Calendar call".into(),
            ..row.clone()
        };
        let ready = model::hearing_coverage::Row {
            objectives_written: true,
            client_confirmed: Some(true),
            mode: Mode::InPerson,
            flags: vec![],
            ..row.clone()
        };
        let board = Board {
            filter: model::hearing_coverage::Filter {
                lawyer: Some(lawyer),
                ..Default::default()
            },
            rows: vec![row, calendar_only, ready],
            lawyers: vec![(lawyer, "Synthetic Lawyer".into())],
            states: vec!["NV".into()],
            unreadable_calendars: vec!["sample-estate".into()],
            calendars_synced_at: Some("2030-05-01T16:05:00Z".parse().unwrap()),
        };
        let synced = dioxus_ssr::render_element(calendar_sync(&board, "local-form-proof"));
        for shown in ["9:05 AM PT, May 1, 2030", ">Sync now<", "local-form-proof"] {
            assert!(synced.contains(shown), "{shown}: {synced}");
        }
        let never = dioxus_ssr::render_element(calendar_sync(&Board::default(), ""));
        assert!(never.contains("not synced yet"));
        let html = dioxus_ssr::render_element(board_body(&board));
        for shown in [
            "Wednesday, May 1",
            "9:30 AM",
            ">PT<",
            "Cruller v. Prine",
            "Needs coverage",
            "Objectives missing",
            "Still to record: client, remote request",
            ">Ready<",
            "data-facts",
            "sample-estate",
            ">Clear<",
            &format!(r#"value="{lawyer}" selected"#),
        ] {
            assert!(html.contains(shown), "{shown}: {html}");
        }
        assert!(!html.contains("Person ID") && !html.contains("Unverified"));
        let empty = dioxus_ssr::render_element(board_body(&Board::default()));
        assert!(empty.contains("No court dates in this date range.") && !empty.contains(">Clear<"));
    }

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
                    client_confirmed: Some(true),
                    ..Default::default()
                },
                documents: vec![(source, "Order setting conference.pdf".into())],
                papers: vec![(paper, "Exhibit list.pdf".into())],
            }),
        };
        let page = Page {
            heading: "Synthetic Hearing".into(),
            back: "/app/lawyer/hearings".into(),
            sections: vec![
                Section {
                    title: "Bring and say".into(),
                    facts: vec![],
                    prompt: None,
                },
                Section {
                    title: "Who".into(),
                    facts: vec![Fact {
                        label: "Client attendance".into(),
                        value: None,
                        source: None,
                        href: None,
                    }],
                    prompt: None,
                },
            ],
            forms: Some(forms),
        };
        let html = dioxus_ssr::render_element(page_body(&page));
        for value in [
            "name=\"_csrf\"",
            "local-form-proof",
            "name=\"brief_sequence\"",
            "2030-07-16T10:00:00-04:00",
            "Department A",
            "What to bring (client-visible)",
            "Order setting conference.pdf",
        ] {
            assert!(html.contains(value), "{value}");
        }
        assert!(html.contains(&source.to_string()));
        assert!(html.contains(&paper.to_string()));
    }

    fn forms() -> HearingForms {
        HearingForms {
            action: "/app/hearings/example/work".into(),
            csrf: "local-form-proof".into(),
            objectives: vec!["Set a trial date".into(), "Admit the exhibit".into()],
            can_edit_objectives: true,
            can_report: true,
            coverage: None,
            brief: None,
        }
    }

    fn section(title: &str) -> Section {
        Section {
            title: title.into(),
            facts: vec![],
            prompt: Some(format!("Prompt for {title}")),
        }
    }

    /// The lawyer who appeared files the outcome report, with one outcome asked for each saved objective.
    #[test]
    fn the_outcome_report_asks_for_a_result_on_each_objective() {
        let mut page = Page {
            heading: "Synthetic Hearing".into(),
            back: HEARINGS_PATH.into(),
            sections: ["Objectives", "After", "Court"].map(section).into(),
            forms: Some(forms()),
        };
        let html = dioxus_ssr::render_element(page_body(&page));
        for shown in [
            r#"name="action" value="report""#,
            r#"name="_csrf" value="local-form-proof""#,
            r#"name="result1""#,
            r#"name="result2""#,
            "Admit the exhibit",
            "File outcome report",
            "Edit objectives",
            "Prompt for Court",
        ] {
            assert!(html.contains(shown));
        }
        assert!(!html.contains(r#"name="result3""#));
        assert!(!html.contains("Prompt for After"));

        page.forms = Some(HearingForms {
            objectives: vec![],
            ..forms()
        });
        let html = dioxus_ssr::render_element(page_body(&page));
        assert!(html.contains("Add objectives"));
        assert!(!html.contains(r#"name="result1""#));
    }

    #[test]
    fn the_list_names_every_preparation_gap_and_keeps_an_unlisted_filter() {
        let row = model::hearing_coverage::Row {
            deadline_id: Some(uuid::Uuid::now_v7()),
            project: "sample-litigation".into(),
            title: "Status conference".into(),
            starts_at: "2030-05-01T09:30:00-07:00".parse().unwrap(),
            covering_name: Some("Sample Lawyer".into()),
            papers_ready: Some(false),
            client_confirmed: Some(false),
            remote_request_on_time: Some(false),
            flags: vec![Flag::Unrecorded],
            ..Default::default()
        };
        let accepted = model::hearing_coverage::Row {
            coverage_accepted: true,
            remote_request_on_time: Some(true),
            ..row.clone()
        };
        let departed = uuid::Uuid::now_v7();
        let board = Board {
            filter: model::hearing_coverage::Filter {
                lawyer: Some(departed),
                state: Some("WA".into()),
                from: chrono::NaiveDate::from_ymd_opt(2030, 5, 1),
                through: chrono::NaiveDate::from_ymd_opt(2030, 6, 1),
                ..Default::default()
            },
            rows: vec![row, accepted],
            states: vec!["NV".into()],
            ..Default::default()
        };
        let html = dioxus_ssr::render_element(board_body(&board));
        for shown in [
            "Selected lawyer",
            r#"value="WA" selected"#,
            r#"value="2030-05-01""#,
            r#"value="2030-06-01""#,
            "Not on the Deadlines list",
            "Papers not ready",
            "Client not confirmed",
            "Remote request late",
            "Still to record: objectives",
            "Asked Sample Lawyer to cover",
            "Covered by Sample Lawyer",
            "sample-litigation",
        ] {
            assert!(html.contains(shown));
        }
        assert_eq!(html.matches("Remote request late").count(), 1);
    }

    /// The board reads its filter from the address, ignores blank fields, and refuses one it cannot parse.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn the_board_filter_comes_from_the_address() {
        let reader = std::sync::Arc::new(Reader {
            board: Box::new(|_, filter| {
                Box::pin(async move {
                    Ok(Board {
                        filter,
                        ..Default::default()
                    })
                })
            }),
            page: Box::new(|_, _| Box::pin(async { Ok(None) })),
        });
        let load = |query: &'static str| {
            let reader = reader.clone();
            async move {
                let (mut parts, ()) = axum::http::Request::builder()
                    .uri(format!("{HEARINGS_PATH}?{query}"))
                    .body(())
                    .unwrap()
                    .into_parts();
                parts.extensions.insert(reader);
                parts.extensions.insert(crate::people::ViewerRole::Lawyer);
                parts.extensions.insert(views::brand::BrandKey::Neon);
                dioxus_fullstack_core::FullstackContext::new(parts)
                    .scope(load_board_data())
                    .await
            }
        };
        let board = load("state=NV&from=2030-05-01&needs_coverage=true&through=")
            .await
            .unwrap();
        assert_eq!(board.filter.state.as_deref(), Some("NV"));
        assert_eq!(
            board.filter.from,
            chrono::NaiveDate::from_ymd_opt(2030, 5, 1)
        );
        assert!(board.filter.needs_coverage && board.filter.through.is_none());
        let viewer = Viewer {
            role: crate::people::ViewerRole::Lawyer,
            person: None,
            brand: String::new(),
        };
        let page = (reader.page)(viewer, uuid::Uuid::nil()).await;
        assert!(page.unwrap().is_none());
        assert!(load("from=soon").await.is_err());
    }

    #[test]
    fn every_flag_reads_as_its_own_label() {
        let labels = [
            Flag::Overlap,
            Flag::Uncovered,
            Flag::Unrecorded,
            Flag::Unverified,
        ]
        .map(|flag| flag_tag(flag).1);
        assert_eq!(
            labels,
            [
                "Schedule conflict",
                "Needs coverage",
                "Not on the Deadlines list",
                "Awaiting review"
            ]
        );
    }
}
