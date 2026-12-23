//! The matter's collaboration resources — the places work on a Project
//! actually happens, rendered as one panel on the matter page.
//!
//! Every matter travels with a private Slack channel, a private Notion page,
//! a private Google Drive folder, and a shared Google Calendar the firm side
//! works from. Three more are optional and shared with the client: a Slack
//! channel, a Notion page, and a booking link for scheduling time with the
//! firm. Links a lawyer would otherwise keep in a bookmark folder. The matter
//! page itself is the client's surface, so it links no separate Portal.
//!
//! # The audience split is the whole design
//!
//! Each resource is either **firm-only** or **shared**, and the name says
//! which. That is not decoration: the private Notion page holds firm work
//! product and the private Slack channel holds lawyer-only chatter, so a client
//! who could see either would be reading the other side of their own matter.
//!
//! [`visible_resources`] is therefore the one place the split is applied, and
//! it filters by *audience*, never by "is the reader privileged". A firm-only
//! resource is dropped from the list a client is rendered from — it is not
//! rendered-then-hidden, and it is not disclosed as a withheld slot. A client
//! cannot tell a matter with no shared Notion page from one whose firm keeps
//! private notes, which is the same toggle-blindness the module ledger gets by
//! construction.
//!
//! # Who may configure them
//!
//! Reading is [`ViewerRole::is_firm_tier`] for the private half and everyone
//! for the shared half. *Writing* is [`ViewerRole::is_lawyer_tier`] — the three
//! tiers that may act on a matter. A clerk is a firm tier, so a clerk reads all
//! five and edits none, which is what makes the clerk surface read-only here for
//! the same reason it is read-only everywhere else.
//!
//! The panel renders no edit inputs of its own; configuring a resource is the
//! existing matter edit form (`/app/projects/{code}/edit`), so there is one
//! write path and one command boundary rather than a second inline one.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::resource_mark::{ResourceMark, ResourceMarkGlyph};
use crate::people::ViewerRole;

/// The host that serves a Drive folder, so the one derivation lives in one
/// place.
const DRIVE_FOLDER_PREFIX: &str = "https://drive.google.com/drive/folders/";

/// Opens a calendar by id in Google Calendar, adding it to the reader's list
/// when they have been shared it.
const CALENDAR_PREFIX: &str = "https://calendar.google.com/calendar/r?cid=";
const SLACK_CHANNEL_PREFIX: &str = "https://slack.com/archives/";

/// Who a resource may be shown to.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Audience {
    /// The firm only — every tier except `Client`.
    Firm,
    /// Everyone who can see the matter, the client included.
    Shared,
}

/// One of the resources a matter carries.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResourceKind {
    /// The lawyer-only Slack channel.
    PrivateSlackChannel,
    /// The firm-only Notion page — internal write-up and working notes.
    PrivateNotionPage,
    /// The matter's folder in the firm's shared drive.
    PrivateDriveFolder,
    /// Verified client intake coordinate, displayed only on the firm workbench.
    ClientSubmissionsFolder,
    /// The Slack channel shared with the client, if the matter has one.
    SharedSlackChannel,
    /// The Notion page shared with the client, if the matter has one.
    SharedNotionPage,
    /// The matter's shared Google Calendar. Firm-only: it is shared with the
    /// firm-side participants, never with the client.
    ProjectCalendar,
    /// Where the client books time with the firm, if a lawyer has made an
    /// appointment schedule on the Project calendar.
    BookingLink,
}

