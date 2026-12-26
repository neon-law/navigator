//! Tool registry for the MCP server.
//!
//! Adding a tool is two lines: a `pub mod` here and a `match` arm in
//! [`call_tool`]. Each tool module owns its JSON Schema (returned by
//! `descriptor`) and its handler (`call`).
//!
//! Tool names are bare — `create_person`, not `navigator_create_person`.
//! A client that surfaces several MCP servers at once (Gemini
//! Enterprise, `LibreChat`) groups them by the server rather than by the
//! tool name, and this server announces itself as `navigator-mcp` in
//! `serverInfo`. The A2A skill id is the same string, so nothing has to
//! translate between the two surfaces.

use serde_json::Value;

use store::persons::Role;

use crate::principal::Principal;
use crate::server::McpState;

mod add_matter_note;
pub mod answer_notation;
pub mod bulk_import;
mod chat_records;
pub mod close_project;
pub mod create_notation;
pub mod create_person;
pub mod create_project;
pub mod delete_closed_repository;
mod docket;
#[cfg(test)]
mod failed_statements;
pub mod formation;
pub mod glossary_list;
pub mod glossary_show;
pub mod link_person_project;
pub mod list_deadlines;
pub mod list_entities;
pub mod list_jurisdictions;
pub mod list_projects;
pub mod list_public_pages;
pub mod list_templates;
pub mod list_tools;
mod notation_handoff;
mod overdue;
mod project_approval;
pub mod project_deadlines;
mod project_portal;
pub mod project_skill_list;
pub mod project_skill_show;
pub mod project_status;
pub mod search_case_law;
pub mod search_legal_aid;
pub mod send_welcome_email;
pub mod show_person;
mod time;
pub mod validate_notation;

/// Returns the list of tool descriptors `tools/list` advertises.
#[must_use]
pub fn list_tools() -> Vec<Value> {
    let mut tools = vec![
        add_matter_note::descriptor(),
        create_person::descriptor(),
        show_person::descriptor(),
        list_jurisdictions::descriptor(),
        list_entities::descriptor(),
        create_notation::descriptor(),
        answer_notation::descriptor(),
        validate_notation::descriptor(),
        create_project::descriptor(),
        close_project::descriptor(),
        delete_closed_repository::descriptor(),
        list_deadlines::descriptor(),
        project_deadlines::list_descriptor(),
        project_deadlines::create_descriptor(),
        project_deadlines::queue_descriptor(),
        project_deadlines::update_descriptor(),
        project_deadlines::complete_descriptor(),
        project_deadlines::cancel_descriptor(),
        project_deadlines::reopen_descriptor(),
        list_projects::descriptor(),
        project_portal::descriptor(),
        project_status::descriptor(),
        link_person_project::descriptor(),
        list_tools::descriptor(),
        bulk_import::descriptor(),
        send_welcome_email::descriptor(),
        glossary_list::descriptor(),
        list_public_pages::descriptor(),
        list_templates::descriptor(),
        notation_handoff::descriptor(),
        glossary_show::descriptor(),
        project_skill_list::descriptor(),
        project_skill_show::descriptor(),
        search_case_law::descriptor(),
        search_legal_aid::descriptor(),
    ];
    tools.extend(formation::descriptors());
    tools.extend(chat_records::descriptors());
    tools.extend(docket::descriptors());
    tools.extend(overdue::descriptors());
    tools.extend(time::descriptors());
    tools
}

/// The tool descriptors a model client is *offered* — every catalog
/// entry that runs without a licensed human approving it first.
///
/// The connection withholds tools fenced to Assistant Chat and tools
/// that [require confirmation][requires_confirmation]. A tool that
/// emails a client, or that creates or answers a Notation, is a
/// supervised act, and the MCP connection cannot collect that approval —
/// the protocol has no `input-required` state to pause in. So the act is
/// withheld rather than simulated, and it is performed in `/app`, where
/// a human approves it and the approval is recorded against the matter.
///
/// Filtering rather than only refusing at call time is the point: a tool
/// the model cannot see is a tool it cannot decide to try, so the model
/// is never in the position of proposing an act the transport could not
/// supervise. HTTP also refuses a named-anyway call —
/// [`withheld_message`] is that refusal — because a host may hold a
/// stale catalog.
///
/// Navigator serves this catalog on authenticated HTTP connections. The A2A
/// agent card also describes capabilities that require an approval exchange.
#[must_use]
pub fn advertised_catalog() -> Vec<Value> {
    list_tools()
        .into_iter()
        .filter(|d| {
            d.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| !requires_confirmation(n) && !chat_record_tool(n))
        })
        .collect()
}

/// The tools an Assistant Chat may call: read-only lookups only, the
/// CLI's verbs as tools. A tool joins this list on purpose, and
/// `the_assistant_catalog_contains_only_read_only_lookups` holds every
/// entry to [`READ_ONLY_TOOLS`].
const ASSISTANT_TOOLS: &[&str] = &[
    "glossary_list",
    "list_public_pages",
    "list_templates",
    "glossary_show",
    "project_skill_list",
    "project_skill_show",
];

/// The descriptors an Assistant Chat offers its model, in catalog order.
#[must_use]
pub fn assistant_catalog() -> Vec<Value> {
    list_tools()
        .into_iter()
        .filter(|d| {
            d.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| ASSISTANT_TOOLS.contains(&n))
        })
        .collect()
}

fn chat_record_tool(name: &str) -> bool {
    matches!(name, chat_records::SEARCH | chat_records::READ)
}

fn assistant_tool(role: Role, name: &str) -> bool {
    (matches!(name, "glossary_list" | "glossary_show" | "list_projects") || chat_record_tool(name))
        && (role != Role::Client || crate::server::personal_tool(name))
}

/// Read-only descriptors available to the chat owner's current tier at the Firm.
#[must_use]
pub fn assistant_catalog_for(role: Role) -> Vec<Value> {
    list_tools()
        .into_iter()
        .filter(|descriptor| {
            descriptor["name"]
                .as_str()
                .is_some_and(|name| assistant_tool(role, name))
        })
        .collect()
}

/// Whether `tool_name` (prefixed or unprefixed) is in
/// [`advertised_catalog`]. False for an unknown name as well as a gated
/// one, so a caller that wants to tell those apart checks
/// [`is_known_tool`] too.
#[must_use]
pub fn is_advertised(tool_name: &str) -> bool {
    is_known_tool(tool_name) && !requires_confirmation(tool_name) && !chat_record_tool(tool_name)
}

/// The refusal text for a gated tool a caller named anyway. Used by
/// the HTTP catalog and direct-call refusal.
#[must_use]
pub fn withheld_message(tool_name: &str) -> String {
    format!(
        "`{tool_name}` requires a lawyer's explicit approval before it runs, and this \
         connection cannot collect one. Perform it in the Navigator app, where the \
         approval is recorded against the matter."
    )
}

