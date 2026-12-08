//! Contacts in the prototype's layout (`guieb-shook/navigator/v1/contacts.js`): everyone tied to a matter, with how to
//! reach them.
//!
//! - A matter's Contacts tab groups them by side (client side, other side, court, other), with Add contact and, on
//!   each card, Edit for the phone and preferred method.
//! - The firm's Contacts page lists the same people by matter, in collapsible sections, or as one list of everyone,
//!   with search.
//!
//! The client comes from the matter's client-side participation; everyone else is a Project Reference, which grants
//! nothing on the matter. The firm's own people are on Participants, not here.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::redesign::ic;

pub const CONTACTS: &str = "/app/contacts";

/// The sides in the order the tab shows them: the key the classes use, the heading and the tag tone.
pub(crate) const SIDES: [(&str, &str, &str); 4] = [
    ("client", "Client side", "green"),
    ("other-side", "Other side", "red"),
    ("court", "Court", "hearing"),
    ("other", "Other", "grey"),
];

/// The preferred-contact methods, as the Edit and Add forms list them.
const METHODS: [(&str, &str); 3] = [("phone", "Phone"), ("text", "Text"), ("email", "Email")];

fn method_label(method: &str) -> &str {
    METHODS
        .iter()
        .find(|(key, _)| *key == method)
        .map_or(method, |(_, label)| label)
}

fn tone(side: &str) -> &'static str {
    SIDES
        .iter()
        .find(|(key, _, _)| *key == side)
        .map_or("grey", |(_, _, tone)| tone)
}

/// One contact on one matter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactCard {
    /// The Person behind the contact; `None` for an organization (an Entity, such as a court).
    pub person_id: Option<Uuid>,
    pub name: String,
    /// Their role on this matter: "Client", "Opposing counsel", "Court clerk", …
    pub role: String,
    /// One of the keys in [`SIDES`].
    pub side: String,
    /// The number in E.164, for the Call link.
    pub phone: Option<String>,
    pub email: Option<String>,
    /// `phone`, `text` or `email`, when recorded.
    pub prefers: Option<String>,
    /// The client DRI.
    pub primary: bool,
    /// The matter's code.
    pub matter: String,
}

/// A North American number as `(702) 555-0100`; anything else as stored.
pub(crate) fn display_phone(e164: &str) -> String {
    let digits = e164.strip_prefix("+1").unwrap_or_default();
    if digits.len() == 10 && digits.bytes().all(|b| b.is_ascii_digit()) {
        format!("({}) {}-{}", &digits[..3], &digits[3..6], &digits[6..])
    } else {
        e164.to_string()
    }
}

