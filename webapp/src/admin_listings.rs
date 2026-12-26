//! The migrated generic read-only admin listings (#641 Phase 3, admin cluster).
//!
//! Each page is a thin pair built on [`crate::admin_listing`]: a `#[server]`
//! function that gates, reads, and projects its rows, and a component that
//! renders the result through [`crate::admin_listing::render_resource`]. The
//! chrome, table, and loading/error states live once in `admin_listing`; only
//! the read and the projection are per-page.
//!
//! Server-only entity paths stay fully qualified inside the `#[server]` bodies
//! so the wasm client build (which stubs those bodies) carries no unused
//! `store`/`SeaORM` imports.

use dioxus::prelude::*;

use crate::admin_listing::{render_resource, AdminListingView};

/// The `?sort=` a sortable listing reads back to render its header direction.
#[derive(serde::Deserialize, Default)]
pub struct SortQuery {
    #[serde(default)]
    pub sort: Option<String>,
}

/// Read the validated `?sort=` for a sortable listing. The route's pre-handler
/// has already rejected an unadvertised key with a `400`, so whatever arrives
/// here is safe to order by.
#[cfg(feature = "server")]
async fn requested_sort() -> String {
    dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<SortQuery>, _>()
        .await
        .ok()
        .and_then(|axum::extract::Query(q)| q.sort)
        .unwrap_or_default()
}