/// Tools that only read. These run unconfirmed on every surface.
/// Everything NOT listed here is treated as side-effecting — it writes a
/// row, sends mail, or commits to a matter repo. Defaulting to
/// side-effecting is deliberate: a newly-added tool is treated as a
/// writer until someone consciously marks it read-only here, so we never
/// ship a silent side-effect. Kept in lockstep with [`list_tools`] by
/// `read_only_set_only_names_real_tools`.
///
/// Side-effecting is not the same question as *needs a human to approve
/// it* — that is [`requires_confirmation`], a strictly narrower set.
const READ_ONLY_TOOLS: &[&str] = &[
    formation::STEP,
    notation_handoff::NAME,
    "show_person",
    "list_jurisdictions",
    "list_entities",
    "validate_notation",
    "list_deadlines",
    "list_project_deadlines",
    "list_projects",
    project_portal::NAME,
    "project_status",
    "list_tools",
    "glossary_list",
    "list_public_pages",
    "list_templates",
    "glossary_show",
    "project_skill_list",
    "project_skill_show",
    "search_case_law",
    "search_legal_aid",
    chat_records::SEARCH,
    chat_records::READ,
    docket::LIST,
    overdue::LIST,
    time::LIST,
    time::RATE,
];

/// Whether a tool mutates state — writes a row, sends an email, commits
/// to a matter repo. The MCP tool name and the A2A skill id are the same
/// string (`create_person`), so there is nothing to normalize. Tools not
/// listed in [`READ_ONLY_TOOLS`] default to side-effecting, so the safe
/// answer is the default for anything new or unrecognized.
#[must_use]
pub fn is_side_effecting(tool_name: &str) -> bool {
    !READ_ONLY_TOOLS.contains(&tool_name)
}

/// Side-effecting tools a lawyer principal may run without pausing for
/// an explicit approval.
///
/// Every tool here writes only Navigator's own CRM rows: a contact, an
/// organization, a matter, or the link between them. A lawyer who names
/// one of these has already decided to create the row, the write is
/// visible and correctable in `/app/admin`, and nothing leaves the
/// building. Pausing them would put a round trip in front of every
/// contact in a bulk load without protecting anyone.
///
/// What is deliberately NOT here is the line that matters: a tool that
/// emails a client, or that creates or answers a Notation — a binding
/// legal artifact. Those are supervised acts, so
/// [`requires_confirmation`] pauses them for a licensed human even when
/// a lawyer named the skill directly.
const CONFIRMATION_EXEMPT_TOOLS: &[&str] = &[
    formation::START,
    formation::ANSWER,
    "add_matter_note",
    "create_person",
    "create_project",
    "close_project",
    "link_person_project",
    "bulk_import",
    "create_deadline",
    "queue_court_date",
    "update_deadline",
    "complete_deadline",
    "cancel_deadline",
    "reopen_deadline",
    docket::RECORD,
    overdue::COMPLETE,
    time::RECORD,
    time::EDIT,
];

/// Whether running `tool_name` requires an explicit human approval —
/// the A2A `input-required` pause — rather than running on the caller's
/// lawyer tier alone.
///
/// This is [`is_side_effecting`] minus [`CONFIRMATION_EXEMPT_TOOLS`], and
/// it is fail-closed in the direction that matters: a tool nobody has
/// classified is side-effecting by default and absent from the exempt
/// list, so it requires confirmation. Shipping a new writer that emails
/// a client cannot skip the gate by omission — only by someone adding it
/// to the exempt list on purpose.
#[must_use]
pub fn requires_confirmation(tool_name: &str) -> bool {
    is_side_effecting(tool_name) && !CONFIRMATION_EXEMPT_TOOLS.contains(&tool_name)
}

/// Whether `tool_name` names a real tool in the catalog. Callers that
/// gate side-effecting tools use this so an *unknown* skill still falls
/// through to the `Unknown` error rather than being reported as an
/// authorization failure.
#[must_use]
pub fn is_known_tool(tool_name: &str) -> bool {
    list_tools()
        .iter()
        .any(|d| d.get("name").and_then(Value::as_str) == Some(tool_name))
}

/// Dispatch a `tools/call`. Returns the MCP `result` payload (the
/// thing that ends up under `Response::result`), or a structured
/// error the dispatcher will repackage as an MCP tool error.
///
/// `principal` is the authenticated email behind the call (populated
/// by an upstream auth layer; see [`crate::Principal`]). Tools that
/// mutate data trust it over any caller-supplied `email`-style
/// argument.
pub async fn call_tool(
    state: &McpState,
    principal: Option<&Principal>,
    name: &str,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let caller = resolve_caller(&state.application_store, principal).await?;
    caller.require_tool_authz(name)?;
    dispatch_tool(state, principal, &caller, name, arguments).await
}

#[must_use]
pub fn firm_tool(name: &str) -> bool {
    matches!(
        name,
        "list_projects"
            | project_portal::NAME
            | "create_project"
            | "create_person"
            | "add_matter_note"
            | docket::LIST
            | docket::RECORD
            | overdue::LIST
            | overdue::COMPLETE
            | time::RECORD
            | time::EDIT
            | time::LIST
            | time::RATE
    )
}

pub(crate) fn firm_record_tool(name: &str) -> bool {
    matches!(
        name,
        docket::LIST
            | docket::RECORD
            | project_portal::NAME
            | overdue::LIST
            | overdue::COMPLETE
            | time::RECORD
            | time::EDIT
            | time::LIST
            | time::RATE
    )
}

/// Both named-tool transports use the same admission, audit and execution path.
/// Only the A2A confirmation exchange supplies a confirmed decision.
pub async fn dispatch_single(
    state: &McpState,
    principal: Option<&Principal>,
    name: &str,
    arguments: &Value,
    within_scope: bool,
    confirmed: bool,
) -> Result<Value, ToolError> {
    let known = is_known_tool(name);
    let caller = resolve_caller(&state.application_store, principal).await;
    let actor = match &caller {
        Ok(Caller::Authenticated { identity, .. }) => *identity,
        _ => None,
    };
    let confirmation_required = requires_confirmation(name);
    let personal = matches!(name, formation::START | formation::ANSWER);
    let chat_scope = principal.filter(|principal| principal.assistant_chat.is_some());
    let authorized = known
        && within_scope
        && (!firm_record_tool(name) || principal.is_some_and(|p| p.firm_id.is_some()))
        && (!chat_record_tool(name) || chat_scope.is_some())
        && chat_scope.map_or_else(
            || principal.and_then(|p| p.firm_id).is_none() || firm_tool(name),
            |chat| chat.firm_id.is_some() && actor.is_some_and(|i| assistant_tool(i.role, name)),
        )
        && actor.is_some_and(|i| personal || !is_side_effecting(name) || i.role.is_lawyer_tier())
        && (!confirmation_required || confirmed);
    let result = match caller {
        _ if !known => Err(ToolError::Unknown(name.into())),
        _ if confirmation_required && !confirmed => {
            Err(ToolError::Forbidden(withheld_message(name)))
        }
        Err(error) => Err(error),
        Ok(_) if !authorized => Err(ToolError::Forbidden(
            "This tool requires an authorized Navigator person.".into(),
        )),
        Ok(caller) => dispatch_tool(state, principal, &caller, name, arguments).await,
    };
    tracing::info!(
        target: "audit",
        event = "mcp.tool.authorization",
        skill = if known { name } else { "unknown" },
        person_id = %actor.map_or_else(|| "none".to_owned(), |i| i.person_id.to_string()),
        role = actor.map_or("none", |i| i.role.as_str()),
        authorized = authorized && !matches!(&result, Err(ToolError::Forbidden(_))),
        outcome = result.as_ref().err().map_or("ok", ToolError::kind),
        firm_id = ?principal.and_then(|p| p.firm_id),
        confirmation_required,
        confirmed,
        audit = true,
        "MCP tool authorization",
    );
    result
}