/// The matter's client-side participants as `(person, role, side, primary)`, and its referenced organizations as
/// `(entity, role, side)`; referenced people join the first list.
#[cfg(feature = "server")]
#[allow(clippy::type_complexity)]
async fn matter_parties(
    db: &store::application_store::ApplicationStore,
    project_id: Uuid,
) -> Result<
    (
        Vec<(Uuid, String, &'static str, bool)>,
        Vec<(Uuid, String, &'static str)>,
    ),
    ServerFnError,
> {
    use crate::lawyer_project_detail::server_error;
    use store::relationships::Endpoint;
    let mut people: Vec<(Uuid, String, &'static str, bool)> = Vec::new();
    let mut entities: Vec<(Uuid, String, &'static str)> = Vec::new();
    for p in store::projects::participations_for_project(db, project_id)
        .await
        .map_err(server_error)?
    {
        if store::projects::PARTICIPATION_CLIENT_SIDE.contains(&p.participation.as_str()) {
            people.push((p.person_id, "Client".into(), "client", p.is_client_dri));
        }
    }
    for r in store::project_references::for_project(db, project_id)
        .await
        .map_err(server_error)?
    {
        let role = store::project_references::reason_label(&r.reason).to_string();
        let side = store::project_references::reason_side(&r.reason).key();
        match r.party.kind {
            Endpoint::Person => people.push((r.party.id, role, side, false)),
            Endpoint::Entity => entities.push((r.party.id, role, side)),
        }
    }
    Ok((people, entities))
}

/// The matter's contacts: its client, then every reference, sorted by side and then name.
///
/// # Errors
///
/// When a store read fails.
#[cfg(feature = "server")]
pub(crate) async fn matter_contacts(
    db: &store::application_store::ApplicationStore,
    project_id: Uuid,
    code: &str,
) -> Result<Vec<ContactCard>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use std::collections::BTreeMap;

    let (people, entities) = matter_parties(db, project_id).await?;
    let person_ids: Vec<Uuid> = people.iter().map(|(id, ..)| *id).collect();
    let found: BTreeMap<Uuid, store::persons::Person> =
        store::persons::find_by_ids(db, &person_ids)
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|p| (p.id, p))
            .collect();
    let prefers = match store::postgres::PostgresDb::application().await {
        Ok(pg) => store::contact_preferences::for_people(&pg, &person_ids)
            .await
            .map_err(server_error)?,
        Err(_) => std::collections::HashMap::new(),
    };
    let mut phones = BTreeMap::new();
    for id in found.keys() {
        let list = store::person_phones::list_phones(db, *id)
            .await
            .map_err(server_error)?;
        if let Some(first) = list.into_iter().next() {
            phones.insert(*id, first.e164);
        }
    }
    let mut out: Vec<ContactCard> = people
        .into_iter()
        .filter_map(|(id, role, side, primary)| {
            let person = found.get(&id)?;
            Some(ContactCard {
                person_id: Some(id),
                name: person.name.clone(),
                role,
                side: side.into(),
                phone: phones
                    .get(&id)
                    .cloned()
                    .or_else(|| person.phone.clone().filter(|p| !p.is_empty())),
                email: Some(person.email.clone()).filter(|e| !e.is_empty()),
                prefers: prefers.get(&id).cloned(),
                primary,
                matter: code.into(),
            })
        })
        .collect();
    let entity_ids: Vec<Uuid> = entities.iter().map(|(id, ..)| *id).collect();
    let names: BTreeMap<Uuid, store::entities::Entity> =
        store::entities::find_by_ids(db, &entity_ids)
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|e| (e.id, e))
            .collect();
    out.extend(entities.into_iter().filter_map(|(id, role, side)| {
        let entity = names.get(&id)?;
        Some(ContactCard {
            name: entity.name.clone(),
            role,
            side: side.into(),
            phone: entity.phone.clone().filter(|p| !p.is_empty()),
            matter: code.into(),
            ..ContactCard::default()
        })
    }));
    let rank = |side: &str| {
        SIDES
            .iter()
            .position(|(k, ..)| *k == side)
            .unwrap_or(SIDES.len())
    };
    out.sort_by(|a, b| {
        (rank(&a.side), !a.primary, a.name.to_lowercase(), &a.role).cmp(&(
            rank(&b.side),
            !b.primary,
            b.name.to_lowercase(),
            &b.role,
        ))
    });
    out.dedup_by(|a, b| a.person_id.is_some() && a.person_id == b.person_id && a.role == b.role);
    Ok(out)
}

/// The prototype's contact card: who they are, how to reach them, and Call, Email and (on the matter tab) Edit.
pub(crate) fn card(contact: &ContactCard, edit: Option<&str>) -> Element {
    // The first letters of the first two words, letters only, as the prototype does: "Dana Doe (sample)" is "DD".
    let letters: String = contact
        .name
        .chars()
        .filter(|c| c.is_alphabetic() || c.is_whitespace())
        .collect();
    let avatar: String = letters
        .split_whitespace()
        .take(2)
        .filter_map(|w| w.chars().next())
        .flat_map(char::to_uppercase)
        .collect();
    rsx! {
        div { class: "ct-card",
            div { class: "ct-top",
                span { class: "ct-av {contact.side}", "aria-hidden": "true", "{avatar}" }
                div { class: "ct-id",
                    match contact.person_id {
                        Some(id) => rsx! { a { href: "/app/contacts/{id}", b { "{contact.name}" } } },
                        None => rsx! { b { "{contact.name}" } },
                    }
                    span { "{contact.role}" }
                }
                if contact.primary { span { class: "tag green", "Primary" } }
            }
            div { class: "ct-lines",
                span { em { "Phone" } match &contact.phone { Some(p) => rsx! { "{display_phone(p)}" }, None => rsx! { "—" } } }
                span { em { "Email" } match &contact.email { Some(e) => rsx! { "{e}" }, None => rsx! { "—" } } }
                span { em { "Prefers" } match &contact.prefers { Some(m) => rsx! { "{method_label(m)}" }, None => rsx! { "—" } } }
            }
            div { class: "ct-actions",
                if let Some(phone) = &contact.phone { a { class: "btn sm", href: "tel:{phone}", "Call" } }
                if let Some(email) = &contact.email { a { class: "btn sm", href: "mailto:{email}", "Email" } }
                if let (Some(csrf), Some(id)) = (edit, contact.person_id) {
                    details { class: "ct-edit",
                        summary { class: "btn sm ghost", "Edit" }
                        form { class: "stack", method: "post", action: "/app/projects/{contact.matter}/contacts/{id}/edit",
                            style: "gap:8px;margin-top:10px",
                            input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                            label { class: "form-row", span { "Phone" }
                                input { class: "field", name: "phone", r#type: "tel", value: contact.phone.as_deref().map(display_phone).unwrap_or_default() }
                            }
                            label { class: "form-row", span { "Prefers" } {prefers_select(contact.prefers.as_deref())} }
                            div { button { class: "btn sm primary", "Save" } }
                        }
                    }
                }
            }
        }
    }
}

fn prefers_select(current: Option<&str>) -> Element {
    rsx! {
        select { class: "field", name: "prefers",
            option { value: "", selected: current.is_none(), "No preference" }
            for (key, label) in METHODS {
                option { value: "{key}", selected: current == Some(key), "{label}" }
            }
        }
    }
}

/// What a matter's Contacts tab needs beyond its contacts: the reasons its Add form offers, as `(value, label)`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatterContacts {
    pub contacts: Vec<ContactCard>,
    pub reasons: Vec<(String, String)>,
}

#[cfg(feature = "server")]
pub(crate) async fn matter_tab_data(
    db: &store::application_store::ApplicationStore,
    project_id: Uuid,
    code: &str,
) -> Result<MatterContacts, ServerFnError> {
    Ok(MatterContacts {
        contacts: matter_contacts(db, project_id, code).await?,
        reasons: store::project_references::CONTACT_FORM_REASONS
            .iter()
            .map(|r| {
                (
                    (*r).to_string(),
                    store::project_references::reason_label(r).to_string(),
                )
            })
            .collect(),
    })
}

/// A matter's Contacts tab (`PAGES['matter/contacts']`): Add contact, then the contacts grouped by side.
/// A refused write's `?error=` shows in the matter page's own banner above the tab.
pub(crate) fn matter_tab(code: &str, csrf: &str, data: &MatterContacts) -> Element {
    rsx! {
        div { class: "filters",
            span { class: "grow small muted", "Everyone tied to this matter, with how to reach them. Also listed on the firm’s Contacts page under this matter." }
            details { class: "ct-add",
                summary { class: "btn primary", {ic("plus")} "Add contact" }
                form { class: "card card-body stack ct-add-form", method: "post", action: "/app/projects/{code}/contacts/add",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    label { class: "form-row", span { "Name" } input { class: "field", name: "name", required: true } }
                    label { class: "form-row", span { "Role on this matter" }
                        select { class: "field", name: "reason", required: true,
                            for (value, label) in &data.reasons { option { value: "{value}", "{label}" } }
                        }
                    }
                    {crate::components::Field::email("Email", "email", "").required().render()}
                    label { class: "form-row", span { "Phone" } input { class: "field", r#type: "tel", name: "phone" } }
                    label { class: "form-row", span { "Prefers" } {prefers_select(None)} }
                    p { class: "small muted", style: "margin:0", "Saved as a Person referenced on {code}: it shows here and on the Contacts page, and grants nothing on the matter." }
                    div { button { class: "btn primary", "Add contact" } }
                }
            }
        }
        if data.contacts.is_empty() {
            div { class: "card", div { class: "empty", "No contacts on this matter yet." } }
        }
        for (key, label, _) in SIDES {
            {side_group(key, label, &data.contacts, csrf)}
        }
        div { class: "callout", style: "margin-top:14px",
            "Navigator keeps these as People and Entities on the matter. The firm’s own people are on Participants."
        }
    }
}

fn side_group(key: &str, label: &str, contacts: &[ContactCard], csrf: &str) -> Element {
    let list: Vec<&ContactCard> = contacts.iter().filter(|c| c.side == key).collect();
    if list.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "ct-group",
            div { class: "label ct-glabel", "{label} " span { "{list.len()}" } }
            div { class: "ct-grid", for c in list { {card(c, Some(csrf))} } }
        }
    }
}

/// One matter's section on the Contacts page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct MatterSection {
    code: String,
    name: String,
    contacts: Vec<ContactCard>,
}