/// Lawyer jurisdictions directory — every Jurisdiction (name + code) in code order, under a tree for each state that
/// holds narrower ones. Gate first, then read, then project.
#[server]
pub async fn list_jurisdictions() -> Result<AdminListingView, ServerFnError> {
    // Gate before touching the query, so a non-lawyer caller never
    // triggers it.
    let role = crate::admin_listing::require_lawyer().await?;

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let mut rows = store::jurisdictions::list_governing(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    rows.extend(
        store::jurisdictions::list_nested(&application_store)
            .await
            .map_err(|e| ServerFnError::new(e.to_string()))?,
    );
    rows.sort_by(|a, b| a.code.cmp(&b.code));
    let (trees, row_ids) = jurisdiction_trees(&rows);

    let mut view = crate::admin_listing::view(
        role,
        "Lawyer | Jurisdictions",
        "Jurisdictions",
        &["Name", "Code"],
        rows.into_iter().map(|j| vec![j.name, j.code]).collect(),
    )
    .await;
    (view.trees, view.row_ids) = (trees, row_ids);
    Ok(view)
}

/// A tree for each governing row that holds narrower ones, and the element id its nodes give each row.
#[cfg(feature = "server")]
fn jurisdiction_trees(
    rows: &[store::jurisdictions::Jurisdiction],
) -> (Vec<crate::admin_listing::ListingTree>, Vec<String>) {
    let by_id: std::collections::HashMap<_, _> = rows.iter().map(|row| (row.id, row)).collect();
    let mut row_ids = vec![String::new(); rows.len()];
    let mut trees = Vec::new();
    for root in rows.iter().filter(|row| row.governs()) {
        let inside: Vec<usize> = (0..rows.len())
            .filter(|&index| {
                let mut top = &rows[index];
                while let Some(parent) = top.parent_id.and_then(|id| by_id.get(&id)) {
                    top = parent;
                }
                top.id == root.id
            })
            .collect();
        if inside.len() < 2 {
            continue;
        }
        let prefix = root.code.to_ascii_lowercase();
        let nodes = inside
            .into_iter()
            .map(|index| {
                let row = &rows[index];
                let id = row.code.to_ascii_lowercase();
                row_ids[index] = format!("{prefix}-{id}");
                let parent = row.parent_id.and_then(|id| by_id.get(&id));
                crate::components::stage_graph::StageNode {
                    id,
                    title: row.name.clone(),
                    price: None,
                    cadence: None,
                    after: parent
                        .map(|parent| parent.code.to_ascii_lowercase())
                        .into_iter()
                        .collect(),
                }
            })
            .collect();
        trees.push(crate::admin_listing::ListingTree { prefix, nodes });
    }
    (trees, row_ids)
}

/// Lawyer jurisdictions directory component.
#[component]
pub fn LawyerJurisdictions() -> Element {
    let resource = use_server_future(list_jurisdictions)?;
    render_resource(&resource)
}

/// Lawyer git-repositories directory — the tracked repositories (remote hash +
/// last commit SHA). Gate first, then read, then project.
#[server]
pub async fn list_git_repositories() -> Result<AdminListingView, ServerFnError> {
    // Gate before touching the query, so a non-lawyer caller never
    // triggers it.
    let role = crate::admin_listing::require_lawyer().await?;

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let rows = store::git_repositories::list_all(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    Ok(crate::admin_listing::view(
        role,
        "Lawyer | Git repositories",
        "Git repositories",
        &["Remote hash", "Last commit SHA"],
        rows.into_iter()
            .map(|g| vec![g.remote_hash, g.last_commit_sha])
            .collect(),
    )
    .await)
}

/// Lawyer git-repositories directory component.
#[component]
pub fn LawyerGitRepositories() -> Element {
    let resource = use_server_future(list_git_repositories)?;
    render_resource(&resource)
}

/// Lawyer person-entity roles directory — the person↔entity role assignments
/// (person, entity, role).
///
/// **Firm-wide on purpose, for the whole lawyer tier including a lawyer on no
/// matters.** Do not scope this for consistency with `/app/lawyer/answers` and
/// `/app/lawyer/assets`. `entity_role` is one of the two edges
/// `store::conflicts::check_new_matter` traverses (`<->entity_role` and
/// `<->relationship`), and ABA Model Rule 1.10 imputes one lawyer's conflict to
/// the entire firm — a conflict that surfaces through a matter the checker is
/// not on is still the firm's conflict. Scoping these rows would narrow the
/// traversal to the checker's own caseload. Pinned by
/// `conflict_graph_listings_stay_firm_wide_for_an_unparticipating_lawyer`.
///
/// The ties live in the `entity_role` relation (ENG-120). Gate first, then
/// read, then project.
#[server]
pub async fn list_person_entity_roles() -> Result<AdminListingView, ServerFnError> {
    // Gate before touching the query, so a non-lawyer caller never
    // triggers it.
    let role = crate::admin_listing::require_lawyer().await?;

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let firms = crate::admin_listing::conflict_firms(&application_store, role).await?;
    let rows = store::entity_roles::for_firms(&firms)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    Ok(crate::admin_listing::view(
        role,
        "Lawyer | Person-entity roles",
        "Person-entity roles",
        &["Person", "Entity", "Role"],
        rows.into_iter()
            .map(|tie| {
                vec![
                    tie.person_id.to_string(),
                    tie.entity_id.to_string(),
                    tie.role,
                ]
            })
            .collect(),
    )
    .await)
}

/// Lawyer person-entity roles directory component.
#[component]
pub fn LawyerPersonEntityRoles() -> Element {
    let resource = use_server_future(list_person_entity_roles)?;
    render_resource(&resource)
}

/// Lawyer notations directory. Gate first, then read, then project.
#[server]
pub async fn list_notations() -> Result<AdminListingView, ServerFnError> {
    // Scoped to the caller's own matters (security review S12); Owner and
    // Admin read every row.
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let (role, scope) = crate::admin_listing::require_lawyer_in_matters(&application_store).await?;
    let mut rows = store::notations::list_all(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    scope.retain(&mut rows, |notation| Some(notation.project_id));

    Ok(crate::admin_listing::view(
        role,
        "Lawyer | Notations",
        "Notations",
        &["Template", "Person", "Entity", "State"],
        rows.into_iter()
            .map(|n| {
                vec![
                    n.template_id.to_string(),
                    n.person_id.to_string(),
                    n.entity_id.map_or("—".into(), |x| x.to_string()),
                    n.state,
                ]
            })
            .collect(),
    )
    .await)
}

/// Lawyer notations directory component.
#[component]
pub fn LawyerNotations() -> Element {
    let resource = use_server_future(list_notations)?;
    render_resource(&resource)
}

/// Lawyer answers directory — **matter content**, scoped to the caller's
/// participation ledger (ENG-303). A raw questionnaire answer is the client's
/// own words, so a lawyer reads only the matters they are on; Owner and Admin
/// read every row.
///
/// Gate first, then read, then scope, then project.
#[server]
pub async fn list_answers() -> Result<AdminListingView, ServerFnError> {
    // Resolve the handle first, because the gate needs it to read the
    // participation ledger — but the gate still runs before the listing's own
    // query, so a non-lawyer caller never triggers it.
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let (role, scope) = crate::admin_listing::require_lawyer_in_matters(&application_store).await?;

    let mut rows = store::answers::list_all(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    // `answer` carries no `project_id`. It reaches a matter only through
    // `notation_id → notation.project_id` — the hop `store::contract_reviews`
    // documents for the same reason. Resolve the caller's visible notations
    // once rather than per row; an answer whose `notation_id` is NONE has no
    // path to a matter at all and so fails closed.
    if let crate::admin_listing::MatterScope::Participating(visible) = &scope {
        let project_ids: Vec<uuid::Uuid> = visible.iter().copied().collect();
        let project_of_notation: std::collections::HashMap<uuid::Uuid, uuid::Uuid> =
            store::notations::list_by_projects(&application_store, &project_ids)
                .await
                .map_err(|e| ServerFnError::new(e.to_string()))?
                .into_iter()
                .map(|notation| (notation.id, notation.project_id))
                .collect();
        scope.retain(&mut rows, |answer| {
            answer
                .notation_id
                .and_then(|id| project_of_notation.get(&id).copied())
        });
    }

    Ok(crate::admin_listing::view(
        role,
        "Lawyer | Answers",
        "Answers",
        &["Question", "Person", "Value"],
        rows.into_iter()
            .map(|a| {
                vec![
                    a.question_id.to_string(),
                    a.person_id.to_string(),
                    store::answers::display_value(&a.value),
                ]
            })
            .collect(),
    )
    .await)
}

/// Lawyer answers directory component.
#[component]
pub fn LawyerAnswers() -> Element {
    let resource = use_server_future(list_answers)?;
    render_resource(&resource)
}

/// Firm-wide Addresses directory.
#[server]
pub async fn list_addresses() -> Result<AdminListingView, ServerFnError> {
    use futures::{stream, StreamExt as _};

    // Gate before touching the query. Every address in the deployment is
    // Owner/Admin only (security review S5); a lawyer reads a client's
    // address on the matter itself.
    let role = crate::admin_listing::require_admin().await?;

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let rows = store::addresses::list_all(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    let (rows, addresses): (Vec<_>, Vec<_>) =
        stream::iter(rows.into_iter().map(|address| async move {
            let owner = address.person_id.map_or_else(
                || {
                    address
                        .entity_id
                        .map_or("—".into(), |id| format!("entity/{id}"))
                },
                |id| format!("person/{id}"),
            );
            (
                vec![owner, String::new()],
                crate::address_map::from_address(address).await,
            )
        }))
        .buffered(8)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .unzip();
    let mut view = crate::admin_listing::view(
        role,
        "Lawyer | Addresses",
        "Addresses",
        &["Owner", "Address"],
        rows,
    )
    .await;
    view.address_column = Some((1, addresses));
    Ok(view)
}

/// Lawyer addresses directory component.
#[component]
pub fn LawyerAddresses() -> Element {
    let resource = use_server_future(list_addresses)?;
    render_resource(&resource)
}

/// Lawyer assets directory — **matter content**, scoped to the caller's
/// participation ledger (ENG-303). A storage key carries its matter's prefix
/// and a filename names the document, so a lawyer reads only the matters they
/// are on; Owner and Admin read every row.
///
/// Gate first, then read, then scope, then project.
#[server]
pub async fn list_assets() -> Result<AdminListingView, ServerFnError> {
    // Resolve the handle first, because the gate needs it to read the
    // participation ledger — but the gate still runs before the listing's own
    // query, so a non-lawyer caller never triggers it.
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let (role, scope) = crate::admin_listing::require_lawyer_in_matters(&application_store).await?;

    let mut rows = store::assets::list_all(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    // `asset.project_id` is `option<record<project>>`: a bare content asset
    // belongs to no matter, and a scoped read leaves it out rather than
    // guessing.
    scope.retain(&mut rows, |asset| asset.project_id);

    Ok(crate::admin_listing::view(
        role,
        "Lawyer | Assets",
        "Assets",
        &[
            "Storage key",
            "Filename",
            "Kind",
            "Content type",
            "Bytes",
            "SHA-256",
        ],
        rows.into_iter()
            .map(|a| {
                vec![
                    a.storage_key,
                    a.filename.unwrap_or_default(),
                    a.kind.unwrap_or_default(),
                    a.content_type,
                    a.byte_size.to_string(),
                    a.sha256_hex,
                ]
            })
            .collect(),
    )
    .await)
}

/// Lawyer assets directory component.
#[component]
pub fn LawyerAssets() -> Element {
    let resource = use_server_future(list_assets)?;
    render_resource(&resource)
}

/// Lawyer person-project roles directory, scoped to the caller's matters.
#[server]
pub async fn list_person_project_roles() -> Result<AdminListingView, ServerFnError> {
    // Scoped to the caller's own matters (security review S7); Owner and
    // Admin read every row.
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let (role, scope) = crate::admin_listing::require_lawyer_in_matters(&application_store).await?;
    let mut rows = store::projects::all_participations(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    scope.retain(&mut rows, |row| Some(row.project_id));
    Ok(crate::admin_listing::view(
        role,
        "Lawyer | Person-project roles",
        "Person-project roles",
        &["Person", "Project", "Participation"],
        rows.into_iter()
            .map(|r| {
                vec![
                    r.person_id.to_string(),
                    r.project_id.to_string(),
                    r.participation,
                ]
            })
            .collect(),
    )
    .await)
}

/// Lawyer person-project roles directory component.
#[component]
pub fn LawyerPersonProjectRoles() -> Element {
    let resource = use_server_future(list_person_project_roles)?;
    render_resource(&resource)
}

/// Lawyer disclosures directory — **firm-wide on purpose, for the whole lawyer
/// tier including a lawyer on no matters.**
///
/// Do not scope this for consistency with `/app/lawyer/answers` and
/// `/app/lawyer/assets`. The disclosures table feeds
/// `store::conflicts::check_new_matter`, and ABA Model Rule 1.10 imputes one
/// lawyer's conflict to the entire firm — so a lawyer running a conflict check
/// must be able to see a conflict arising out of a matter they are not on.
/// Filtering these rows by the checker's own participation would narrow the
/// conflict check to the checker's own caseload, which is the exact failure the
/// imputation rule exists to prevent. Pinned by
/// `conflict_graph_listings_stay_firm_wide_for_an_unparticipating_lawyer`.
#[server]
pub async fn list_disclosures() -> Result<AdminListingView, ServerFnError> {
    let role = crate::admin_listing::require_lawyer().await?;
    let db = consume_context::<store::application_store::ApplicationStore>();
    let firms = crate::admin_listing::conflict_firms(&db, role).await?;
    let rows = store::disclosures::for_firms(&firms)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    Ok(crate::admin_listing::view(
        role,
        "Lawyer | Disclosures",
        "Disclosures",
        &["Entity", "Project", "Kind", "Summary"],
        rows.into_iter()
            .map(|d| {
                vec![
                    d.entity_id.map_or("—".into(), |x| x.to_string()),
                    d.project_id.map_or("—".into(), |x| x.to_string()),
                    d.kind,
                    d.summary,
                ]
            })
            .collect(),
    )
    .await)
}

/// Lawyer disclosures directory component.
#[component]
pub fn LawyerDisclosures() -> Element {
    let resource = use_server_future(list_disclosures)?;
    render_resource(&resource)
}

/// Lawyer relationship logs directory — **matter content**, scoped to the
/// caller's participation ledger (ENG-303).
///
/// This one is not a conflict-graph input, and that is what decides it.
/// `store::relationship_logs` says the trail is one-sided and "the conflict
/// traversal never reads it", so the Model Rule 1.10 imputation that keeps
/// `/app/lawyer/disclosures` and `/app/lawyer/person-entity-roles` firm-wide has
/// nothing to say here. What the trail *does* hold is per-matter: every live
/// writer — `store::projects`, `store::project_modules`, and
/// `store::participation` — stamps `subject_type = "project"` with the matter's
/// id, and the matter-open writer puts `conflict.summary_lines()` in `detail`,
/// which names adverse parties in prose. So it is scoped, and the
/// `subject_id → project` link the writers already set is what scopes it, with
/// no schema change.
///
/// An entry whose `subject_type` is something other than `"project"` names no
/// matter and fails closed.
///
/// The trail reads newest-first. Gate first, then read, then scope, then
/// project.
#[server]
pub async fn list_relationship_logs() -> Result<AdminListingView, ServerFnError> {
    // Resolve the handle first, because the gate needs it to read the
    // participation ledger — but the gate still runs before the listing's own
    // query, so a non-lawyer caller never triggers it.
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let (role, scope) = crate::admin_listing::require_lawyer_in_matters(&application_store).await?;

    let mut rows = store::relationship_logs::all(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    scope.retain(&mut rows, |log| {
        (log.subject_type == "project").then_some(log.subject_id)
    });

    Ok(crate::admin_listing::view(
        role,
        "Lawyer | Relationship logs",
        "Relationship logs",
        &["Actor", "Subject type", "Subject", "Action", "Detail"],
        rows.into_iter()
            .map(|log| {
                vec![
                    log.actor_person_id
                        .map_or("—".into(), |actor| actor.to_string()),
                    log.subject_type,
                    log.subject_id.to_string(),
                    log.action,
                    log.detail,
                ]
            })
            .collect(),
    )
    .await)
}

/// Lawyer relationship logs directory component.
#[component]
pub fn LawyerRelationshipLogs() -> Element {
    let resource = use_server_future(list_relationship_logs)?;
    render_resource(&resource)
}

/// Lawyer mailrooms directory. Each row resolves its address through an in-memory
/// join (the handler did the same), so it builds rows itself and hands them
/// to `admin_listing::view` rather than the single-entity `load`.
#[server]
pub async fn list_mailrooms() -> Result<AdminListingView, ServerFnError> {
    use futures::{stream, StreamExt as _};

    // Owner/Admin only (security review S5).
    let role = crate::admin_listing::require_admin().await?;
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let mailrooms = store::mailrooms::list_all(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    let addresses: std::collections::HashMap<_, _> = store::addresses::list_all(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
        .into_iter()
        .map(|address| (address.id, address))
        .collect();
    let (rows, addresses): (Vec<_>, Vec<_>) = stream::iter(mailrooms.into_iter().map(|mailroom| {
        let address = addresses.get(&mailroom.address_id).cloned();
        async move {
            let address = match address {
                Some(address) => crate::address_map::from_address(address).await,
                None => crate::address_map::PostalAddress {
                    lines: vec![format!("(unknown address #{})", mailroom.address_id)],
                    map: None,
                },
            };
            (vec![mailroom.name, String::new()], address)
        }
    }))
    .buffered(8)
    .collect::<Vec<_>>()
    .await
    .into_iter()
    .unzip();
    let mut view = crate::admin_listing::view(
        role,
        "Lawyer | Mailrooms",
        "Mailrooms",
        &["Name", "Address"],
        rows,
    )
    .await;
    view.address_column = Some((1, addresses));
    Ok(view)
}

/// Lawyer mailrooms directory component.
#[component]
pub fn LawyerMailrooms() -> Element {
    let resource = use_server_future(list_mailrooms)?;
    render_resource(&resource)
}

/// Letters directory — **Owner/Admin only** (ENG-303). Each row resolves its
/// mailroom through an in-memory join, so it builds rows itself and hands them
/// to `admin_listing::view`.
///
/// This is **matter content** — sender, recipient, and summary of
/// correspondence in both directions — scoped through
/// [`crate::admin_listing::require_lawyer_in_matters`] to the caller's
/// participation ledger (ENG-310). `letter.project_id` now carries the link;
/// a row with none (mail not yet, or never, tied to a matter) is absent from
/// a scoped read, same as every other matter-content listing.
///
/// Gate first, then read, then scope, then project.
#[server]
pub async fn list_letters() -> Result<AdminListingView, ServerFnError> {
    // Resolve the handle first, because the gate needs it to read the
    // participation ledger — but the gate still runs before the listing's own
    // query, so a non-lawyer caller never triggers it.
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let (role, scope) = crate::admin_listing::require_lawyer_in_matters(&application_store).await?;

    let mut letters = store::letters::list_all(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    scope.retain(&mut letters, |letter| letter.project_id);
    // Both tables are single-engine now, so the in-memory join is one
    // engine's data rather than two.
    let mailrooms = store::mailrooms::list_all(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    let by_mailroom = |id| {
        mailrooms
            .iter()
            .find(|m| m.id == id)
            .map_or_else(|| format!("(unknown #{id})"), |m| m.name.clone())
    };
    let rows = letters
        .into_iter()
        .map(|l| {
            vec![
                by_mailroom(l.mailroom_id),
                l.direction,
                l.sender,
                l.recipient,
                l.summary,
            ]
        })
        .collect();
    Ok(crate::admin_listing::view(
        role,
        "Lawyer | Letters",
        "Letters",
        &["Mailroom", "Direction", "Sender", "Recipient", "Summary"],
        rows,
    )
    .await)
}

/// Lawyer letters directory component.
#[component]
pub fn LawyerLetters() -> Element {
    let resource = use_server_future(list_letters)?;
    render_resource(&resource)
}

/// The email-log `page[offset]` query. Rows to skip; defaults to the first page.
#[derive(serde::Deserialize, Default)]
pub struct EmailLogQuery {
    #[serde(
        default,
        rename = "page[offset]",
        deserialize_with = "crate::components::pagination::deserialize_lenient_u64"
    )]
    pub offset: Option<u64>,
}

/// How many `sent_emails` rows the email log shows per page.
#[cfg(feature = "server")]
const EMAIL_LOG_PER_PAGE: u64 = 50;

/// Email log — **matter content**, scoped through
/// [`crate::admin_listing::require_lawyer_in_matters`] to the caller's
/// participation ledger (ENG-310). A read-only, `page[offset]`-paginated audit view
/// over `sent_emails`, newest first, metadata only (the body is intentionally
/// not shown). Unlike the other listings it carries pagination, so it sets
/// the view's `PageState` after building its rows.
///
/// `sent_email.project_id` now carries the link; scoping runs inside
/// [`store::sent_emails::page`]'s own transaction, since filtering after an
/// unscoped fetch would page over the wrong total for a scoped caller.
#[server]
pub async fn list_email_log() -> Result<AdminListingView, ServerFnError> {
    // Resolve the handle first, because the gate needs it to read the
    // participation ledger — but the gate still runs before the listing's own
    // query, so a non-lawyer caller never triggers it.
    let db = consume_context::<store::application_store::ApplicationStore>();
    let (role, scope) = crate::admin_listing::require_lawyer_in_matters(&db).await?;
    let axum::extract::Query(query) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<EmailLogQuery>, _>(
        )
        .await?;
    let requested_page = query.offset.unwrap_or(0) / EMAIL_LOG_PER_PAGE.max(1) + 1;

    let visible: Option<Vec<uuid::Uuid>> = match &scope {
        crate::admin_listing::MatterScope::Unscoped => None,
        crate::admin_listing::MatterScope::Participating(ids) => {
            Some(ids.iter().copied().collect())
        }
    };
    // The count, the clamp, and the fetch are one statement batch inside
    // `store::sent_emails::page` uses a PostgreSQL read-only repeatable-read transaction, so
    // all three read one snapshot. Without it, a row logged between the count
    // and the fetch pushes
    // onto page 1 and shifts the rest down, stranding the oldest row on an
    // unreachable page N+1 under a pager that shows no Next link.
    let store::sent_emails::Page {
        rows: rows_raw,
        total_pages,
        page,
    } = store::sent_emails::page(requested_page, EMAIL_LOG_PER_PAGE, visible.as_deref())
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    let rows = rows_raw
        .into_iter()
        .map(|r| {
            vec![
                r.sent_at.to_rfc3339(),
                r.recipient,
                r.subject,
                r.sender,
                r.template_slug.unwrap_or_else(|| "—".to_string()),
                r.outcome,
            ]
        })
        .collect();

    let mut view = crate::admin_listing::view(
        role,
        "Lawyer | Email log",
        "Email log",
        &[
            "Sent at",
            "Recipient",
            "Subject",
            "From",
            "Template",
            "Outcome",
        ],
        rows,
    )
    .await;
    view.subtitle = Some(
        "Every outbound message that went through the SendGrid path. Gmail mail \
         from Workspace mailboxes is intentionally not logged here."
            .to_string(),
    );
    view.pagination = Some(crate::admin_listing::PageState {
        current: u32::try_from(page).unwrap_or(u32::MAX),
        total: u32::try_from(total_pages).unwrap_or(u32::MAX),
        page_size: u32::try_from(EMAIL_LOG_PER_PAGE).unwrap_or(u32::MAX),
        base_path: "/app/admin/email-log".to_string(),
    });
    Ok(view)
}

/// Lawyer email log component.
#[component]
pub fn LawyerEmailLog() -> Element {
    let resource = use_server_future(list_email_log)?;
    render_resource(&resource)
}

/// Lawyer templates catalog — the public template catalog (code / title /
/// respondent type), sortable by code, title, and respondent type.
///
/// Project-scoped templates are deliberately hidden: this is the shared
/// catalog, and a matter's own templates belong to that matter.
#[server]
pub async fn list_templates() -> Result<AdminListingView, ServerFnError> {
    // Gate before touching the query, so a non-lawyer caller never
    // triggers it.
    let role = crate::admin_listing::require_lawyer().await?;
    let sort = requested_sort().await;

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    // `list_current` is already the shared catalog plus every Project's own
    // current rows; the filter below drops the scoped ones, which is what
    // the `project_id IS NULL` predicate did.
    let rows = store::templates::list_current(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    Ok(crate::admin_listing::sorted_view(
        role,
        "Lawyer | Templates",
        "Templates",
        &["Code", "Title", "Respondent type"],
        &crate::admin_listing::PortedSort {
            keys: &["code", "title", "respondent_type"],
            active: &sort,
            base_path: "/app/admin/templates",
        },
        rows.into_iter()
            .filter(|t| t.project_id.is_none())
            .map(|t| vec![t.code, t.title, t.respondent_type])
            .collect(),
    )
    .await)
}

/// Lawyer templates catalog component.
#[component]
pub fn LawyerTemplates() -> Element {
    let resource = use_server_future(list_templates)?;
    render_resource(&resource)
}

/// Lawyer questions directory — the seeded questionnaire questions, sortable by
/// code and answer type.
///
/// Questions are seeded from template frontmatter by `cli import`, so this is a
/// transparency surface only: no add / edit / delete.
/// The view is assembled through [`crate::admin_listing::sorted_view`]: gate
/// first, then read, then project, then order.
#[server]
pub async fn list_questions() -> Result<AdminListingView, ServerFnError> {
    // Gate before touching the query, so a non-lawyer caller never
    // triggers it.
    let role = crate::admin_listing::require_lawyer().await?;
    let sort = requested_sort().await;

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let rows = store::questions::list_all(&application_store)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    Ok(crate::admin_listing::sorted_view(
        role,
        "Lawyer | Questions",
        "Questions",
        &["Code", "Prompt", "Answer type"],
        &crate::admin_listing::PortedSort {
            // The prompt is free prose; sorting by it says nothing useful,
            // so its key is empty and the header stays fixed.
            keys: &["code", "", "answer_type"],
            active: &sort,
            base_path: "/app/admin/questions",
        },
        rows.into_iter()
            .map(|q| vec![q.code, q.prompt, q.answer_type])
            .collect(),
    )
    .await)
}

/// Lawyer questions directory component.
#[component]
pub fn LawyerQuestions() -> Element {
    let resource = use_server_future(list_questions)?;
    render_resource(&resource)
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::jurisdiction_trees;
    use store::jurisdictions::Jurisdiction;

    fn row(name: &str, code: &str, parent: Option<&Jurisdiction>) -> Jurisdiction {
        Jurisdiction {
            id: uuid::Uuid::now_v7(),
            name: name.into(),
            code: code.into(),
            jurisdiction_type: "court".into(),
            parent_id: parent.map(|row| row.id),
            address_lines: Vec::new(),
            point: None,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn only_a_state_with_places_inside_it_draws_a_tree() {
        let bare = row("Arizona", "AZ", None);
        let state = row("Nevada", "NV", None);
        let county = row("Example County", "NV-EXAMPLE", Some(&state));
        let court = row("Example Court", "NV-EXAMPLE-COURT", Some(&county));
        let (trees, row_ids) = jurisdiction_trees(&[bare, state, county, court]);

        assert_eq!(
            row_ids,
            ["", "nv-nv", "nv-nv-example", "nv-nv-example-court"]
        );
        assert_eq!(trees.len(), 1);
        assert_eq!(trees[0].prefix, "nv");
        let nodes: Vec<_> = trees[0]
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node.after.join(",")))
            .collect();
        assert_eq!(
            nodes,
            [
                ("nv", String::new()),
                ("nv-example", "nv".into()),
                ("nv-example-court", "nv-example".into()),
            ]
        );
    }
}