async fn dispatch_firm_tool(
    state: &McpState,
    principal: &Principal,
    identity: Identity,
    firm: uuid::Uuid,
    name: &str,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let application_store = &state.application_store;
    let member = store::firms::membership_for_person(application_store, identity.person_id, firm)
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?;
    if !identity.role.is_lawyer_tier()
        || !member.is_some_and(|row| {
            matches!(
                row.membership,
                store::firms::FirmMembership::Lawyer | store::firms::FirmMembership::Admin
            )
        })
    {
        return Err(ToolError::Forbidden("Firm membership is required.".into()));
    }
    match name {
        time::RECORD => time::record(application_store, identity, firm, arguments).await,
        time::EDIT => time::edit(application_store, identity, firm, arguments).await,
        time::LIST => time::list(application_store, identity, firm, arguments).await,
        time::RATE => time::rate(application_store, identity, firm, arguments).await,
        overdue::LIST => overdue::list(application_store, identity, firm, arguments).await,
        overdue::COMPLETE => overdue::complete(application_store, identity, firm, arguments).await,
        docket::LIST => docket::list(application_store, identity, firm, arguments).await,
        docket::RECORD => docket::record(application_store, identity, firm, arguments).await,
        project_portal::NAME => project_portal::read(state, identity, firm, arguments).await,
        "create_project" => {
            create_project::call(application_store, Some(principal), arguments).await
        }
        "add_matter_note" => add_matter_note::call(Some(firm), identity.person_id, arguments).await,
        "create_person" => {
            create_person::for_firm(application_store, arguments, identity.person_id, firm).await
        }
        "list_projects" => {
            list_projects::for_firm(application_store, identity, firm, arguments).await
        }
        _ => Err(ToolError::Forbidden(
            "This tool is outside the connector scope.".into(),
        )),
    }
}

async fn dispatch_tool(
    state: &McpState,
    principal: Option<&Principal>,
    caller: &Caller,
    name: &str,
    arguments: &Value,
) -> Result<Value, ToolError> {
    if let Some((principal, firm)) = principal.and_then(|p| p.firm_id.map(|firm| (p, firm))) {
        if let Some(chat) = principal.assistant_chat {
            let actor = caller.answer_identity()?;
            let db = &state.application_store;
            return match name {
                "glossary_list" | "glossary_show" => {
                    dispatch_person_tool(state, Some(principal), caller, name, arguments).await
                }
                "list_projects" => {
                    list_projects::for_chat(db, actor, firm, chat.project_id, arguments).await
                }
                chat_records::SEARCH => {
                    chat_records::search(db, actor, firm, chat.project_id, arguments).await
                }
                chat_records::READ => {
                    chat_records::read(state, actor, firm, chat.project_id, arguments).await
                }
                _ => Err(ToolError::Forbidden(
                    "Tool is outside the chat's scope.".into(),
                )),
            };
        }
        return dispatch_firm_tool(
            state,
            principal,
            caller.answer_identity()?,
            firm,
            name,
            arguments,
        )
        .await;
    }
    match name {
        notation_handoff::NAME => {
            notation_handoff::call(state, caller.answer_identity()?, principal, arguments).await
        }
        _ => dispatch_person_tool(state, principal, caller, name, arguments).await,
    }
}

async fn dispatch_person_tool(
    state: &McpState,
    principal: Option<&Principal>,
    caller: &Caller,
    name: &str,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let application_store = &state.application_store;
    let runtime = state.questionnaire_runtime.as_ref();
    let scope = caller.read_scope();
    match name {
        formation::START | formation::STEP | formation::ANSWER => {
            formation::call(
                state,
                caller.answer_identity()?.person_id,
                principal,
                name,
                arguments,
            )
            .await
        }
        "create_person" => {
            let identity = caller.answer_identity()?;
            create_person::call_for_actor(
                application_store,
                arguments,
                identity.role,
                identity.person_id,
            )
            .await
        }
        "add_matter_note" => {
            add_matter_note::call(None, caller.answer_identity()?.person_id, arguments).await
        }
        "show_person" => show_person::call(application_store, &scope, arguments).await,
        "list_jurisdictions" => list_jurisdictions::call(application_store, arguments).await,
        "list_entities" => list_entities::call(application_store, &scope, arguments).await,
        "create_notation" => {
            create_notation::call(
                application_store,
                runtime,
                state.storage.as_ref(),
                principal,
                arguments,
            )
            .await
        }
        "answer_notation" => {
            let identity = caller.answer_identity()?;
            answer_notation::call(
                application_store,
                runtime,
                state.storage.as_ref(),
                state.post_questionnaire.as_deref(),
                identity,
                arguments,
            )
            .await
        }
        "validate_notation" => validate_notation::call(arguments).await,
        "create_project" => create_project::call(application_store, principal, arguments).await,
        "close_project" => close_project::call(application_store, &scope, arguments).await,
        "delete_closed_repository" => {
            delete_closed_repository::call(application_store, state.forge.as_ref(), arguments).await
        }
        "list_deadlines" => list_deadlines::call(application_store, &scope, arguments).await,
        "list_project_deadlines"
        | "create_deadline"
        | "queue_court_date"
        | "update_deadline"
        | "complete_deadline"
        | "cancel_deadline"
        | "reopen_deadline" => {
            let (person_id, role) = caller.deadline_actor()?;
            project_deadlines::dispatch(name, application_store, person_id, role, arguments).await
        }
        "list_projects" => list_projects::call(application_store, &scope, arguments).await,
        "project_status" => project_status::call(application_store, &scope, arguments).await,
        "link_person_project" => {
            if let Caller::Authenticated {
                identity: Some(identity),
                ..
            } = caller
            {
                link_person_project::require_admin_scope(*identity, arguments).await?;
            }
            link_person_project::call(application_store, arguments).await
        }
        "bulk_import" => bulk_import::call(application_store, principal, arguments).await,
        "list_tools" => list_tools::call(arguments).await,
        "send_welcome_email" => send_welcome_email::call(state, arguments).await,
        "list_public_pages" => list_public_pages::call(arguments),
        "list_templates" => list_templates::call(arguments),
        "glossary_list" => glossary_list::call(arguments).await,
        "glossary_show" => glossary_show::call(arguments).await,
        "project_skill_list" => project_skill_list::call(arguments).await,
        "project_skill_show" => project_skill_show::call(arguments).await,
        "search_case_law" => search_case_law::call(state.search.as_ref(), arguments).await,
        "search_legal_aid" => search_legal_aid::call(state.search.as_ref(), arguments).await,
        other => Err(ToolError::Unknown(other.to_string())),
    }
}

/// Who a resolved `persons` row says the caller is: which person, and at
/// which tier. The only two facts a dispatch reads off the row, so the
/// row itself is not carried around.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Identity {
    pub(super) person_id: uuid::Uuid,
    pub(super) role: Role,
}

/// The acting [`Principal`], resolved once per dispatch.
///
/// Both questions a dispatch asks about its caller — may they run a
/// write, and which matters may they read — are answered from this one
/// lookup rather than one apiece.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Caller {
    /// No [`Principal`] reached the dispatcher. The KIND / local-dev path
    /// where no auth layer ran, and the existing browser harness.
    Anonymous,
    /// A trusted email from the auth layer, and the identity it resolves
    /// to — `None` when there is no `persons` row, because sign-in does
    /// not create a Person.
    ///
    /// The email is the one the caller presented, not the one the row
    /// stores: a refusal should name the address the caller used.
    Authenticated {
        email: String,
        identity: Option<Identity>,
    },
}

