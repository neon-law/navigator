//! Opt-in request-local Astrology Chart Section for authorized Matter Pages.

mod browser;
mod draft;
mod state;

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

type PageState =
    state::ChartState<draft::Draft, crate::astrology_chart::calculated::CalculatedChart>;

/// Server-resolved eligibility only. Birth inputs and results never cross the SSR seam.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChartSectionView {
    #[default]
    Unavailable,
    ReadOnly,
    Available {
        project_id: Uuid,
        csrf_token: String,
    },
}

/// Missing request context is different from an explicitly ordinary session.
#[cfg(feature = "server")]
pub(crate) fn section_view(
    project_id: Uuid,
    lens: crate::sections::PageLens,
    csrf: Option<&str>,
    read_only: Option<bool>,
) -> ChartSectionView {
    if read_only == Some(true) {
        ChartSectionView::ReadOnly
    } else if read_only == Some(false) && lens != crate::sections::PageLens::Clerk {
        match csrf.filter(|token| !token.is_empty()) {
            Some(token) => ChartSectionView::Available {
                project_id,
                csrf_token: token.to_owned(),
            },
            None => ChartSectionView::Unavailable,
        }
    } else {
        ChartSectionView::Unavailable
    }
}

impl std::fmt::Debug for ChartSectionView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => formatter.write_str("Unavailable"),
            Self::ReadOnly => formatter.write_str("ReadOnly"),
            Self::Available { project_id, .. } => formatter
                .debug_struct("Available")
                .field("project_id", project_id)
                .field("csrf_token", &"[redacted]")
                .finish(),
        }
    }
}

/// Which calculation door a chart form posts to.
#[derive(Clone, Copy, PartialEq)]
enum ChartTarget {
    /// A Project participant's chart on a Matter Page.
    Project(Uuid),
    /// The signed-in Person's own chart, from a birth place.
    Personal,
    /// The Vesta chart reads the session Person’s birth details at calculation time.
    SavedProfile,
}

impl ChartTarget {
    fn endpoint(self) -> String {
        match self {
            Self::Project(project_id) => format!("/app/api/projects/{project_id}/astrology-chart"),
            Self::Personal | Self::SavedProfile => PERSONAL_CHART_ENDPOINT.to_owned(),
        }
    }
}

/// The signed-in Person's own chart door.
pub const PERSONAL_CHART_ENDPOINT: &str = "/app/api/astrology-chart";

/// The signed-in Person's own chart form: birth date, local clock, and place.
#[component]
pub fn PersonalChartForm(csrf_token: String, #[props(default)] saved: bool) -> Element {
    let target = if saved {
        ChartTarget::SavedProfile
    } else {
        ChartTarget::Personal
    };
    rsx! {
        PrivateChartForm { target, csrf_token }
    }
}

#[component]
pub fn PrivateChartSection(view: ChartSectionView) -> Element {
    match view {
        ChartSectionView::Available {
            project_id,
            csrf_token,
        } if !csrf_token.is_empty() => rsx! {
            PrivateChartForm { key: "{project_id}", target: ChartTarget::Project(project_id), csrf_token }
        },
        ChartSectionView::ReadOnly => rsx! {
            section {
                class: "private-chart matter-section",
                "data-section": "astrology_chart",
                crate::components::Panel {
                    id: "section-astrology_chart".to_owned(),
                    title: "Astrology chart".to_owned(),
                    p {
                        "This is a read-only view. Personal inputs and calculation controls are unavailable."
                    }
                }
            }
        },
        _ => rsx! {
            section {
                class: "private-chart matter-section",
                "data-section": "astrology_chart",
                crate::components::Panel {
                    id: "section-astrology_chart".to_owned(),
                    title: "Astrology chart".to_owned(),
                    p { class: "matter-section__empty",
                        "Private calculation is unavailable in this view."
                    }
                }
            }
        },
    }
}

/// Where the calculation stands, under the form.
fn status_line(status: state::Status, saved: bool) -> Element {
    match status {
        state::Status::Calculating => rsx! {
            p { role: "status", "Calculating…" }
        },
        state::Status::Complete => rsx! {
            p { role: "status", "Calculation complete." }
        },
        state::Status::Refused(message) => rsx! {
            p { role: "alert", "{message}" }
        },
        state::Status::Idle if saved => rsx! {},
        state::Status::Idle => rsx! {
            p { "Clear or leave this page to discard its inputs and result." }
        },
    }
}