impl ResourceKind {
    /// Every resource, in render order: the firm's five, then the shared
    /// three. Declaration order *is* render order so the panel does not
    /// interleave audiences — a reader scanning it sees one block they may
    /// speak freely in and one block the client can read too.
    pub const ALL: &'static [ResourceKind] = &[
        ResourceKind::PrivateSlackChannel,
        ResourceKind::PrivateNotionPage,
        ResourceKind::PrivateDriveFolder,
        ResourceKind::ClientSubmissionsFolder,
        ResourceKind::ProjectCalendar,
        ResourceKind::SharedSlackChannel,
        ResourceKind::SharedNotionPage,
        ResourceKind::BookingLink,
    ];

    /// Stable identifier, emitted as `data-resource` so a test names a row
    /// rather than matching its copy.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::PrivateSlackChannel => "private-slack-channel",
            Self::PrivateNotionPage => "private-notion-page",
            Self::PrivateDriveFolder => "private-drive-folder",
            Self::ClientSubmissionsFolder => "client-submissions-folder",
            Self::SharedSlackChannel => "shared-slack-channel",
            Self::SharedNotionPage => "shared-notion-page",
            Self::ProjectCalendar => "project-calendar",
            Self::BookingLink => "booking-link",
        }
    }

    /// The row's link text.
    ///
    /// Each label says the audience out loud — "Private Slack channel", not
    /// "Slack" — because the label is the only thing standing between a lawyer
    /// and pasting client-visible material into the firm-only page, or the
    /// reverse. The vendor mark beside it names the service, so the label
    /// spends its words on the half the mark cannot show.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PrivateSlackChannel => "Private Slack channel",
            Self::PrivateNotionPage => "Private Notion page",
            Self::PrivateDriveFolder => "Private Google Drive",
            Self::ClientSubmissionsFolder => "Client Submissions",
            Self::SharedSlackChannel => "Shared Slack channel",
            Self::SharedNotionPage => "Shared Notion page",
            Self::ProjectCalendar => "Project Google Calendar",
            Self::BookingLink => "Book a time",
        }
    }

    /// Who may be shown this resource.
    #[must_use]
    pub const fn audience(self) -> Audience {
        match self {
            Self::PrivateSlackChannel
            | Self::PrivateNotionPage
            | Self::ClientSubmissionsFolder
            | Self::PrivateDriveFolder
            | Self::ProjectCalendar => Audience::Firm,
            Self::SharedSlackChannel | Self::SharedNotionPage | Self::BookingLink => {
                Audience::Shared
            }
        }
    }

    /// The mark that opens the row.
    #[must_use]
    pub const fn mark(self) -> ResourceMark {
        match self {
            Self::PrivateSlackChannel | Self::SharedSlackChannel => ResourceMark::Slack,
            Self::PrivateNotionPage | Self::SharedNotionPage => ResourceMark::Notion,
            Self::PrivateDriveFolder | Self::ClientSubmissionsFolder => ResourceMark::GoogleDrive,
            Self::ProjectCalendar | Self::BookingLink => ResourceMark::Calendar,
        }
    }

    /// Whether a reader of `role` may be shown this resource at all.
    #[must_use]
    pub fn visible_to(self, role: ViewerRole) -> bool {
        if matches!(
            self,
            Self::PrivateDriveFolder | Self::ClientSubmissionsFolder
        ) && !role.is_lawyer_tier()
        {
            return false;
        }
        match self.audience() {
            Audience::Firm => role.is_firm_tier(),
            Audience::Shared => true,
        }
    }
}

/// The stored values a matter's resources are built from, exactly as the
/// `project` row holds them.
///
/// Server-side input to [`visible_resources`]; it never crosses to the client
/// build, because a firm-only URL a client may not see must not be serialised
/// into a page that client is served.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectResourceLinks {
    pub private_slack_channel_url: Option<String>,
    pub private_slack_channel_id: Option<String>,
    pub private_notion_page_url: Option<String>,
    /// The Drive **folder id**, not a URL — the browser address is derived from
    /// it, because the id is the folder's actual coordinate and the address is
    /// a fixed prefix over it. Nothing is guessed here.
    pub drive_folder_id: Option<String>,
    pub client_submissions_folder_id: Option<String>,
    pub shared_slack_channel_url: Option<String>,
    pub shared_notion_page_url: Option<String>,
    /// The calendar **id**, like the Drive folder id: the address is derived.
    pub calendar_id: Option<String>,
    pub booking_url: Option<String>,
}