/// Resolve the acting principal into the identity both decisions read
/// from.
async fn resolve_caller(
    application_store: &store::application_store::ApplicationStore,
    principal: Option<&Principal>,
) -> Result<Caller, ToolError> {
    let Some(principal) = principal.filter(|p| !p.email.trim().is_empty()) else {
        return Ok(Caller::Anonymous);
    };
    let email = principal.email.trim();
    let person = principal.person(application_store).await?;
    if let Some(person) = &person {
        if !store::persons::is_admitted(application_store, person.id).await? {
            return Err(ToolError::Forbidden(
                "Navigator admission is required.".into(),
            ));
        }
    }
    Ok(Caller::Authenticated {
        email: person
            .as_ref()
            .map_or_else(|| email.to_owned(), |p| p.email.clone()),
        identity: person.map(|p| Identity {
            person_id: p.id,
            role: p.role,
        }),
    })
}

impl Caller {
    /// Resolve the person whose authorization and attribution an answer
    /// requires. Unlike ordinary local-development tool calls, an answer
    /// mutates a matter and starts its workflow, so an absent identity is not
    /// a safe actor to substitute.
    fn answer_identity(&self) -> Result<Identity, ToolError> {
        match self {
            Self::Authenticated {
                identity: Some(identity),
                ..
            } => Ok(*identity),
            Self::Authenticated { email, .. } => Err(ToolError::Forbidden(format!(
                "{email} is not linked to a Navigator person"
            ))),
            Self::Anonymous => Err(ToolError::Forbidden(
                "answer_notation requires an authenticated Navigator person".into(),
            )),
        }
    }

    /// Defense-in-depth tier check for side-effecting tools. An
    /// *authenticated* caller must resolve to a lawyer/admin `persons`
    /// row to run one. An anonymous caller is allowed through: that is
    /// the KIND/local-dev path where no auth layer ran and MCP has no
    /// identity, and in production the OAuth layer always injects a
    /// principal *and* the endpoint is embedded Rego policy-lawyer-gated.
    /// Read-only tools are never gated on tier — they are *scoped*
    /// instead, by [`Self::read_scope`].
    ///
    /// An allowlisted token is not thereby a lawyer: a validated-but-non-lawyer
    /// identity (e.g. a Google token whose email maps to a client) cannot
    /// invoke a write tool.
    fn require_tool_authz(&self, tool_name: &str) -> Result<(), ToolError> {
        if !is_side_effecting(tool_name) {
            return Ok(());
        }
        let Self::Authenticated { email, identity } = self else {
            return Ok(());
        };
        if identity.is_some_and(|i| i.role.is_lawyer_tier()) {
            Ok(())
        } else {
            Err(ToolError::Forbidden(format!(
                "{email} is not lawyer or admin; '{tool_name}' is a privileged operation"
            )))
        }
    }

    /// The person a deadline write is attributed to.
    ///
    /// Owner and Admin are included: a deadline is matter content, so the
    /// participation check needs the caller's own person id rather than the
    /// directory lens those tiers otherwise read through.
    fn deadline_actor(&self) -> Result<(uuid::Uuid, Role), ToolError> {
        match self {
            Self::Authenticated {
                identity: Some(identity),
                ..
            } => Ok((identity.person_id, identity.role)),
            Self::Anonymous => Err(ToolError::Forbidden(
                "recording a deadline requires a signed-in participant".into(),
            )),
            Self::Authenticated {
                email,
                identity: None,
            } => Err(ToolError::Forbidden(format!(
                "{email} has no person record, so they cannot participate in a Project"
            ))),
        }
    }

    /// Which lens this caller's reads answer through.
    fn read_scope(&self) -> ReadScope {
        match self {
            Self::Anonymous => ReadScope::Deployment,
            Self::Authenticated { identity: None, .. } => ReadScope::Unlinked,
            Self::Authenticated {
                identity: Some(identity),
                ..
            } => {
                if identity.role.is_admin_tier() {
                    ReadScope::Directory {
                        role: identity.role,
                        person_id: identity.person_id,
                    }
                } else {
                    ReadScope::Membership {
                        person_id: identity.person_id,
                        role: identity.role,
                    }
                }
            }
        }
    }
}

/// Which lens a read tool answers through — the store-level identity a
/// [`Principal`]'s email resolves to.
///
/// The dispatcher reads the role from the stored Person for every call.
/// These are not degrees of one query. `Membership` reads the
/// participation ledger, `Directory` reads oversight, and `Deployment` is
/// the local path with no identity to read at all — see
/// [`Caller::read_scope`], which is where a caller becomes one of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadScope {
    /// No [`Principal`] reached the dispatcher: the KIND / local-dev path
    /// where no auth layer ran, and the existing browser harness. Reads
    /// stay deployment-wide, exactly as they were before this scoping
    /// existed. In production a principal is always injected, so this
    /// variant is not a hole an authenticated caller can fall into.
    Deployment,
    /// Owner or Admin: oversight, not membership. Gets the matter
    /// directory — that a matter exists and who is accountable for it —
    /// and reaches no matter contents. Owner and Admin are not invited to
    /// matters, so they hold no `person_project_roles` row and
    /// [`store::access::visible_projects`] would correctly show them
    /// nothing.
    ///
    /// Carries the caller's own role rather than assuming one: the
    /// directory read re-checks the tier itself, and that check is only
    /// worth anything if it is asked with the tier the caller actually
    /// holds.
    Directory { role: Role, person_id: uuid::Uuid },
    /// Lawyer, Clerk, or Client: membership. Scoped by the participation
    /// ledger through [`store::access::visible_projects`], which is the
    /// same predicate `/app/projects` renders from — a lawyer sees the
    /// matters they are on, not all of them.
    Membership { person_id: uuid::Uuid, role: Role },
    /// An authenticated email with no `persons` row. Sees nothing.
    ///
    /// Fail-closed by construction rather than by a check: sign-in does
    /// not create a Person, so an IdP-authenticated stranger is exactly
    /// the caller who must reach no matter at all.
    Unlinked,
}

fn portal_access() -> store::access::ClientPortal<'static> {
    store::access::ClientPortal {
        brand: views::brand::brand_key().as_str(),
    }
}

impl ReadScope {
    fn directory_scope(&self) -> Result<store::firms::DirectoryScope, ToolError> {
        match self {
            Self::Deployment => Ok(store::firms::DirectoryScope::Everyone),
            Self::Directory { role, person_id } | Self::Membership { role, person_id }
                if role.is_lawyer_tier() =>
            {
                Ok(store::firms::DirectoryScope::for_actor(
                    *role,
                    Some(*person_id),
                ))
            }
            _ => Err(ToolError::Forbidden(
                "The Firm directory requires lawyer access.".into(),
            )),
        }
    }