#[allow(clippy::too_many_lines)]
#[component]
fn PrivateChartForm(target: ChartTarget, csrf_token: String) -> Element {
    let saved = target == ChartTarget::SavedProfile;
    let personal = !matches!(target, ChartTarget::Project(_));
    let blank = move || {
        if personal {
            draft::Draft::personal()
        } else {
            draft::Draft::default()
        }
    };
    let state_key = match target {
        ChartTarget::Project(project_id) => project_id,
        ChartTarget::Personal | ChartTarget::SavedProfile => Uuid::nil(),
    };
    let mut state = use_signal(move || {
        let mut initial = PageState::new(state_key);
        initial.draft = blank();
        initial
    });
    let ready = use_signal(|| false);
    let runtime = use_hook(browser::Runtime::default);
    let cleanup = runtime.clone();
    use_drop(move || cleanup.dispose());
    let mounted = runtime.clone();
    let submit = runtime.clone();
    let submit_csrf = csrf_token.clone();
    let clear = runtime.clone();
    let edit_runtime = runtime.clone();
    let edit = EventHandler::new(move |(field, value): (Input, String)| {
        edit_runtime.cancel();
        state.write().edit(|draft| field.set(draft, value));
    });
    let toggle_runtime = runtime.clone();
    let toggle = EventHandler::new(move |(body, selected): (String, bool)| {
        toggle_runtime.cancel();
        state.write().edit(|draft| {
            draft.bodies.retain(|name| name != &body);
            if selected {
                draft.bodies.push(body);
            }
        });
    });
    let consent_runtime = runtime.clone();
    let consent = EventHandler::new(move |checked: bool| {
        consent_runtime.cancel();
        state.write().edit(|draft| draft.consent = checked);
    });
    let (draft, chart, status) = {
        let current = state.read();
        (current.draft.clone(), current.chart.clone(), current.status)
    };
    let disabled = !ready() || status == state::Status::Calculating;
    let action = target.endpoint();
    let endpoint = action.clone();
    rsx! {
        section {
            class: "private-chart matter-section",
            "data-section": "astrology_chart",
            "data-private-chart": "true",
            onmounted: move |event| mounted.mounted(&event, state, ready),
            crate::components::Panel {
                id: "section-astrology_chart".to_owned(),
                title: "Astrology chart".to_owned(),
                if !saved {
                    p {
                        "Optional personal reflection. Inputs and results belong only to this page; they are not saved as a chart or added to chart history."
                    }
                }
                noscript {
                    p { "Enable JavaScript to calculate a private chart." }
                }
                form {
                    method: "post",
                    action,
                    autocomplete: "off",
                    aria_label: "Private astrology chart calculation",
                    onsubmit: move |event| {
                        event.prevent_default();
                        if !ready() || state.read().status == state::Status::Calculating {
                            return;
                        }
                        let payload = if personal {
                            state.read().draft.personal_payload(saved)
                        } else {
                            state.read().draft.payload()
                        };
                        match payload {
                            Ok(payload) => {
                                let ticket = state.write().begin();
                                submit.submit(state, ticket, payload, submit_csrf.clone(), endpoint.clone());
                            }
                            Err(message) => state.write().status = state::Status::Refused(message),
                        }
                    },
                    input {
                        r#type: "hidden",
                        name: "_csrf",
                        value: "{csrf_token}",
                    }
                    fieldset { disabled, class: "private-chart__fields",
                        legend { if saved { "Chart options" } else { "Birth inputs" } }
                        if personal && !saved {
                            PrivateInput {
                                label: "Birth date",
                                name: "birth-date",
                                kind: "date",
                                value: draft.date.clone(),
                                min: "1900-01-01",
                                max: "2049-12-31",
                                oninput: move |value| edit.call((Input::Date, value)),
                            }
                            PrivateInput {
                                label: "Local birth time",
                                name: "birth-time",
                                kind: "time",
                                value: draft.time.clone(),
                                oninput: move |value| edit.call((Input::Time, value)),
                            }
                            PrivateInput {
                                label: "Birth city",
                                name: "birth-city",
                                kind: "text",
                                value: draft.city.clone(),
                                oninput: move |value| edit.call((Input::City, value)),
                            }
                            PrivateInput {
                                label: "Birth country (name or two-letter code)",
                                name: "birth-country",
                                kind: "text",
                                value: draft.country.clone(),
                                oninput: move |value| edit.call((Input::Country, value)),
                            }
                            p { class: "nav-help",
                                "The city resolves on this server, through Navigator's offline place index, to coordinates and the time-zone offset in effect on that date."
                            }
                        } else if !saved {
                            label { class: "nav-field",
                                span { class: "nav-label", "Clock precision" }
                                select {
                                    class: "nav-input",
                                    name: "precision",
                                    value: "{draft.precision}",
                                    "data-private-input": "true",
                                    oninput: move |event| edit.call((Input::Precision, event.value())),
                                    option { value: "exact", "Exact" }
                                    option { value: "approximate", "Approximate" }
                                    option { value: "unknown", "Unknown" }
                                }
                            }
                            PrivateInput {
                                label: "Birth date",
                                name: "birth-date",
                                kind: "date",
                                value: draft.date,
                                min: "1900-01-01",
                                max: "2049-12-31",
                                oninput: move |value| edit.call((Input::Date, value)),
                            }
                            if draft.precision != "unknown" {
                                PrivateInput {
                                    label: "Local birth time",
                                    name: "birth-time",
                                    kind: "time",
                                    value: draft.time,
                                    oninput: move |value| edit.call((Input::Time, value)),
                                }
                                PrivateInput {
                                    label: "Explicit UTC offset in seconds (if clock repeats)",
                                    name: "birth-offset",
                                    kind: "number",
                                    value: draft.offset_seconds,
                                    required: false,
                                    min: "-86400",
                                    max: "86400",
                                    step: "1",
                                    oninput: move |value| edit.call((Input::Offset, value)),
                                }
                            }
                            if draft.precision == "approximate" {
                                PrivateInput {
                                    label: "Clock uncertainty in seconds",
                                    name: "birth-uncertainty",
                                    kind: "number",
                                    value: draft.uncertainty_seconds,
                                    min: "1",
                                    max: "4294967295",
                                    step: "1",
                                    oninput: move |value| edit.call((Input::Uncertainty, value)),
                                }
                            }
                            PrivateInput {
                                label: "IANA time zone",
                                name: "birth-zone",
                                kind: "text",
                                value: draft.zone,
                                oninput: move |value| edit.call((Input::Zone, value)),
                            }
                            PrivateInput {
                                label: "Longitude (east-positive degrees)",
                                name: "birth-longitude",
                                kind: "number",
                                value: draft.longitude,
                                min: "-180",
                                max: "180",
                                oninput: move |value| edit.call((Input::Longitude, value)),
                            }
                            PrivateInput {
                                label: "Latitude (north-positive degrees)",
                                name: "birth-latitude",
                                kind: "number",
                                value: draft.latitude,
                                min: "-90",
                                max: "90",
                                oninput: move |value| edit.call((Input::Latitude, value)),
                            }
                        }
                        label { class: "nav-field",
                            span { class: "nav-label", "House convention" }
                            select {
                                class: "nav-input",
                                name: "houses",
                                value: "{draft.houses}",
                                disabled: !personal && draft.precision != "exact",
                                "data-private-input": "true",
                                oninput: move |event| edit.call((Input::Houses, event.value())),
                                option { value: "none", "No houses" }
                                option { value: "equal", "Equal" }
                                option { value: "whole_sign", "Whole sign" }
                                option { value: "placidus", "Placidus" }
                            }
                        }
                        p { class: "nav-help",
                            "Only an exact clock supports houses. Placidus is undefined inside the polar circles and is refused there. Sidereal and composite charts are unavailable."
                        }
                        fieldset { class: "private-chart__bodies",
                            legend { "Selected bodies" }
                            for body in ephemeris::lines::CHART_BODIES {
                                label { class: "chart-toggle",
                                    input {
                                        class: "nav-checkbox",
                                        r#type: "checkbox",
                                        name: "bodies",
                                        value: body.name(),
                                        checked: draft.bodies.iter().any(|name| name == body.name()),
                                        "data-private-input": "true",
                                        oninput: move |event| toggle.call((body.name().to_owned(), event.checked())),
                                    }
                                    "{crate::ephemeris_labels::chart_body_label(body)}"
                                }
                            }
                        }
                        label { class: "chart-toggle",
                            input {
                                class: "nav-checkbox",
                                r#type: "checkbox",
                                name: "consent",
                                checked: draft.consent,
                                required: true,
                                "data-private-input": "true",
                                oninput: move |event| consent.call(event.checked()),
                            }
                            "I consent to using these inputs for this calculation and personal reflection."
                        }
                        button {
                            class: "nav-btn nav-btn--primary",
                            r#type: "submit",
                            "Calculate chart"
                        }
                    }
                    button {
                        class: "nav-btn",
                        r#type: "button",
                        "data-private-clear": "true",
                        onclick: move |_| {
                            clear.cancel();
                            state.write().clear();
                            state.write().draft = blank();
                        },
                        if saved { "Clear result" } else { "Clear inputs and result" }
                    }
                }
                {status_line(status, saved)}
                if let Some(chart) = chart {
                    div { "data-private-result": "true",
                        crate::astrology_chart::calculated::CalculatedAstrologyChart { chart }
                    }
                }
            }
        }
    }
}