/// The firm's Contacts page.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ContactsPage {
    shell: crate::inbox::InboxShell,
    role: crate::people::ViewerRole,
    logo: Option<crate::components::AppLogo>,
    firm: Option<Uuid>,
    /// `matter` or `all`.
    view: String,
    term: String,
    project: Option<String>,
    sections: Vec<MatterSection>,
    /// Contacts and matters before the search narrows them.
    total: usize,
    matters: usize,
}

#[server]
pub async fn load_contacts_page() -> Result<ContactsPage, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(load_contacts_page_data())).await
}

#[cfg(feature = "server")]
async fn load_contacts_page_data() -> Result<ContactsPage, ServerFnError> {
    use dioxus_fullstack_core::FullstackContext;
    #[derive(Deserialize)]
    struct Filter {
        project: Option<String>,
        term: Option<String>,
        view: Option<String>,
    }
    let db = consume_context::<store::application_store::ApplicationStore>();
    let scope = crate::workspace_agenda::project_scope(&db).await?;
    let axum::extract::Query(filter) =
        FullstackContext::extract::<axum::extract::Query<Filter>, _>().await?;
    let term = filter.term.unwrap_or_default().trim().to_string();
    let needle = term.to_lowercase();
    let mut sections = Vec::new();
    let (mut total, mut matters) = (0, 0);
    let mut projects: Vec<_> = scope
        .projects
        .iter()
        .filter(|p| p.status != "closed")
        .filter(|p| filter.project.as_ref().is_none_or(|code| code == &p.code))
        .collect();
    projects.sort_by(|a, b| (&a.name, &a.code).cmp(&(&b.name, &b.code)));
    for project in projects {
        let all = matter_contacts(&db, project.id, &project.code).await?;
        total += all.len();
        matters += 1;
        let contacts: Vec<ContactCard> = all
            .into_iter()
            .filter(|c| {
                needle.is_empty()
                    || [
                        Some(c.name.as_str()),
                        Some(c.role.as_str()),
                        c.email.as_deref(),
                        c.phone.as_deref(),
                        Some(project.code.as_str()),
                        Some(project.name.as_str()),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|s| s.to_lowercase().contains(&needle))
                    || c.phone
                        .as_deref()
                        .is_some_and(|p| display_phone(p).contains(&needle))
            })
            .collect();
        if !contacts.is_empty() {
            sections.push(MatterSection {
                code: project.code.clone(),
                name: project.name.clone(),
                contacts,
            });
        }
    }
    Ok(ContactsPage {
        shell: crate::inbox::inbox_shell(scope.role).await,
        role: scope.role,
        logo: crate::app_chrome::app_logo_from_context().await,
        firm: scope.firm,
        view: if filter.view.as_deref() == Some("all") {
            "all".into()
        } else {
            "matter".into()
        },
        term,
        project: filter.project,
        sections,
        total,
        matters,
    })
}