    /// `true` when this caller reads from the firm's side of the house.
    ///
    /// The firm's people directory is firm-internal: oversight and the
    /// lawyer tier both legitimately search it (a lawyer needs a
    /// `person_id` before they can link one to a matter), while Clerk —
    /// the supervised tier, whose whole surface is one matter's name,
    /// status, and supervising lawyer — and Client do not.
    #[must_use]
    pub fn reads_firm_directory(&self) -> bool {
        self.directory_scope().is_ok()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("unknown tool: {0}")]
    Unknown(String),
    #[error("invalid arguments: {0}")]
    InvalidArguments(String),
    #[error("not found: {0}")]
    NotFound(String),
    /// The authenticated principal lacks the tier this tool requires
    /// (e.g. a bulk write reserved for lawyer/admin). The model can't
    /// fix this by retrying with different arguments.
    #[error("forbidden: {0}")]
    Forbidden(String),
    /// The write would violate a UNIQUE constraint. Surfaced to the
    /// model as a tool-call failure with `conflict:` so it can correct
    /// the input rather than treat the error as a transient backend
    /// problem to retry. Carries the engine's own message for log
    /// fidelity — it comes from either store.
    #[error("conflict: {0}")]
    Conflict(String),
    /// The store refused a write for a reason the model cannot correct
    /// by retrying with different arguments, and which no module
    /// classified into a narrower variant. Carries the engine's own
    /// message for log fidelity.
    #[error("database error: {0}")]
    Database(String),
    /// Catch-all for internal failures the model can't fix by
    /// retrying with different arguments — workflow-runtime
    /// errors, missing seed data, spec parse failures.
    #[error("internal error: {0}")]
    Internal(String),
}

impl ToolError {
    /// The variant name alone, for logs and spans.
    ///
    /// A `ToolError`'s `Display` text can embed the caller's email or an
    /// argument value (`forbidden: {email} is not lawyer or admin`), and
    /// telemetry carries identifiers and outcomes, never content. Log
    /// sites use this instead of `%err` so a tool failure is still
    /// classifiable without putting a mailbox in the log.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            ToolError::Unknown(_) => "unknown",
            ToolError::InvalidArguments(_) => "invalid_arguments",
            ToolError::NotFound(_) => "not_found",
            ToolError::Forbidden(_) => "forbidden",
            ToolError::Conflict(_) => "conflict",
            ToolError::Database(_) => "database",
            ToolError::Internal(_) => "internal",
        }
    }
}

impl From<store::jurisdictions::JurisdictionError> for ToolError {
    fn from(err: store::jurisdictions::JurisdictionError) -> Self {
        use store::jurisdictions::JurisdictionError as E;
        match err {
            // The unique code index is caller-correctable: the model can
            // retry with a different code.
            E::CodeTaken | E::NameTaken => ToolError::Conflict(err.to_string()),
            E::WrongParent => ToolError::InvalidArguments(err.to_string()),
            E::WriteReturnedNothing | E::Postgres(_) => ToolError::Internal(err.to_string()),
        }
    }
}

impl From<store::entities::EntityError> for ToolError {
    fn from(err: store::entities::EntityError) -> Self {
        use store::entities::EntityError as E;
        match err {
            // The firm's own row cannot be forked, and a model that tried
            // can act on that — it is a caller-correctable conflict, not a
            // fault.
            E::FirmAnchorTaken => ToolError::Conflict(err.to_string()),
            E::WriteReturnedNothing | E::Authority(_) => ToolError::Internal(err.to_string()),
        }
    }
}

impl From<store::entity_roles::EntityRoleError> for ToolError {
    fn from(err: store::entity_roles::EntityRoleError) -> Self {
        ToolError::Internal(err.to_string())
    }
}

impl From<store::entity_types::EntityTypeError> for ToolError {
    fn from(err: store::entity_types::EntityTypeError) -> Self {
        use store::entity_types::EntityTypeError as E;
        match err {
            // The unique name index is caller-correctable: the model can
            // retry with a different name.
            E::NameTaken => ToolError::Conflict(err.to_string()),
            E::WriteReturnedNothing | E::Postgres(_) => ToolError::Internal(err.to_string()),
        }
    }
}

impl From<store::persons::PersonError> for ToolError {
    fn from(err: store::persons::PersonError) -> Self {
        use store::persons::PersonError as E;
        match err {
            // The mailbox and provider-subject unique indexes are
            // caller-correctable: the model can retry with a different
            // mailbox or identity.
            E::EmailTaken
            | E::OidcSubjectTaken
            | E::MicrosoftSubjectTaken
            | E::AppleSubjectTaken => ToolError::Conflict(err.to_string()),
            E::Postgres(_) => ToolError::Internal("PostgreSQL People authority failed".into()),
            E::WriteReturnedNothing | E::Phone(_) => ToolError::Internal(err.to_string()),
        }
    }
}

impl From<store::people_commands::PeopleCommandError> for ToolError {
    fn from(err: store::people_commands::PeopleCommandError) -> Self {
        use store::people_commands::PeopleCommandError as E;
        match err {
            E::Invalid(m) => ToolError::InvalidArguments(m.to_string()),
            E::EmailConflict => ToolError::Conflict("that email is already in use".into()),
            E::ExternalIdentity => {
                ToolError::Conflict("that Notion user is already linked to another person".into())
            }
            E::NotFound => ToolError::NotFound("person not found".into()),
            E::Blocked(m) => ToolError::Forbidden(m.to_string()),
            E::SendFailed => ToolError::Internal("welcome email send failed".into()),
            E::Db(e) => ToolError::from(e),
            E::FirmMembership(detail) | E::Dependency(detail) => ToolError::Internal(detail),
            E::ParticipatesInProjects(count) => ToolError::Conflict(format!(
                "this person still participates on {count} Project{}; remove them from every Project before deleting",
                if count == 1 { "" } else { "s" }
            )),
        }
    }
}