#[component]
fn PrivateInput(
    label: &'static str,
    name: &'static str,
    kind: &'static str,
    value: String,
    oninput: EventHandler<String>,
    #[props(default = true)] required: bool,
    #[props(default = "any")] step: &'static str,
    #[props(default)] min: Option<&'static str>,
    #[props(default)] max: Option<&'static str>,
) -> Element {
    rsx! {
        label { class: "nav-field",
            span { class: "nav-label", "{label}" }
            input {
                class: "nav-input",
                r#type: kind,
                name,
                value,
                required,
                min,
                max,
                step,
                autocomplete: "off",
                maxlength: "128",
                "data-private-input": "true",
                oninput: move |event| oninput.call(event.value()),
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Input {
    Precision,
    Date,
    Time,
    Zone,
    Offset,
    Uncertainty,
    Longitude,
    Latitude,
    City,
    Country,
    Houses,
}
impl Input {
    fn set(self, draft: &mut draft::Draft, value: String) {
        match self {
            Self::Precision => {
                draft.precision = value;
                draft.houses = "none".into();
                if draft.precision == "unknown" {
                    draft.time.clear();
                    draft.offset_seconds.clear();
                }
                if draft.precision != "approximate" {
                    draft.uncertainty_seconds.clear();
                }
            }
            Self::Date => draft.date = value,
            Self::Time => draft.time = value,
            Self::Zone => draft.zone = value,
            Self::Offset => draft.offset_seconds = value,
            Self::Uncertainty => draft.uncertainty_seconds = value,
            Self::Longitude => draft.longitude = value,
            Self::Latitude => draft.latitude = value,
            Self::City => draft.city = value,
            Self::Country => draft.country = value,
            Self::Houses => draft.houses = value,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn available() -> ChartSectionView {
        ChartSectionView::Available {
            project_id: Uuid::nil(),
            csrf_token: "synthetic-private-session-token".into(),
        }
    }

    fn render(view: ChartSectionView) -> String {
        let mut dom =
            VirtualDom::new_with_props(PrivateChartSection, PrivateChartSectionProps { view });
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[cfg(feature = "server")]
    #[test]
    fn calculation_controls_require_explicit_writable_request_context() {
        use crate::sections::PageLens;
        for lens in [PageLens::Client, PageLens::Lawyer] {
            assert!(matches!(
                section_view(Uuid::nil(), lens, Some("token"), Some(false)),
                ChartSectionView::Available { .. }
            ));
            for csrf in [None, Some("")] {
                assert_eq!(
                    section_view(Uuid::nil(), lens, csrf, Some(false)),
                    ChartSectionView::Unavailable
                );
            }
            assert_eq!(
                section_view(Uuid::nil(), lens, Some("token"), None),
                ChartSectionView::Unavailable
            );
            assert_eq!(
                section_view(Uuid::nil(), lens, Some("token"), Some(true)),
                ChartSectionView::ReadOnly
            );
        }
        assert_eq!(
            section_view(Uuid::nil(), PageLens::Clerk, Some("token"), Some(false)),
            ChartSectionView::Unavailable
        );
        assert_eq!(
            crate::sections::LoadContext::empty(PageLens::Lawyer).private_chart,
            ChartSectionView::Unavailable,
            "offline preview never receives write eligibility"
        );
    }

    #[test]
    fn eligibility_debug_redacts_the_session_credential() {
        let text = format!("{:?}", available());
        assert!(
            !text.contains("synthetic-private-session-token"),
            "debug formatting cannot disclose a session credential"
        );
        assert!(
            text.contains(&Uuid::nil().to_string()),
            "Project metadata remains useful"
        );
    }

    #[test]
    fn authorized_ssr_has_only_a_blank_disabled_post_form() {
        let html = render(available());
        crate::components::form::assert_forms_accessible(&html, "private chart");
        assert!(
            html.contains("method=\"post\""),
            "a degraded form must never default to GET"
        );
        assert!(
            html.contains("/app/api/projects/00000000-0000-0000-0000-000000000000/astrology-chart")
        );
        assert!(
            html.contains("disabled"),
            "personal inputs stay disabled before hydration"
        );
        assert!(html.contains("name=\"_csrf\""));
        assert!(html.contains("personal reflection"));
        assert!(
            !html.contains("<svg"),
            "SSR carries no private calculated result"
        );
        let value = serde_json::to_string(&available()).unwrap();
        for private_field in [
            "birth_time",
            "positions",
            "metadata",
            "latitude_deg",
            "longitude_deg",
        ] {
            assert!(
                !value.contains(private_field),
                "hydration carries eligibility only"
            );
        }
    }

    #[test]
    fn readonly_and_missing_eligibility_have_no_personal_input_controls() {
        for view in [ChartSectionView::ReadOnly, ChartSectionView::Unavailable] {
            let html = render(view);
            assert!(!html.contains("<form") && !html.contains("<input"));
        }
        assert!(render(ChartSectionView::ReadOnly).contains("read-only"));
        assert!(render(ChartSectionView::Unavailable).contains("unavailable in this view"));
        let blank = ChartSectionView::Available {
            project_id: Uuid::nil(),
            csrf_token: String::new(),
        };
        assert!(render(blank).contains("unavailable in this view"));
    }

    #[test]
    fn editing_a_project_chart_form_reveals_the_fields_its_precision_needs() {
        let dom = VirtualDom::new_with_props(
            PrivateChartSection,
            PrivateChartSectionProps { view: available() },
        );
        let mut page = crate::test_events::Mounted::new(dom);
        let selected = page.html().matches("checked=true").count();
        assert!(!page.html().contains("birth-uncertainty"));
        page.form("submit", 0, "");
        assert!(
            page.html().contains("Clear or leave this page"),
            "an unhydrated form never submits"
        );
        page.mount(0);
        page.form("input", 18, "approximate");
        assert!(page.html().contains("name=\"birth-uncertainty\""));
        for nth in 19..page.count("input") {
            page.form("input", nth, "true");
        }
        let html = page.html();
        assert!(
            html.contains("name=\"birth-zone\" value=\"true\""),
            "{html}"
        );
        assert!(
            html.contains("name=\"birth-uncertainty\" value=\"true\""),
            "{html}"
        );
        assert_eq!(html.matches("checked=true").count(), selected);
        page.form("input", 2, "false");
        assert_eq!(page.html().matches("checked=true").count(), selected - 1);
        page.form("input", 2, "true");
        page.form("input", 1, "true");
        page.form("input", 0, "equal");
        assert_eq!(
            page.html().matches("checked=true").count(),
            selected + 1,
            "consent is given"
        );
        page.click(0);
        let html = page.html();
        assert!(!html.contains("birth-uncertainty"), "{html}");
        assert!(html.contains("Clear or leave this page"), "{html}");
    }

    /// Submitting either form checks the draft first; a complete one starts a
    /// calculation, which only a browser can carry out.
    #[test]
    fn a_hydrated_form_submits_only_a_draft_with_consent() {
        const CONSENT: &str = "Explicit consent for personal reflection is required.";
        let project = VirtualDom::new_with_props(
            PrivateChartSection,
            PrivateChartSectionProps { view: available() },
        );
        let mut page = crate::test_events::Mounted::new(project);
        page.mount(0);
        page.form("submit", 0, "");
        assert!(page.html().contains(CONSENT));

        let saved = VirtualDom::new_with_props(
            PersonalChartForm,
            PersonalChartFormProps {
                csrf_token: "synthetic".into(),
                saved: true,
            },
        );
        let mut page = crate::test_events::Mounted::new(saved);
        page.mount(0);
        page.form("submit", 0, "");
        assert!(page.html().contains(CONSENT));
        page.form("input", 1, "true");
        page.form("submit", 0, "");
        let html = page.html();
        assert!(
            html.contains("Private calculation requires the browser."),
            "{html}"
        );
    }

    #[test]
    fn each_status_reads_in_words() {
        use super::state::Status;
        let line = |status, saved| {
            let line = status_line(status, saved);
            dioxus_ssr::render_element(rsx! { {line} })
        };
        assert_eq!(
            line(Status::Calculating, false),
            r#"<p role="status">Calculating…</p>"#
        );
        assert_eq!(
            line(Status::Complete, false),
            r#"<p role="status">Calculation complete.</p>"#
        );
        assert_eq!(
            line(Status::Refused("Synthetic refusal."), false),
            r#"<p role="alert">Synthetic refusal.</p>"#
        );
        assert!(!line(Status::Idle, true).contains("<p"));
        assert!(line(Status::Idle, false).contains("Clear or leave this page"));
    }

    #[test]
    fn a_personal_chart_form_edits_the_birth_place_and_a_saved_one_asks_for_none() {
        let dom = VirtualDom::new_with_props(
            PersonalChartForm,
            PersonalChartFormProps {
                csrf_token: "synthetic".into(),
                saved: false,
            },
        );
        let mut page = crate::test_events::Mounted::new(dom);
        for (nth, value) in [
            (18, "2000-01-01"),
            (19, "12:00"),
            (20, "Sample City"),
            (21, "NZ"),
        ] {
            page.form("input", nth, value);
        }
        let html = page.html();
        assert!(
            html.contains("name=\"birth-city\" value=\"Sample City\""),
            "{html}"
        );
        assert!(
            html.contains("name=\"birth-country\" value=\"NZ\""),
            "{html}"
        );
        assert!(
            html.contains("name=\"birth-date\" value=\"2000-01-01\""),
            "{html}"
        );
        assert!(
            html.contains("name=\"birth-time\" value=\"12:00\""),
            "{html}"
        );
        assert!(html.contains(PERSONAL_CHART_ENDPOINT));

        let dom = VirtualDom::new_with_props(
            PersonalChartForm,
            PersonalChartFormProps {
                csrf_token: "synthetic".into(),
                saved: true,
            },
        );
        let html = crate::test_events::Mounted::new(dom).html();
        assert!(html.contains("Chart options") && html.contains("Clear result"));
        assert!(!html.contains("birth-city") && !html.contains("Clear or leave this page"));
    }

    #[test]
    fn eligibility_debug_names_views_without_credentials() {
        assert_eq!(
            format!("{:?}", ChartSectionView::Unavailable),
            "Unavailable"
        );
        assert_eq!(format!("{:?}", ChartSectionView::ReadOnly), "ReadOnly");
    }

    #[test]
    fn editing_places_and_houses_updates_only_that_field() {
        let mut draft = super::draft::Draft::personal();
        Input::City.set(&mut draft, "Sample City".into());
        Input::Country.set(&mut draft, "NZ".into());
        assert_eq!(draft.city, "Sample City");
        assert_eq!(draft.country, "NZ");
        assert_eq!(draft.houses, "placidus");
    }

    #[test]
    fn editing_precision_clears_the_clock_fields_that_no_longer_apply() {
        let mut draft = super::draft::Draft {
            time: "12:00".into(),
            offset_seconds: "0".into(),
            uncertainty_seconds: "30".into(),
            houses: "equal".into(),
            ..super::draft::Draft::default()
        };
        Input::Precision.set(&mut draft, "unknown".into());
        assert_eq!(draft.precision, "unknown");
        assert!(draft.time.is_empty());
        assert!(draft.offset_seconds.is_empty());
        assert!(draft.uncertainty_seconds.is_empty());
        assert_eq!(draft.houses, "none");
        Input::Precision.set(&mut draft, "approximate".into());
        Input::Uncertainty.set(&mut draft, "45".into());
        Input::Time.set(&mut draft, "01:02".into());
        Input::Offset.set(&mut draft, "3600".into());
        assert_eq!(draft.uncertainty_seconds, "45");
        assert_eq!(draft.time, "01:02");
        assert_eq!(draft.offset_seconds, "3600");
        Input::Precision.set(&mut draft, "exact".into());
        assert!(draft.uncertainty_seconds.is_empty());
        assert_eq!(draft.time, "01:02");
        Input::Date.set(&mut draft, "2000-01-01".into());
        Input::Zone.set(&mut draft, "UTC".into());
        Input::Longitude.set(&mut draft, "-122.3".into());
        Input::Latitude.set(&mut draft, "47.6".into());
        Input::Houses.set(&mut draft, "whole_sign".into());
        assert_eq!(draft.date, "2000-01-01");
        assert_eq!(draft.zone, "UTC");
        assert_eq!(draft.longitude, "-122.3");
        assert_eq!(draft.latitude, "47.6");
        assert_eq!(draft.houses, "whole_sign");
    }
}