/// The resource integrations enabled for the Project's owning Firm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FirmIntegrations {
    pub drive: bool,
    pub calendar: bool,
    pub collaboration: CollaborationIntegrations,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollaborationIntegrations {
    pub slack: bool,
    pub notion: bool,
}

impl ProjectResourceLinks {
    /// Hide coordinates for providers the owning Firm has disconnected.
    #[must_use]
    pub fn for_firm(mut self, firm: FirmIntegrations) -> Self {
        if !firm.collaboration.slack {
            self.private_slack_channel_url = None;
            self.private_slack_channel_id = None;
            self.shared_slack_channel_url = None;
        }
        if !firm.collaboration.notion {
            self.private_notion_page_url = None;
            self.shared_notion_page_url = None;
        }
        if !firm.drive {
            self.drive_folder_id = None;
            self.client_submissions_folder_id = None;
        }
        if !firm.calendar {
            self.calendar_id = None;
            self.booking_url = None;
        }
        self
    }
}

/// One resource row, resolved to what the panel renders.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct ProjectResource {
    pub kind: ResourceKind,
    pub url: String,
}

/// The rendered panel — wasm-safe, and holding only rows this reader may see.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default, Debug)]
pub struct ProjectResourcesView {
    pub resources: Vec<ProjectResource>,
    /// `true` when this reader may change the configuration, which is the three
    /// lawyer tiers. Drives the "Configure" affordance only; the edit route runs
    /// its own gate.
    pub can_configure: bool,
    /// The matter code, for the configure link.
    pub project_code: String,
}

/// Resolve the resources a reader of `role` may see on this matter.
///
/// Two filters, in this order:
///
/// 1. **Audience.** A firm-only resource is not built at all for a client, so
///    its URL never reaches the rendered page — not in markup, not in a
///    hydration payload.
/// 2. **Configured.** A resource with no stored value is absent, never an empty
///    slot. An unset shared Notion page and a matter that has none look
///    identical, so a client cannot infer that something was withheld.
///
/// A blank stored string counts as unset: the command boundary clears a column
/// by writing blank, and a row whose `href` was `""` would render as a link to
/// the current page.
#[must_use]
pub fn visible_resources(links: &ProjectResourceLinks, role: ViewerRole) -> Vec<ProjectResource> {
    ResourceKind::ALL
        .iter()
        .copied()
        .filter(|kind| kind.visible_to(role))
        .filter_map(|kind| {
            let url = match kind {
                ResourceKind::PrivateSlackChannel => {
                    configured(links.private_slack_channel_id.as_ref())
                        .map(|id| format!("{SLACK_CHANNEL_PREFIX}{id}"))
                        .or_else(|| configured(links.private_slack_channel_url.as_ref()))
                }
                ResourceKind::PrivateNotionPage => {
                    configured(links.private_notion_page_url.as_ref())
                }
                ResourceKind::PrivateDriveFolder => configured(links.drive_folder_id.as_ref())
                    .map(|id| format!("{DRIVE_FOLDER_PREFIX}{id}")),
                ResourceKind::ClientSubmissionsFolder => {
                    configured(links.client_submissions_folder_id.as_ref())
                        .map(|id| format!("{DRIVE_FOLDER_PREFIX}{id}"))
                }
                ResourceKind::SharedSlackChannel => {
                    configured(links.shared_slack_channel_url.as_ref())
                }
                ResourceKind::SharedNotionPage => configured(links.shared_notion_page_url.as_ref()),
                ResourceKind::ProjectCalendar => configured(links.calendar_id.as_ref())
                    .map(|id| format!("{CALENDAR_PREFIX}{}", calendar_query_value(&id))),
                ResourceKind::BookingLink => configured(links.booking_url.as_ref()),
            }?;
            Some(ProjectResource { kind, url })
        })
        .collect()
}