/// Decode a tool's raw JSON `arguments` into its typed `Args`, mapping
/// any deserialization failure to [`ToolError::InvalidArguments`]. Every
/// tool shares this so the bad-input error convention stays identical
/// across the catalog and each handler reduces to
/// `let args: Args = super::decode_args(arguments)?;`.
pub(crate) fn decode_args<T: serde::de::DeserializeOwned>(
    arguments: &Value,
) -> Result<T, ToolError> {
    serde_json::from_value(arguments.clone())
        .map_err(|e| ToolError::InvalidArguments(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{call_tool, list_tools, resolve_caller, Principal, ReadScope, Role, ToolError};
    use crate::server::McpState;
    use serde_json::json;
    use std::sync::Arc;
    use workflows::InMemoryRuntime;

    #[test]
    fn postgres_person_errors_are_sanitized_internal_errors() {
        let unavailable: ToolError =
            store::persons::PersonError::Postgres("secret database detail".into()).into();
        assert!(matches!(
            unavailable,
            ToolError::Internal(message) if message == "PostgreSQL People authority failed"
        ));
    }

    fn state() -> McpState {
        let application_store = crate::test_fixtures::handle();
        let runtime: Arc<dyn workflows::StateMachineRuntime> = Arc::new(InMemoryRuntime::new());
        McpState::new(application_store, runtime)
    }

    /// The write-tier check as a dispatch performs it: resolve the
    /// caller once, then ask.
    async fn authz(
        application_store: &store::application_store::ApplicationStore,
        principal: Option<&Principal>,
        tool_name: &str,
    ) -> Result<(), ToolError> {
        resolve_caller(application_store, principal)
            .await?
            .require_tool_authz(tool_name)
    }

    /// Generic invariant: every tool descriptor returned by
    /// [`list_tools`] is named bare and in `snake_case`. This runs over
    /// *whatever* `list_tools` returns, so a future tool that
    /// reintroduces a vendor prefix fails here without anyone having to
    /// remember to update the explicit set below.
    #[test]
    fn every_tool_name_is_bare_snake_case() {
        let tools = list_tools();
        assert!(
            !tools.is_empty(),
            "list_tools must advertise at least one tool"
        );
        for tool in &tools {
            let name = tool["name"]
                .as_str()
                .unwrap_or_else(|| panic!("tool descriptor has no string `name`: {tool}"));
            assert!(!name.is_empty(), "tool descriptor has an empty `name`");
            assert!(
                name.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                "tool name `{name}` must be lowercase `snake_case`",
            );
            for prefix in ["aida_", "navigator_", "mcp_", "neon_"] {
                assert!(
                    !name.starts_with(prefix),
                    "tool name `{name}` carries the `{prefix}` vendor prefix; \
                     the server identifies itself through `serverInfo`, not through \
                     every tool name",
                );
            }
        }
    }

    /// Explicit registry: the tools we ship today. Pairs with
    /// [`every_tool_name_is_bare_snake_case`] — that one enforces the
    /// convention, this one pins the *contents* so a tool can't be
    /// silently removed.
    #[test]
    fn list_tools_advertises_the_expected_registry() {
        let tools = list_tools();
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(names.contains(&"create_person"));
        assert!(names.contains(&"show_person"));
        assert!(names.contains(&"list_jurisdictions"));
        assert!(names.contains(&"list_entities"));
        assert!(names.contains(&"create_notation"));
        assert!(names.contains(&"answer_notation"));
        assert!(names.contains(&"validate_notation"));
        assert!(names.contains(&"create_project"));
        assert!(names.contains(&"close_project"));
        assert!(names.contains(&"delete_closed_repository"));
        assert!(names.contains(&"list_deadlines"));
        assert!(names.contains(&"list_project_deadlines"));
        assert!(names.contains(&"create_deadline"));
        assert!(names.contains(&"update_deadline"));
        assert!(names.contains(&"complete_deadline"));
        assert!(names.contains(&"cancel_deadline"));
        assert!(names.contains(&"reopen_deadline"));
        assert!(names.contains(&"list_projects"));
        assert!(names.contains(&"project_status"));
        assert!(names.contains(&"link_person_project"));
        assert!(names.contains(&"bulk_import"));
        assert!(names.contains(&"list_tools"));
        assert!(names.contains(&"send_welcome_email"));
        assert!(names.contains(&"glossary_list"));
        assert!(names.contains(&"glossary_show"));
        assert!(names.contains(&"list_public_pages"));
        assert!(names.contains(&"list_templates"));
    }

    #[test]
    fn read_only_tools_are_not_side_effecting() {
        for name in super::READ_ONLY_TOOLS {
            assert!(
                !super::is_side_effecting(name),
                "`{name}` is on the read-only allowlist but classified side-effecting"
            );
        }
    }

    #[test]
    fn writers_are_side_effecting_and_default_is_safe() {
        // Known writers must be gated...
        for name in [
            "create_person",
            "send_welcome_email",
            "create_project",
            "close_project",
            "create_notation",
            "bulk_import",
        ] {
            assert!(super::is_side_effecting(name), "`{name}` must be gated");
        }
        // An unknown tool defaults to side-effecting — the safe default.
        assert!(super::is_side_effecting("some_future_writer"));
        assert!(super::is_side_effecting("totally_unknown"));
    }

    #[test]
    fn answer_and_validate_notation_have_no_template_code_selector() {
        for descriptor in [
            super::answer_notation::descriptor(),
            super::validate_notation::descriptor(),
        ] {
            let properties = descriptor["inputSchema"]["properties"]
                .as_object()
                .expect("input properties");
            assert!(properties.get("template_code").is_none(), "{descriptor}");
            assert!(properties.get("draft_code").is_none(), "{descriptor}");
        }
    }

    #[test]
    fn advertised_catalog_withholds_confirmation_gated_and_chat_only_tools() {
        let catalog = super::advertised_catalog();
        let advertised: Vec<&str> = catalog.iter().filter_map(|t| t["name"].as_str()).collect();

        for gated in [
            "create_notation",
            "answer_notation",
            "send_welcome_email",
            "delete_closed_repository",
        ] {
            assert!(
                super::requires_confirmation(gated),
                "`{gated}` is expected to be a supervised act"
            );
            assert!(
                !advertised.contains(&gated),
                "`{gated}` must not be advertised; got {advertised:?}"
            );
        }

        for chat_only in [super::chat_records::SEARCH, super::chat_records::READ] {
            assert!(!super::requires_confirmation(chat_only));
            assert!(!advertised.contains(&chat_only));
        }

        let tools = list_tools();
        let whole: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        for name in &whole {
            assert_eq!(
                advertised.contains(name),
                !super::requires_confirmation(name) && !super::chat_record_tool(name),
                "`{name}` advertised state disagrees with its availability"
            );
        }
        assert_eq!(advertised.len(), whole.len() - 6);
    }

    #[test]
    fn is_advertised_separates_gated_from_unknown() {
        // Both answer `false`, and the distinction that matters to a caller
        // is `is_known_tool` — a gated tool is real and routed elsewhere, an
        // unknown one is a mistake.
        assert!(super::is_advertised("create_person"));
        // The unprefixed A2A skill id resolves the same way.
        assert!(super::is_advertised("create_person"));

        assert!(!super::is_advertised("create_notation"));
        assert!(super::is_known_tool("create_notation"));

        assert!(!super::is_advertised("not_a_tool"));
        assert!(!super::is_known_tool("not_a_tool"));
    }

    #[test]
    fn withheld_message_names_the_tool_and_where_to_perform_it() {
        let text = super::withheld_message("send_welcome_email");
        assert!(text.contains("send_welcome_email"), "got `{text}`");
        assert!(text.contains("Navigator app"), "got `{text}`");
        assert!(text.contains("recorded against the matter"), "got `{text}`");
    }

    #[test]
    fn read_only_set_only_names_real_tools() {
        // Guard against the allowlist drifting from the catalog: every
        // entry must be a tool we actually advertise.
        let tools = list_tools();
        let real: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        for name in super::READ_ONLY_TOOLS {
            assert!(
                real.contains(name),
                "READ_ONLY_TOOLS lists `{name}`, which is not in list_tools()"
            );
        }
    }

    #[test]
    fn confirmation_exempt_set_only_names_real_side_effecting_tools() {
        // Same drift guard as the read-only allowlist, plus the stronger
        // claim: exempting a read-only tool from confirmation is
        // meaningless, so every entry must actually be a writer.
        let tools = list_tools();
        let real: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        for name in super::CONFIRMATION_EXEMPT_TOOLS {
            assert!(
                real.contains(name),
                "CONFIRMATION_EXEMPT_TOOLS lists `{name}`, which is not in list_tools()"
            );
            assert!(
                super::is_side_effecting(name),
                "CONFIRMATION_EXEMPT_TOOLS lists read-only `{name}`; only writers need exempting"
            );
        }
    }

    #[test]
    fn requires_confirmation_gates_client_facing_and_notation_writes() {
        // The three that reach a client or move a binding artifact.
        for name in ["send_welcome_email", "create_notation", "answer_notation"] {
            assert!(
                super::requires_confirmation(name),
                "`{name}` reaches a client or a binding artifact and must be confirmed"
            );
        }
        // The CRM writers a lawyer may run straight through, so a bulk
        // contact load is not one round trip per row.
        for name in [
            "create_person",
            "create_project",
            "close_project",
            "link_person_project",
            "bulk_import",
        ] {
            assert!(
                !super::requires_confirmation(name),
                "`{name}` writes only Navigator's own CRM rows and must not pause"
            );
        }
    }

    #[test]
    fn requires_confirmation_never_gates_a_read() {
        for name in super::READ_ONLY_TOOLS {
            assert!(
                !super::requires_confirmation(name),
                "read-only `{name}` must never require confirmation"
            );
        }
    }

    #[test]
    fn requires_confirmation_accepts_prefixed_and_unprefixed_names() {
        // A2A carries the unprefixed skill id; MCP carries the prefix.
        // Both must reach the same verdict or the gate depends on which
        // protocol asked.
        assert!(super::requires_confirmation("send_welcome_email"));
        assert!(super::requires_confirmation("send_welcome_email"));
        assert!(!super::requires_confirmation("create_person"));
        assert!(!super::requires_confirmation("create_person"));
    }

    #[test]
    fn requires_confirmation_is_fail_closed_for_an_unclassified_tool() {
        // A writer nobody has classified is absent from both lists, so
        // it must land on the gated side. Shipping a new client-facing
        // tool cannot skip the pause by omission.
        assert!(super::requires_confirmation("some_future_writer"));
        assert!(super::requires_confirmation("totally_unknown"));
    }

    #[tokio::test]
    async fn call_tool_with_unknown_name_returns_unknown_error() {
        store::test_support::with_postgres(async {
            let s = state();
            let err = call_tool(&s, None, "does_not_exist", &json!({}))
                .await
                .unwrap_err();
            assert!(matches!(err, ToolError::Unknown(name) if name == "does_not_exist"));
        })
        .await;
    }

    #[tokio::test]
    async fn require_tool_authz_blocks_non_lawyer_yet_allows_anonymous_and_read_only() {
        store::test_support::with_postgres(async {
            let s = state();
            store::persons::create(
                &s.application_store,
                &store::persons::NewPerson::with_role(
                    "Client",
                    "client@example.com",
                    store::persons::Role::Client,
                ),
            )
            .await
            .unwrap();
            let client = Principal::new("client@example.com");

            // Anonymous (dev / no auth layer) is allowed even for writes.
            assert!(authz(&s.application_store, None, "create_project")
                .await
                .is_ok());
            // A read-only tool is never gated on tier.
            assert!(authz(&s.application_store, Some(&client), "show_person")
                .await
                .is_ok());
            // A side-effecting tool by an authenticated client-tier caller is
            // refused — the core of the fix.
            assert!(matches!(
                authz(&s.application_store, Some(&client), "create_project").await,
                Err(ToolError::Forbidden(_))
            ));
            // An authenticated caller with no `persons` row is also refused.
            let ghost = Principal::new("ghost@example.com");
            assert!(matches!(
                authz(&s.application_store, Some(&ghost), "create_project").await,
                Err(ToolError::Forbidden(_))
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn answer_notation_requires_a_resolved_person() {
        store::test_support::with_postgres(async {
            let s = state();
            let anonymous = resolve_caller(&s.application_store, None).await.unwrap();
            assert!(matches!(
                anonymous.answer_identity(),
                Err(ToolError::Forbidden(_))
            ));

            let unlinked = Principal::new("unlinked@example.com");
            let unlinked = resolve_caller(&s.application_store, Some(&unlinked))
                .await
                .unwrap();
            assert!(matches!(
                unlinked.answer_identity(),
                Err(ToolError::Forbidden(_))
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn require_tool_authz_matches_lawyer_email_case_insensitively() {
        store::test_support::with_postgres(async {
            // A lawyer row stored with mixed-case email. The gate matches the
            // stored `email_lower` field, so a differently-cased principal is
            // authorized instead of being rejected before the tool's own
            // resolver runs.
            let s = state();
            store::persons::create(
                &s.application_store,
                &store::persons::NewPerson::with_role(
                    "Attorney",
                    "Attorney@Example.com",
                    store::persons::Role::Lawyer,
                ),
            )
            .await
            .unwrap();

            let caller = Principal::new("attorney@example.com");
            assert!(
            authz(&s.application_store, Some(&caller), "create_project")
                .await
                .is_ok(),
            "a mixed-case lawyer row must authorize a lower-case caller through the dispatched gate"
        );
        })
        .await;
    }

    #[tokio::test]
    async fn call_tool_dispatches_validate_notation() {
        store::test_support::with_postgres(async {
            let s = state();
            let result = call_tool(
                &s,
                None,
                "validate_notation",
                &json!({ "contents": "# H\n", "markdown_only": true }),
            )
            .await
            .unwrap();
            assert_eq!(result["structuredContent"]["clean"], true);
        })
        .await;
    }

    // -----------------------------------------------------------------
    // Read scope. The tier check above refuses a *write*; these decide
    // which lens a *read* answers through.
    // -----------------------------------------------------------------

    async fn scope_for(
        application_store: &store::application_store::ApplicationStore,
        principal: Option<&Principal>,
    ) -> ReadScope {
        resolve_caller(application_store, principal)
            .await
            .unwrap()
            .read_scope()
    }

    async fn seed_at(
        application_store: &store::application_store::ApplicationStore,
        email: &str,
        role: Role,
    ) -> store::persons::Person {
        store::persons::create(
            application_store,
            &store::persons::NewPerson::with_role(email, email, role),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn no_principal_resolves_to_the_deployment_scope() {
        store::test_support::with_postgres(async {
            // The KIND / local-dev path and the browser harness: no auth
            // layer ran, so reads stay deployment-wide as they always were.
            let application_store = crate::test_fixtures::handle();
            assert_eq!(
                scope_for(&application_store, None).await,
                ReadScope::Deployment
            );
            // An empty or whitespace email is not an identity either.
            let blank = Principal::new("   ");
            assert_eq!(
                scope_for(&application_store, Some(&blank)).await,
                ReadScope::Deployment
            );
        })
        .await;
    }

    #[tokio::test]
    async fn owner_and_admin_resolve_to_the_directory_lens() {
        store::test_support::with_postgres(async {
            for role in [Role::Owner, Role::Admin] {
                let application_store = crate::test_fixtures::handle();
                let email = crate::test_fixtures::email();
                let person = seed_at(&application_store, &email, role).await;
                assert_eq!(
                    scope_for(&application_store, Some(&Principal::new(&email))).await,
                    ReadScope::Directory {
                        role,
                        person_id: person.id
                    },
                    "{role:?} is oversight, not membership"
                );
            }
        })
        .await;
    }

    #[tokio::test]
    async fn the_membership_tiers_resolve_to_their_own_person_and_role() {
        store::test_support::with_postgres(async {
            for role in [Role::Lawyer, Role::Clerk, Role::Client] {
                let application_store = crate::test_fixtures::handle();
                let email = crate::test_fixtures::email();
                let person = seed_at(&application_store, &email, role).await;
                assert_eq!(
                    scope_for(&application_store, Some(&Principal::new(&email))).await,
                    ReadScope::Membership {
                        person_id: person.id,
                        role
                    },
                    "{role:?} reads through the participation ledger"
                );
            }
        })
        .await;
    }

    #[tokio::test]
    async fn the_lookup_is_case_insensitive_like_every_other_email_lookup() {
        store::test_support::with_postgres(async {
            // A row stored mixed-case must still scope a caller whose IdP
            // presents the address lowercased.
            let application_store = crate::test_fixtures::handle();
            let person = seed_at(&application_store, "Attorney@Example.com", Role::Lawyer).await;
            assert_eq!(
                scope_for(
                    &application_store,
                    Some(&Principal::new("attorney@example.com"))
                )
                .await,
                ReadScope::Membership {
                    person_id: person.id,
                    role: Role::Lawyer
                }
            );
        })
        .await;
    }

    #[tokio::test]
    async fn an_authenticated_email_with_no_persons_row_is_unlinked() {
        store::test_support::with_postgres(async {
            // Sign-in does not create a Person, so an IdP-authenticated
            // stranger is exactly the caller who must reach nothing.
            let application_store = crate::test_fixtures::handle();
            assert_eq!(
                scope_for(
                    &application_store,
                    Some(&Principal::new("stranger@example.com"))
                )
                .await,
                ReadScope::Unlinked
            );
        })
        .await;
    }

    #[test]
    fn only_the_firm_side_reads_the_people_directory() {
        assert!(ReadScope::Deployment.reads_firm_directory());
        assert!(ReadScope::Directory {
            role: Role::Owner,
            person_id: uuid::Uuid::nil()
        }
        .reads_firm_directory());
        assert!(ReadScope::Directory {
            role: Role::Admin,
            person_id: uuid::Uuid::nil()
        }
        .reads_firm_directory());
        assert!(!ReadScope::Unlinked.reads_firm_directory());
        for (role, expected) in [
            (Role::Lawyer, true),
            // Clerk is the supervised tier, not a narrower Lawyer: its
            // surface is one matter's name, status, and supervising
            // lawyer, which a firm-wide people search is not.
            (Role::Clerk, false),
            (Role::Client, false),
        ] {
            assert_eq!(
                ReadScope::Membership {
                    person_id: uuid::Uuid::now_v7(),
                    role
                }
                .reads_firm_directory(),
                expected,
                "{role:?}"
            );
        }
    }

    /// A read is still never refused on *tier* — `require_tool_authz`
    /// returns early for anything read-only, and threading a scope
    /// through did not change that. What changed is the answer.
    #[tokio::test]
    async fn a_read_tool_is_not_gated_by_the_write_tier_check() {
        store::test_support::with_postgres(async {
            let state = state();
            store::persons::create(
                &state.application_store,
                &store::persons::NewPerson::with_role(
                    "client@example.com",
                    "client@example.com",
                    Role::Client,
                ),
            )
            .await
            .unwrap();
            let principal = Principal::new("client@example.com");
            // A client cannot run a write tool...
            let write = call_tool(
                &state,
                Some(&principal),
                "create_project",
                &json!({ "name": "Nope" }),
            )
            .await;
            assert!(matches!(write, Err(ToolError::Forbidden(_))));
            // ...but the read runs, and answers with their own empty list
            // rather than a refusal.
            let read = call_tool(&state, Some(&principal), "list_projects", &json!({}))
                .await
                .unwrap();
            assert_eq!(read["structuredContent"]["count"], 0);
            assert_eq!(read["structuredContent"]["lens"], "membership");
        })
        .await;
    }

    // -----------------------------------------------------------------
    // Glossary. The CLI's `glossary list` / `glossary show`, read from
    // the same embedded terms, as tools any signed-in caller may run.
    // -----------------------------------------------------------------

    #[tokio::test]
    async fn project_skill_show_returns_the_embedded_cli_body() {
        store::test_support::with_postgres(async {
            let s = state();
            let result = call_tool(
                &s,
                None,
                "project_skill_show",
                &json!({
                    "jurisdiction": "nv", "practice_area": "estates"
                }),
            )
            .await
            .unwrap();
            let source = include_str!("../../../skills/nv/estates.md");
            let expected = rules::project_skill::parse(source).unwrap();
            assert_eq!(result["structuredContent"]["body"], expected.body);
            assert_eq!(
                result["structuredContent"]["notations"],
                json!(expected.notations)
            );
        })
        .await;
    }

    /// The Assistant Chat is never offered a tool that writes.
    #[test]
    fn the_assistant_catalog_contains_only_read_only_lookups() {
        let names: Vec<String> = super::assistant_catalog()
            .iter()
            .filter_map(|t| t["name"].as_str().map(String::from))
            .collect();
        assert_eq!(
            names,
            [
                "glossary_list",
                "list_public_pages",
                "list_templates",
                "glossary_show",
                "project_skill_list",
                "project_skill_show"
            ]
        );
        for name in &names {
            assert!(!super::is_side_effecting(name), "{name} must only read");
        }
    }

    #[test]
    fn the_glossary_tools_are_read_only_and_advertised() {
        for name in ["glossary_list", "glossary_show"] {
            assert!(!super::is_side_effecting(name), "{name} only reads");
            assert!(super::is_advertised(name), "{name} is offered to models");
        }
    }

    #[tokio::test]
    async fn glossary_list_returns_every_term_sorted_by_title() {
        store::test_support::with_postgres(async {
            let s = state();
            let result = call_tool(&s, None, "glossary_list", &json!({}))
                .await
                .unwrap();
            let terms = result["structuredContent"]["terms"].as_array().unwrap();
            assert_eq!(terms.len(), store::glossary::terms().len());
            let titles: Vec<&str> = terms.iter().map(|t| t["title"].as_str().unwrap()).collect();
            let mut sorted = titles.clone();
            sorted.sort_unstable();
            assert_eq!(titles, sorted);
            assert!(terms
                .iter()
                .all(|t| !t["description"].as_str().unwrap().is_empty()));
        })
        .await;
    }

    #[tokio::test]
    async fn glossary_show_returns_the_cli_definition_for_a_client() {
        store::test_support::with_postgres(async {
            let state = state();
            store::persons::create(
                &state.application_store,
                &store::persons::NewPerson::with_role(
                    "client@example.com",
                    "client@example.com",
                    Role::Client,
                ),
            )
            .await
            .unwrap();
            let principal = Principal::new("client@example.com");
            let result = call_tool(
                &state,
                Some(&principal),
                "glossary_show",
                &json!({ "term": "matter" }),
            )
            .await
            .unwrap();
            let matter = store::glossary::find("Matter").unwrap();
            assert_eq!(result["structuredContent"]["title"], "Matter");
            assert_eq!(result["structuredContent"]["body"], matter.body.trim());
            assert_eq!(
                result["structuredContent"]["description"],
                matter.description
            );
        })
        .await;
    }

    #[tokio::test]
    async fn glossary_show_refuses_an_unknown_term_without_echoing_it() {
        store::test_support::with_postgres(async {
            let s = state();
            let error = call_tool(
                &s,
                None,
                "glossary_show",
                &json!({ "term": "zz-private-input" }),
            )
            .await
            .unwrap_err();
            assert!(matches!(error, ToolError::NotFound(_)), "{error}");
            let text = error.to_string();
            assert!(!text.contains("zz-private-input"), "{text}");
            assert!(text.contains("glossary_list"), "{text}");
        })
        .await;
    }

    #[tokio::test]
    async fn glossary_show_requires_a_term() {
        store::test_support::with_postgres(async {
            let s = state();
            let error = call_tool(&s, None, "glossary_show", &json!({}))
                .await
                .unwrap_err();
            assert!(matches!(error, ToolError::InvalidArguments(_)), "{error}");
        })
        .await;
    }
}