use crate::people::encode;

/// The page's address for a view, keeping the search, the matter and the Firm.
fn page_href(page: &ContactsPage, view: &str) -> String {
    let mut query = vec![format!("view={view}")];
    if !page.term.is_empty() {
        query.push(format!("term={}", encode(&page.term)));
    }
    if let Some(code) = &page.project {
        query.push(format!("project={code}"));
    }
    if let Some(firm) = page.firm {
        query.push(format!("firm={firm}"));
    }
    format!("{CONTACTS}?{}", query.join("&"))
}

pub(crate) fn contacts_body(page: &ContactsPage) -> Element {
    let by_matter = page.view != "all";
    rsx! {
        div { class: "page-head",
            div {
                h1 { "Contacts" }
                p { "Everyone tied to the firm’s matters, organized by matter: clients, the other side, courts and everyone else." }
            }
            div { class: "actions",
                div { class: "seg",
                    a { class: if by_matter { "on" } else { "" }, href: "{page_href(page, \"matter\")}", "By matter" }
                    a { class: if by_matter { "" } else { "on" }, href: "{page_href(page, \"all\")}", "All contacts" }
                }
            }
        }
        form { class: "filters", method: "get", action: CONTACTS, role: "search",
            input { r#type: "hidden", name: "view", value: "{page.view}" }
            if let Some(code) = &page.project { input { r#type: "hidden", name: "project", value: "{code}" } }
            if let Some(firm) = page.firm { input { r#type: "hidden", name: "firm", value: "{firm}" } }
            input { class: "field search-in", r#type: "search", name: "term", value: "{page.term}",
                placeholder: "Search name, role, phone or email", "aria-label": "Search contacts" }
            span { class: "grow" }
            span { class: "small muted", "{page.total} contacts across {page.matters} matters" }
        }
        if page.sections.is_empty() {
            div { class: "card", div { class: "empty",
                if page.term.is_empty() { "No contacts on your matters yet." } else { "No contacts match." }
            } }
        } else if by_matter {
            for (index, section) in page.sections.iter().enumerate() {
                details { class: "card ct-matter", open: index < 3 || !page.term.is_empty() || page.project.is_some(),
                    summary { class: "ct-mhead",
                        span { class: "dt-chev", {ic("right")} }
                        b { "{section.name}" }
                        span { class: "code", "{section.code}" }
                        span { class: "dt-n", "{section.contacts.len()}" }
                        span { class: "grow" }
                        a { class: "link", href: "/app/projects/{section.code}/contacts", "Open in matter" }
                    }
                    div { class: "ct-grid", style: "padding:0 16px 16px",
                        for c in &section.contacts { {card(c, None)} }
                    }
                }
            }
        } else {
            {all_table(page)}
        }
    }
}

fn all_table(page: &ContactsPage) -> Element {
    let mut rows: Vec<&ContactCard> = page
        .sections
        .iter()
        .flat_map(|s| s.contacts.iter())
        .collect();
    rows.sort_by(|a, b| {
        (a.name.to_lowercase(), &a.matter).cmp(&(b.name.to_lowercase(), &b.matter))
    });
    rows.dedup_by(|a, b| {
        a.person_id.is_some() && a.person_id == b.person_id && a.matter == b.matter
    });
    rsx! {
        div { class: "card table-wrap",
            table { class: "table",
                thead { tr { th { "Name" } th { "Role" } th { "Matter" } th { class: "hide-sm", "Phone" } th { class: "hide-sm", "Email" } } }
                tbody {
                    for c in rows {
                        tr { style: "cursor:default",
                            td { match c.person_id {
                                Some(id) => rsx! { a { href: "/app/contacts/{id}", b { "{c.name}" } } },
                                None => rsx! { b { "{c.name}" } },
                            } }
                            td { span { class: "tag {tone(&c.side)}", "{c.role}" } }
                            td { a { class: "code", href: "/app/projects/{c.matter}/contacts", "{c.matter}" } }
                            td { class: "hide-sm", style: "white-space:nowrap", match &c.phone { Some(p) => rsx! { "{display_phone(p)}" }, None => rsx! { "—" } } }
                            td { class: "hide-sm", match &c.email { Some(e) => rsx! { "{e}" }, None => rsx! { "—" } } }
                        }
                    }
                }
            }
        }
    }
}

#[component]
pub fn Contacts() -> Element {
    let result = use_server_future(load_contacts_page)?;
    let result = result.read();
    let Some(Ok(page)) = result.as_ref() else {
        return rsx! { main { h1 { "Contacts" } p { role: "alert", "Contacts could not be loaded." } } };
    };
    rsx! {
        document::Title { "Contacts · Navigator" }
        crate::redesign::Shell {
            destinations: page.shell.counts.destinations(page.role, page.firm, true),
            active: "Contacts",
            logo: page.logo.clone(),
            person: page.shell.person.clone(),
            firms: crate::redesign::ShellFirms { firms: page.shell.firms.clone(), selected: page.firm, path: CONTACTS.into() },
            alerts: page.shell.counts.overdue(),
            {contacts_body(page)}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contact(name: &str, side: &str, role: &str) -> ContactCard {
        ContactCard {
            person_id: Some(Uuid::nil()),
            name: name.into(),
            role: role.into(),
            side: side.into(),
            phone: Some("+17025550142".into()),
            email: Some("dana@example.com".into()),
            prefers: Some("text".into()),
            primary: false,
            matter: "sample-litigation".into(),
        }
    }

    #[test]
    fn a_north_american_number_reads_as_one() {
        assert_eq!(display_phone("+17025550142"), "(702) 555-0142");
        assert_eq!(display_phone("+33123456789"), "+33123456789");
    }

    #[test]
    fn the_matter_tab_groups_by_side_and_posts_to_the_matters_own_forms() {
        let data = MatterContacts {
            contacts: vec![
                contact("Casey Client", "client", "Client"),
                contact("Dana Doe", "other-side", "Opposing counsel"),
            ],
            reasons: vec![("opposing_counsel".into(), "Opposing counsel".into())],
        };
        let html = dioxus_ssr::render_element(matter_tab("sample-litigation", "tok", &data));
        let client = html.find("Client side").unwrap();
        let other = html.find("Other side").unwrap();
        assert!(client < other, "{html}");
        assert!(
            !html.contains(">Court<"),
            "an empty side is left out: {html}"
        );
        assert!(
            html.contains(r#"action="/app/projects/sample-litigation/contacts/add""#),
            "{html}"
        );
        assert!(html.contains("/app/projects/sample-litigation/contacts/00000000-0000-0000-0000-000000000000/edit"), "{html}");
        assert!(
            html.contains("(702) 555-0142") && html.contains("Text"),
            "{html}"
        );
        assert!(html.contains(r#"href="tel:+17025550142""#), "{html}");
    }

    fn page(view: &str, term: &str, sections: Vec<MatterSection>) -> ContactsPage {
        ContactsPage {
            shell: crate::inbox::InboxShell::default(),
            role: crate::people::ViewerRole::Lawyer,
            logo: None,
            firm: Some(Uuid::nil()),
            view: view.into(),
            term: term.into(),
            project: Some("sample-litigation".into()),
            total: sections.iter().map(|s| s.contacts.len()).sum(),
            matters: sections.len(),
            sections,
        }
    }

    /// The firm's Contacts page lists each matter's contacts, or one table of
    /// everyone with a person listed once per matter, and says when there is no one.
    #[test]
    fn the_contacts_page_lists_by_matter_or_as_one_table() {
        let court = ContactCard {
            person_id: None,
            name: "Eighth District Court".into(),
            role: "Court".into(),
            side: "court".into(),
            matter: "sample-litigation".into(),
            ..ContactCard::default()
        };
        let sections = vec![MatterSection {
            code: "sample-litigation".into(),
            name: "Cruller v. Prine".into(),
            contacts: vec![
                contact("Dana Doe", "other-side", "Opposing counsel"),
                contact("dana doe", "other-side", "Opposing counsel"),
                court,
            ],
        }];
        let by_matter =
            dioxus_ssr::render_element(contacts_body(&page("matter", "", sections.clone())));
        assert!(by_matter.contains("Cruller v. Prine"), "{by_matter}");
        assert!(
            by_matter.contains(r#"href="/app/projects/sample-litigation/contacts""#),
            "{by_matter}"
        );
        assert!(
            by_matter.contains("3 contacts across 1 matters"),
            "{by_matter}"
        );
        assert!(
            by_matter.contains("/app/contacts?view=all&#38;project=sample-litigation&#38;firm=00000000-0000-0000-0000-000000000000"),
            "{by_matter}"
        );

        let all = dioxus_ssr::render_element(contacts_body(&page("all", "dana", sections)));
        assert_eq!(
            all.matches(r#"href="/app/contacts/00000000-0000-0000-0000-000000000000""#)
                .count(),
            1,
            "{all}"
        );
        assert!(all.contains("<b>Eighth District Court</b>"), "{all}");
        assert!(all.contains("(702) 555-0142") && all.contains("—"), "{all}");
        assert!(all.contains("term=dana"), "{all}");

        let none = dioxus_ssr::render_element(contacts_body(&page("matter", "", Vec::new())));
        assert!(none.contains("No contacts on your matters yet."), "{none}");
        let unmatched = dioxus_ssr::render_element(contacts_body(&page("all", "zed", Vec::new())));
        assert!(unmatched.contains("No contacts match."), "{unmatched}");
    }
}