/// Percent-encode a calendar id for the `cid` query value. Stored ids are
/// limited to letters, digits, and `._-+@`, so only `+` and `@` need it.
fn calendar_query_value(id: &str) -> String {
    id.replace('+', "%2B").replace('@', "%40")
}

/// A stored value that is actually set — `None` for absent *and* for blank.
fn configured(value: Option<&String>) -> Option<String> {
    value
        .map(String::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// Connected services and their setup shortcuts, as entries of the matter header's More menu.
pub(crate) fn resource_actions(view: &ProjectResourcesView, repository: Option<&str>) -> Element {
    let needs_drive_setup = view.can_configure
        && !view
            .resources
            .iter()
            .any(|resource| resource.kind == ResourceKind::PrivateDriveFolder);
    rsx! {
        for resource in &view.resources {
            a { key: "{resource.kind.name()}", class: "mi", href: "{resource.url}", "data-resource": resource.kind.name(),
                target: "_blank", rel: "noopener noreferrer",
                ResourceMarkGlyph { mark: resource.kind.mark(), class: "project-resources__mark".to_string() }
                "{resource.kind.label()}"
            }
        }
        if needs_drive_setup {
            a { class: "mi", href: "/app/projects/{view.project_code}/edit#private-drive-folder",
                ResourceMarkGlyph { mark: ResourceMark::GoogleDrive, class: "project-resources__mark".to_string() }
                "Configure private Google Drive folder"
            }
        }
        if let Some(href) = repository {
            a { class: "mi", href: "{href}", target: "_blank", rel: "noopener noreferrer",
                crate::components::resource_mark::GitRepositoryGlyph { class: "project-resources__mark".to_string() }
                "Source repository"
            }
        }
    }
}

/// The resources panel.
///
/// Renders nothing at all when the reader has no visible resources, rather than
/// an empty "Resources" heading — a client on a matter with no shared anything
/// should not be told there is a panel they are seeing none of.
#[component]
pub fn ProjectResourcesPanel(view: ProjectResourcesView) -> Element {
    if view.resources.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "lawyer-detail__section project-resources",
            h2 { "Resources" }
            ul { class: "project-resources__list",
                for resource in view.resources.iter() {
                    li {
                        key: "{resource.kind.name()}",
                        class: "project-resources__row",
                        "data-resource": resource.kind.name(),
                        a {
                            class: "project-resources__link",
                            href: "{resource.url}",
                            // Every resource is a third-party service, so it
                            // opens beside the matter rather than navigating
                            // away from it.
                            target: "_blank",
                            rel: "noopener noreferrer",
                            ResourceMarkGlyph {
                                mark: resource.kind.mark(),
                                class: "project-resources__mark".to_string(),
                            }
                            span { class: "project-resources__label", "{resource.kind.label()}" }
                        }
                    }
                }
            }
            if view.can_configure {
                p { class: "project-resources__configure",
                    a {
                        class: "nav-link",
                        href: "/app/projects/{view.project_code}/edit",
                        "Configure resources"
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        visible_resources, Audience, CollaborationIntegrations, FirmIntegrations,
        ProjectResourceLinks, ProjectResourcesPanel, ProjectResourcesView, ResourceKind,
    };
    use crate::people::ViewerRole;
    use dioxus::prelude::*;

    /// Every resource configured, so a filter that fails open is visible as a
    /// row that should not be there.
    fn every_link() -> ProjectResourceLinks {
        ProjectResourceLinks {
            client_submissions_folder_id: None,
            private_slack_channel_url: Some(
                "https://neonlaw.slack.com/archives/C0PRIVATE".to_string(),
            ),
            private_slack_channel_id: Some("C0PRIVATE".to_string()),
            private_notion_page_url: Some(
                "https://www.notion.so/neonlaw/Private-abc123".to_string(),
            ),
            drive_folder_id: Some("1QaBcD_2-efG".to_string()),
            shared_slack_channel_url: Some(
                "https://neonlaw.slack.com/archives/C0SHARED".to_string(),
            ),
            shared_notion_page_url: Some("https://www.notion.so/neonlaw/Shared-def456".to_string()),
            calendar_id: Some("c_firm0123@group.calendar.example.com".to_string()),
            booking_url: Some("https://calendar.app.google/BookShared".to_string()),
        }
    }

    fn names(role: ViewerRole) -> Vec<&'static str> {
        visible_resources(&every_link(), role)
            .into_iter()
            .map(|r| r.kind.name())
            .collect()
    }

    fn render(view: ProjectResourcesView) -> String {
        dioxus_ssr::render_element(rsx! { ProjectResourcesPanel { view } })
    }

    #[test]
    fn toolbar_opens_the_verified_working_folder_or_its_settings() {
        let mut view = ProjectResourcesView {
            project_code: "sample-litigation".into(),
            can_configure: true,
            ..Default::default()
        };
        let settings = "/app/projects/sample-litigation/edit#private-drive-folder";
        let toolbar = |view: &ProjectResourcesView| {
            dioxus_ssr::render_element(super::resource_actions(view, None))
        };
        let pending = toolbar(&view);
        assert!(pending.contains(settings));
        assert!(pending.contains(r#"data-resource-mark="google-drive""#));
        assert!(!pending.contains("drive.google.com"));

        view.resources = visible_resources(&every_link(), ViewerRole::Lawyer);
        let verified = toolbar(&view);
        assert!(verified.contains("https://drive.google.com/drive/folders/1QaBcD_2-efG"));
        assert_eq!(
            verified
                .matches(r#"data-resource-mark="google-drive""#)
                .count(),
            1
        );
        assert!(!verified.contains(settings));

        view.resources.clear();
        view.can_configure = false;
        assert!(!toolbar(&view).contains("google-drive"));
    }

    /// Lawyer tiers see the configured resources. Drive coordinates additionally
    /// require firm-side matter participation in the server read model.
    #[test]
    fn every_lawyer_tier_sees_configured_resources() {
        for role in [ViewerRole::Owner, ViewerRole::Admin, ViewerRole::Lawyer] {
            let rank = role.authority_rank();
            assert_eq!(
                names(role),
                [
                    "private-slack-channel",
                    "private-notion-page",
                    "private-drive-folder",
                    "project-calendar",
                    "shared-slack-channel",
                    "shared-notion-page",
                    "booking-link",
                ],
                "{rank:?} should see every resource",
            );
        }
    }

    /// **The confidentiality boundary.** A client sees the shared resources,
    /// the booking link among them, and none of the firm's — the private Notion page is firm work
    /// product and the private Slack channel is lawyer-only chatter.
    #[test]
    fn a_client_sees_only_the_shared_resources() {
        assert_eq!(
            names(ViewerRole::Client),
            ["shared-slack-channel", "shared-notion-page", "booking-link"]
        );
    }

    /// The stronger form of the same rule: no firm-only *URL* reaches a
    /// client's page, so the filter cannot be defeated by a render that leaks
    /// an href it decided not to label.
    #[test]
    fn no_firm_only_url_is_built_for_a_client() {
        let rendered = render(ProjectResourcesView {
            resources: visible_resources(&every_link(), ViewerRole::Client),
            can_configure: false,
            project_code: "sample-litigation".to_string(),
        });
        for firm_only in [
            "C0PRIVATE",
            "Private-abc123",
            "1QaBcD_2-efG",
            "drive.google.com",
            "c_firm0123",
            "calendar.google.com",
        ] {
            assert!(
                !rendered.contains(firm_only),
                "a client's page leaked `{firm_only}`: {rendered}"
            );
        }
        assert!(rendered.contains("C0SHARED"), "{rendered}");
        assert!(rendered.contains("BookShared"), "{rendered}");
    }

    /// An unset resource is absent, not an empty row — that is what keeps a
    /// client from inferring a withheld page.
    #[test]
    fn an_unset_resource_does_not_render_a_slot() {
        let resources = visible_resources(&ProjectResourceLinks::default(), ViewerRole::Lawyer);
        assert!(
            resources.is_empty(),
            "nothing is configured, so nothing renders: {resources:?}"
        );
    }

    /// A blank column is unset. Clearing a resource writes blank, and a row
    /// with an empty `href` would link to the page it is on.
    #[test]
    fn a_blank_value_counts_as_unset() {
        let links = ProjectResourceLinks {
            client_submissions_folder_id: None,
            private_notion_page_url: Some("   ".to_string()),
            ..ProjectResourceLinks::default()
        };
        let resources = visible_resources(&links, ViewerRole::Lawyer);
        assert!(
            !resources
                .iter()
                .any(|r| r.kind == ResourceKind::PrivateNotionPage),
            "a blank page is not a resource"
        );
    }

    /// The calendar address is derived from the stored id, encoded for the
    /// query string.
    #[test]
    fn the_calendar_row_is_derived_from_the_calendar_id() {
        let resource = visible_resources(&every_link(), ViewerRole::Lawyer)
            .into_iter()
            .find(|r| r.kind == ResourceKind::ProjectCalendar)
            .expect("calendar row");
        assert_eq!(
            resource.url,
            "https://calendar.google.com/calendar/r?cid=c_firm0123%40group.calendar.example.com"
        );
    }

    /// The Drive address is derived from the stored folder id, which is the
    /// folder's real coordinate.
    #[test]
    fn the_drive_row_is_derived_from_the_folder_id() {
        let resource = visible_resources(&every_link(), ViewerRole::Lawyer)
            .into_iter()
            .find(|r| r.kind == ResourceKind::PrivateDriveFolder)
            .expect("drive row");
        assert_eq!(
            resource.url,
            "https://drive.google.com/drive/folders/1QaBcD_2-efG"
        );
    }

    /// The retired Portal is never linked: no resource points under the old
    /// `/portal` mount, for any reader.
    #[test]
    fn no_resource_links_the_retired_portal() {
        for role in [ViewerRole::Lawyer, ViewerRole::Client] {
            for resource in visible_resources(&every_link(), role) {
                assert!(
                    !resource.url.contains("/portal"),
                    "{:?} links the retired Portal: {}",
                    resource.kind,
                    resource.url
                );
            }
        }
    }

    /// Reading and writing are different questions: a clerk reads every
    /// resource and configures none.
    #[test]
    fn only_the_lawyer_tiers_are_offered_the_configure_link() {
        for (role, offered) in [
            (ViewerRole::Owner, true),
            (ViewerRole::Admin, true),
            (ViewerRole::Lawyer, true),
            (ViewerRole::Clerk, false),
            (ViewerRole::Client, false),
        ] {
            let html = render(ProjectResourcesView {
                resources: visible_resources(&every_link(), role),
                can_configure: role.is_lawyer_tier(),
                project_code: "sample-litigation".to_string(),
            });
            let rank = role.authority_rank();
            assert_eq!(
                html.contains("Configure resources"),
                offered,
                "configure affordance wrong for rank {rank}",
            );
        }
    }

    /// No visible resources means no panel, rather than a heading over nothing.
    #[test]
    fn a_firm_with_drive_and_calendar_off_shows_neither() {
        let names = |firm| {
            visible_resources(&every_link().for_firm(firm), ViewerRole::Lawyer)
                .into_iter()
                .map(|resource| resource.kind)
                .collect::<Vec<_>>()
        };
        let all = names(FirmIntegrations {
            drive: true,
            calendar: true,
            collaboration: CollaborationIntegrations {
                slack: true,
                notion: true,
            },
        });
        let off = names(FirmIntegrations::default());
        for kind in [
            ResourceKind::PrivateSlackChannel,
            ResourceKind::PrivateNotionPage,
            ResourceKind::SharedSlackChannel,
            ResourceKind::SharedNotionPage,
            ResourceKind::PrivateDriveFolder,
            ResourceKind::ProjectCalendar,
            ResourceKind::BookingLink,
        ] {
            assert!(all.contains(&kind), "{kind:?}");
            assert!(!off.contains(&kind), "{kind:?}");
        }
        for role in [ViewerRole::Lawyer, ViewerRole::Clerk, ViewerRole::Client] {
            let resources =
                visible_resources(&every_link().for_firm(FirmIntegrations::default()), role);
            assert!(resources.iter().all(|resource| !matches!(
                resource.kind,
                ResourceKind::PrivateSlackChannel
                    | ResourceKind::SharedSlackChannel
                    | ResourceKind::PrivateNotionPage
                    | ResourceKind::SharedNotionPage
            )));
        }
    }

    #[test]
    fn an_empty_panel_renders_nothing() {
        let html = render(ProjectResourcesView::default());
        assert!(!html.contains("Resources"), "{html}");
    }

    /// The audience split is declared once and every kind is classified, so a
    /// new resource cannot be added without choosing a side.
    #[test]
    fn every_resource_declares_an_audience() {
        let firm = ResourceKind::ALL
            .iter()
            .filter(|k| k.audience() == Audience::Firm)
            .count();
        assert_eq!(firm, 5, "five firm-only resources");
        assert_eq!(ResourceKind::ALL.len(), 8);
        // The name each kind carries is unique, or `data-resource` could not
        // identify a row.
        let mut names: Vec<_> = ResourceKind::ALL.iter().map(|k| k.name()).collect();
        names.sort_unstable();
        let count = names.len();
        names.dedup();
        assert_eq!(names.len(), count, "resource names must be unique");
    }

    /// Every resource is a third-party link, so each opens beside the matter.
    #[test]
    fn every_resource_link_opens_in_a_new_tab() {
        let html = render(ProjectResourcesView {
            resources: visible_resources(&every_link(), ViewerRole::Lawyer),
            can_configure: true,
            project_code: "sample-litigation".to_string(),
        });
        assert!(html.contains(r#"rel="noopener noreferrer""#), "{html}");
        // Every vendor mark is present, which is how a reader tells the rows
        // apart at a glance.
        for mark in ["slack", "notion", "google-drive"] {
            assert!(
                html.contains(&format!(r#"data-resource-mark="{mark}""#)),
                "missing the {mark} mark: {html}"
            );
        }
        assert!(!html.contains(r#"data-resource-mark="portal""#), "{html}");
    }

    #[test]
    fn a_firm_side_reader_opens_the_matters_source_repository() {
        let view = ProjectResourcesView {
            project_code: "sample-litigation".into(),
            ..Default::default()
        };
        let html = dioxus_ssr::render_element(super::resource_actions(
            &view,
            Some("https://forge.example.com/firm/sample"),
        ));
        assert!(html.contains(r#"href="https://forge.example.com/firm/sample""#));
        assert!(html.contains("Source repository"));
        assert_eq!(
            ResourceKind::ClientSubmissionsFolder.label(),
            "Client Submissions"
        );
    }
}

/// Read the owning Firm’s settings. An unreadable setting counts as off.
#[cfg(feature = "server")]
pub async fn firm_integrations(firm_id: Option<uuid::Uuid>) -> FirmIntegrations {
    let Some(firm_id) = firm_id else {
        return FirmIntegrations::default();
    };
    let collaboration =
        store::project_collaboration::CollaborationConnections::for_firm(Some(firm_id)).await;
    FirmIntegrations {
        collaboration: CollaborationIntegrations {
            slack: collaboration.slack,
            notion: collaboration.notion,
        },
        drive: store::firms::google_drive(firm_id).await.unwrap_or(false),
        calendar: matches!(store::firms::calendar_owner(firm_id).await, Ok(Some(_))),
    }
}

/// Resolve only verified Drive coordinates after matter participation admission.
#[cfg(feature = "server")]
pub async fn verified_drive_links(
    application_store: &store::application_store::ApplicationStore,
    person_id: Option<uuid::Uuid>,
    role: ViewerRole,
    project_id: uuid::Uuid,
) -> (Option<String>, Option<String>) {
    use store::project_folders::{get_verified, ProjectFolderSlot};
    let store_role = match role {
        ViewerRole::Owner => store::persons::Role::Owner,
        ViewerRole::Admin => store::persons::Role::Admin,
        ViewerRole::Lawyer => store::persons::Role::Lawyer,
        ViewerRole::Clerk => store::persons::Role::Clerk,
        ViewerRole::Client => store::persons::Role::Client,
    };
    if !matches!(
        store::access::matter_lens(application_store, person_id, store_role, project_id).await,
        Ok(Some(store::access::ProjectLens::Lawyer))
    ) {
        return (None, None);
    }
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return (None, None);
    };
    let root = get_verified(&pg, project_id, ProjectFolderSlot::Root)
        .await
        .ok()
        .flatten();
    let intake = get_verified(&pg, project_id, ProjectFolderSlot::ClientSubmissions)
        .await
        .ok()
        .flatten();
    (
        root.map(|f| f.drive_folder_id),
        intake.map(|f| f.drive_folder_id),
    )
}

#[cfg(test)]
mod verified_resource_tests {
    use super::*;
    #[test]
    fn drive_links_are_never_built_for_client_or_clerk() {
        let links = ProjectResourceLinks {
            drive_folder_id: Some("root".into()),
            client_submissions_folder_id: Some("intake".into()),
            ..Default::default()
        };
        for role in [ViewerRole::Client, ViewerRole::Clerk] {
            assert!(visible_resources(&links, role).is_empty());
        }
        let shown = visible_resources(&links, ViewerRole::Lawyer);
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[1].kind, ResourceKind::ClientSubmissionsFolder);
    }

    /// A lawyer on the matter reads the verified root folder; a client on it reads none. A Firm with nothing
    /// connected, like no Firm at all, has every integration off.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn a_participating_lawyer_reads_only_verified_drive_folders() {
        use store::project_folders::{bind, mark_verified, ProjectFolderSlot};
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, uninitialized_store, with_postgres,
        };
        with_postgres(async {
            let db = uninitialized_store();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "resource-links").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Resources matter").await;
            store::projects::designate_dri(
                &db,
                matter.id,
                lawyer,
                store::projects::DriSide::Lawyer,
            )
            .await
            .unwrap();
            let read = |role: ViewerRole| verified_drive_links(&db, Some(lawyer), role, matter.id);
            assert_eq!(read(ViewerRole::Lawyer).await, (None, None));
            let root = "synthetic-root-folder-0001";
            bind(&pg, matter.id, ProjectFolderSlot::Root, root, None, None)
                .await
                .unwrap();
            assert_eq!(read(ViewerRole::Admin).await, (None, None));
            mark_verified(&pg, matter.id, ProjectFolderSlot::Root, root)
                .await
                .unwrap();
            for role in [ViewerRole::Owner, ViewerRole::Admin, ViewerRole::Lawyer] {
                assert_eq!(read(role).await, (Some(root.to_string()), None));
            }
            for role in [ViewerRole::Clerk, ViewerRole::Client] {
                assert_eq!(read(role).await, (None, None));
            }
            assert_eq!(firm_integrations(None).await, FirmIntegrations::default());
            assert_eq!(
                firm_integrations(Some(firm)).await,
                FirmIntegrations::default()
            );
        })
        .await;
    }
}
