//! Axum-mounted MCP server. The router exposes a single `/mcp` POST
//! endpoint that speaks JSON-RPC 2.0 over HTTP — that's the
//! Streamable HTTP transport in the MCP spec, which `LibreChat`
//! understands out of the box.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Extension, Json, Router};
use serde_json::{json, Value};
use tracing::Instrument;
use workflows::StateMachineRuntime;

use crate::principal::Principal;
use crate::protocol::{codes, Request, Response, PROTOCOL_VERSION};
use crate::search::SearchBackends;
use crate::tools::{self, ToolError};

/// State the MCP router carries. Holds clones of the shared `Db`
/// (so inserts the model triggers land in the same database the
/// public website reads from) and the questionnaire runtime (so
/// the conversational notation tools drive the same state machine
/// the admin HTML form does).
#[derive(Clone)]
pub struct McpState {
    pub site_origin: String,
    /// The store. `persons` lives here, so every tool that resolves a
    /// person — and the lawyer-tier gate on the side-effecting tools —
    /// reads it.
    pub application_store: store::application_store::ApplicationStore,
    pub questionnaire_runtime: Arc<dyn StateMachineRuntime>,
    /// Object storage. `portal::bootstrap` always populates it; the
    /// `Option` is for test fixtures that exercise only the read-only
    /// tool set. The notation tools read template bodies from storage,
    /// so they refuse when it is absent.
    pub storage: Option<Arc<dyn cloud::StorageService>>,
    /// The outbound mailer, same `Arc` the JSON API routes hold — the
    /// `LoggingEmail`-wrapped service whose `send` writes the
    /// `sent_emails` audit row. `send_welcome_email` dispatches
    /// through `workflows::email::welcome::send_welcome` with it, which
    /// is how the agent door records what the API door records. `web`
    /// always populates it; the `Option` is for test fixtures that
    /// exercise only the tools that never send mail, and the tool
    /// refuses rather than sending unaudited when it is absent.
    pub email: Option<Arc<dyn workflows::EmailService>>,
    /// The source forge (GitHub today). `delete_closed_repository` is
    /// the only tool that reads it, and no deployment wires a live forge
    /// credential into this process yet — provisioning one is a separate,
    /// credentialed decision, so the `Option` stays `None` until it is made.
    /// The tool refuses cleanly rather than panicking when it is absent.
    pub forge: Option<Arc<dyn cloud::ForgeService>>,
    /// The post-questionnaire workflow drive. `answer_notation` hands a
    /// questionnaire that has just reached END to it, so the agent door
    /// begins a notation's workflow exactly as the lawyer's form walk and
    /// the REST command boundary do — the drive itself lives in the host,
    /// which owns document rendering (see
    /// `workflows::post_questionnaire`). `portal::bootstrap` always
    /// populates it; the `Option` is for test fixtures exercising tools that
    /// never complete a questionnaire, and the tool reports the
    /// questionnaire complete with its workflow *not* started rather than
    /// claiming a start that did not happen.
    pub post_questionnaire: Option<Arc<dyn workflows::PostQuestionnaireDrive>>,
    /// The private legal-search backends (`CourtListener`, `Descrybe`) the
    /// sandbox search tools dispatch through. `portal::bootstrap` builds
    /// them from environment configuration; the `Option` is for test
    /// fixtures that exercise only the non-search tools. A tool whose
    /// backends are absent degrades its searches to "search unavailable"
    /// rather than failing boot or the calling session.
    pub search: Option<SearchBackends>,
}

impl McpState {
    #[must_use]
    pub fn new(
        application_store: store::application_store::ApplicationStore,
        questionnaire_runtime: Arc<dyn StateMachineRuntime>,
    ) -> Self {
        Self {
            site_origin: tools::list_templates::public_site_href(),
            application_store,
            questionnaire_runtime,
            storage: None,
            email: None,
            forge: None,
            post_questionnaire: None,
            search: None,
        }
    }
}

/// Build an `axum::Router` that hosts the MCP endpoint. The caller
/// can either serve this directly (standalone `mcp` binary) or merge
/// it into the web router (embedded mode).
pub fn build_router(state: McpState) -> Router {
    Router::new()
        .route(
            "/mcp",
            post(rpc_handler).get(|| async { StatusCode::METHOD_NOT_ALLOWED }),
        )
        .with_state(state)
}

/// Restricts the catalog to formation and discovery for a client account or a `ChatGPT` OAuth token.
#[derive(Clone)]
pub struct PersonalCatalog;

pub(crate) fn personal_tool(name: &str) -> bool {
    matches!(
        name,
        tools::formation::START
            | tools::formation::STEP
            | tools::formation::ANSWER
            | "list_projects"
            | "list_templates"
            | "notation_handoff"
            | "list_public_pages"
            | "glossary_list"
            | "glossary_show"
            | "search_project_records"
            | "read_project_document"
    )
}

async fn rpc_handler(
    State(state): State<McpState>,
    principal: Option<Extension<Principal>>,
    personal: Option<Extension<PersonalCatalog>>,
    body: String,
) -> impl IntoResponse {
    let principal = principal.map(|Extension(p)| p);
    let response = match parse_request(&body) {
        Ok(request) if request.id.is_none() => return StatusCode::ACCEPTED.into_response(),
        Ok(request) => dispatch(&state, principal.as_ref(), &request, personal.is_some()).await,
        Err(response) => *response,
    };
    (StatusCode::OK, Json(serialize(response))).into_response()
}

/// Public protocol discovery cannot execute tools or read Firm instructions.
#[must_use]
pub fn public_discovery(body: &str) -> impl IntoResponse {
    let request = match parse_request(body) {
        Ok(request) => request,
        Err(response) => return Json(serialize(*response)).into_response(),
    };
    let Some(id) = request.id else {
        return StatusCode::ACCEPTED.into_response();
    };
    let response = match request.method.as_str() {
        "initialize" => initialize(id, true),
        "tools/list" => Response::ok(
            id,
            json!({"tools": tools::advertised_catalog().into_iter()
                .filter(|tool| tool["name"].as_str().is_some_and(personal_tool))
                .collect::<Vec<_>>() }),
        ),
        "ping" => Response::ok(id, json!({})),
        _ => return StatusCode::UNAUTHORIZED.into_response(),
    };
    Json(serialize(response)).into_response()
}

fn parse_request(body: &str) -> Result<Request, Box<Response>> {
    // One typed parse: serde_json's own error classification distinguishes
    // malformed JSON (syntax/EOF → PARSE_ERROR) from well-formed JSON that
    // doesn't match the Request shape (data → INVALID_REQUEST).
    let request: Request = serde_json::from_str(body).map_err(|error| {
        let parse_error = error.is_syntax() || error.is_eof();
        let code = if parse_error {
            codes::PARSE_ERROR
        } else {
            codes::INVALID_REQUEST
        };
        let label = if parse_error {
            "parse error"
        } else {
            "invalid request"
        };
        Box::new(Response::err(
            Value::Null,
            code,
            format!("{label}: {error}"),
        ))
    })?;
    if request.jsonrpc != "2.0" {
        return Err(Box::new(Response::err(
            request.id.unwrap_or(Value::Null),
            codes::INVALID_REQUEST,
            "jsonrpc must be exactly \"2.0\"",
        )));
    }
    Ok(request)
}

fn initialize(id: Value, formation: bool) -> Response {
    let mut instructions = tools::list_templates::site_instructions();
    instructions.push_str(
        " Use the navigator CLI on the user's machine to sync Project checkouts and render PDFs. \
         Verify the CLI account and host with navigator site whoami before accessing Project data.",
    );
    if formation {
        instructions.push_str(" For Nevada LLC Formation, offer a personal Project or a participating client Project. Use list_projects to help choose, then start_formation. If a tool returns project_approval_required, show the Navigator link and retry after the user approves the Project. Ask each returned question in this chat and save the user's reply with answer_formation. Return the authenticated draft PDF for the user to review. Lawyer review is optional. Legal advice requires an active retainer for the matter. Use notation_handoff for other Notation work: give the user a link to sign in to Navigator for that Project. A lawyer reviews and approves any signature request in Navigator.");
    }

    initialize_with_instructions(id, &instructions)
}

fn initialize_with_instructions(id: Value, instructions: &str) -> Response {
    Response::ok(
        id,
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "navigator-mcp",
                "version": env!("CARGO_PKG_VERSION")
            },
            "instructions": instructions,
        }),
    )
}

async fn initialize_firm(state: &McpState, id: Value, firm: uuid::Uuid) -> Response {
    let instructions = async {
        let pg = state.application_store.postgres().await.map_err(|_| ())?;
        store::firm_assumptions::current(&pg, firm, store::firm_assumptions::MCP_INSTRUCTIONS)
            .await
            .map_err(|_| ())
    }
    .await;
    match instructions {
        Ok(Some(record)) => initialize_with_instructions(
            id,
            record.value.as_str().unwrap_or_default(),
        ),
        Ok(None) => initialize_with_instructions(
            id,
            "Use the Navigator tools for authorized Firm records. Keep all email drafts for lawyer review.",
        ),
        Err(()) => Response::err(id, codes::INTERNAL_ERROR, "Firm instructions are unavailable"),
    }
}

fn serialize(resp: Response) -> Value {
    // `Response` serializes infallibly — it's plain owned data.
    serde_json::to_value(resp).expect("Response is always serializable")
}

async fn dispatch(
    state: &McpState,
    principal: Option<&Principal>,
    req: &Request,
    personal: bool,
) -> Response {
    let id = req.id.clone().unwrap_or(Value::Null);
    match req.method.as_str() {
        "initialize" => match principal.and_then(|p| p.firm_id).filter(|_| !personal) {
            Some(firm) => initialize_firm(state, id, firm).await,
            None => initialize(id, personal),
        },
        // The advertised catalog, NOT the whole one: the confirmation-gated
        // tools are withheld from every model client. See
        // `tools::advertised_catalog` for why the two differ.
        "tools/list" => {
            let mut catalog = tools::advertised_catalog();
            if principal.is_some_and(|p| p.firm_id.is_some()) {
                catalog.retain(|tool| tool["name"].as_str().is_some_and(tools::firm_tool));
            }
            if principal.is_none_or(|p| p.firm_id.is_none()) {
                catalog.retain(|tool| !tool["name"].as_str().is_some_and(tools::firm_record_tool));
            }
            if personal {
                catalog.retain(|tool| tool["name"].as_str().is_some_and(personal_tool));
                for tool in &mut catalog {
                    tool["securitySchemes"] =
                        json!([{"type":"oauth2","scopes":["navigator.formation"]}]);
                }
            }
            Response::ok(id, json!({"tools":catalog}))
        }
        "tools/call" => handle_tools_call(state, principal, id, &req.params, personal).await,
        "ping" => Response::ok(id, json!({})),
        other => Response::err(
            id,
            codes::METHOD_NOT_FOUND,
            format!("method not found: {other}"),
        ),
    }
}

async fn handle_tools_call(
    state: &McpState,
    principal: Option<&Principal>,
    id: Value,
    params: &Value,
    personal: bool,
) -> Response {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Response::err(id, codes::INVALID_PARAMS, "`name` is required");
    };
    let arguments = if personal && name == "list_projects" {
        json!({"participating_only":true})
    } else {
        params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}))
    };
    // An unknown name is client input. Only catalog identifiers belong in telemetry.
    let tool_label = if tools::is_known_tool(name) {
        name
    } else {
        "unknown"
    };
    // The one instrumented chokepoint for every `/mcp` tool call — the direct
    // counterpart to the A2A audit span, so the shared tool catalog is observable
    // on both protocol surfaces. Identifiers and counts only: the span and the
    // metric carry the tool NAME and the OUTCOME enum, never `arguments` (which
    // can hold a client name, email, or answer body) and never the result body.
    let result = tools::dispatch_single(
        state,
        principal,
        name,
        &arguments,
        !personal || personal_tool(name),
        false,
    )
    .instrument(tracing::info_span!("mcp.tool.call", tool = tool_label))
    .await;
    telemetry::record_mcp_tool_called(tool_label, tool_call_outcome(&result));

    match result {
        Ok(value) => Response::ok(id, value),
        Err(e) => {
            tracing::warn!(tool = tool_label, "mcp tool call failed");
            Response::ok(id, tool_error_payload(&e))
        }
    }
}

/// Map a tool-call result to its telemetry `outcome` label. Pure, so the
/// classification is unit-tested without a live meter; the label is an enum
/// string ([`telemetry::mcp_outcome`]), never the error text or the result body.
fn tool_call_outcome(result: &Result<Value, ToolError>) -> &'static str {
    if result.is_ok() {
        telemetry::mcp_outcome::OK
    } else {
        telemetry::mcp_outcome::ERROR
    }
}

/// MCP convention: tool-level failures are NOT JSON-RPC errors. They
/// ride on `result` with `isError: true` so the model can read the
/// failure text and recover.
fn tool_error_payload(err: &ToolError) -> Value {
    json!({
        "isError": true,
        "content": [{
            "type": "text",
            "text": err.to_string()
        }]
    })
}

#[cfg(test)]
mod tests {
    use super::{
        build_router, initialize, parse_request, personal_tool, public_discovery, serialize,
        tool_call_outcome, McpState,
    };
    use crate::protocol::codes;
    use crate::tools::ToolError;
    use axum::body::{to_bytes, Body};
    use axum::http::{Request, StatusCode};
    use axum::response::IntoResponse as _;
    use serde_json::{json, Value};
    use std::sync::Arc;
    use tower::ServiceExt;
    use workflows::InMemoryRuntime;

    fn state(application_store: &store::application_store::ApplicationStore) -> McpState {
        McpState::new(application_store.clone(), Arc::new(InMemoryRuntime::new()))
    }

    async fn call(router: axum::Router, body: Value) -> (StatusCode, Value) {
        call_as(router, None, body).await
    }

    /// [`call`] as the authenticated `principal`; an empty body reads as null.
    async fn call_as(
        router: axum::Router,
        principal: Option<&str>,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        if let Some(email) = principal {
            req.extensions_mut().insert(crate::Principal::new(email));
        }
        let resp = router.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, body)
    }

    /// A lawyer-tier caller, whom the HTTP door admits to the CRM writers.
    async fn lawyer(application_store: &store::application_store::ApplicationStore) -> String {
        let email = crate::test_fixtures::email();
        store::persons::create(
            application_store,
            &store::persons::NewPerson::with_role(
                crate::test_fixtures::person_name(),
                email.clone(),
                store::persons::Role::Lawyer,
            ),
        )
        .await
        .unwrap();
        email
    }

    #[test]
    fn initialize_guides_clients_to_the_local_cli() {
        for formation in [false, true] {
            let response = serialize(initialize(json!(1), formation));
            let instructions = response["result"]["instructions"].as_str().unwrap();
            assert!(instructions.contains("navigator CLI on the user's machine"));
            assert!(instructions.contains("navigator site whoami"));
        }
    }

    #[tokio::test]
    async fn initialize_returns_protocol_version_and_server_info() {
        store::test_support::with_postgres(async {
            let router = build_router(state(&crate::test_fixtures::handle()));
            let (status, body) = call(
                router,
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {}
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["jsonrpc"], "2.0");
            assert_eq!(body["id"], 1);
            assert_eq!(body["result"]["protocolVersion"], "2025-06-18");
            assert_eq!(body["result"]["serverInfo"]["name"], "navigator-mcp");
            assert!(body["result"]["capabilities"]["tools"].is_object());
            let instructions = body["result"]["instructions"].as_str().unwrap();
            assert!(instructions.contains("neonlaw.com") || instructions.contains("Navigator"));
            assert!(instructions.contains("/lawyers"));
            assert!(instructions.contains("representing themselves"));
        })
        .await;
    }

    /// `tools/list` serves the advertised catalog and excludes supervised tools.
    ///
    /// Asserting the absent set is the point: a test that only checks what IS
    /// listed stays green when a supervised act is served by mistake.
    #[tokio::test]
    async fn tools_list_withholds_the_confirmation_gated_tools() {
        store::test_support::with_postgres(async {
            let router = build_router(state(&crate::test_fixtures::handle()));
            let (_, body) = call(
                router,
                json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            )
            .await;
            let tools = body["result"]["tools"].as_array().unwrap();
            let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();

            for gated in ["create_notation", "answer_notation", "send_welcome_email"] {
                assert!(
                !names.contains(&gated),
                "`{gated}` is a supervised act and must not be advertised on /mcp; got {names:?}"
            );
            }

            for offered in [
                "create_person",
                "show_person",
                "list_jurisdictions",
                "list_entities",
                "validate_notation",
                "list_deadlines",
                "list_project_deadlines",
                "create_deadline",
                "update_deadline",
                "complete_deadline",
                "cancel_deadline",
                "reopen_deadline",
                "create_project",
                "close_project",
                "list_projects",
                "project_status",
                "link_person_project",
                "list_tools",
                "bulk_import",
                "glossary_list",
                "list_public_pages",
                "list_templates",
                "glossary_show",
                "project_skill_list",
                "project_skill_show",
                "search_case_law",
                "search_legal_aid",
            ] {
                assert!(
                    names.contains(&offered),
                    "`{offered}` missing; got {names:?}"
                );
            }

            for name in &names {
                assert!(
                    !name.starts_with("aida_"),
                    "`{name}` still carries the retired vendor prefix"
                );
            }
        })
        .await;
    }

    async fn listed_tool_names(router: axum::Router) -> Vec<String> {
        let (status, body) = call(
            router,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn tools_list_matches_the_advertised_catalog() {
        store::test_support::with_postgres(async {
            let router = build_router(state(&crate::test_fixtures::handle()));
            let firm_record_names = [
                "attorney_rate",
                "complete_verified_work",
                "edit_time",
                "list_docket_entries",
                "list_overdue_work",
                "list_time",
                "project_portal_link",
                "record_docket_entry",
                "record_time",
            ];
            let names = listed_tool_names(router.clone()).await;
            let expected: Vec<_> = crate::tools::list_tools()
                .iter()
                .filter_map(|tool| tool["name"].as_str())
                .filter(|name| crate::tools::is_advertised(name))
                .filter(|name| !firm_record_names.contains(name))
                .map(str::to_owned)
                .collect();
            assert_eq!(names, expected);
            assert!(
                crate::tools::list_tools().len() > expected.len(),
                "the served catalog must be strictly narrower than the whole one"
            );

            let mut principal = crate::Principal::new("connector@example.test");
            principal.firm_id = Some(uuid::Uuid::new_v4());
            let mut names = listed_tool_names(router.layer(axum::Extension(principal))).await;
            names.sort_unstable();
            let mut expected: Vec<_> = [
                "add_matter_note",
                "create_person",
                "create_project",
                "list_projects",
            ]
            .into_iter()
            .chain(firm_record_names)
            .collect();
            expected.sort_unstable();
            assert_eq!(names, expected);
        })
        .await;
    }

    #[tokio::test]
    async fn tools_call_list_templates_clarifies_work_in_progress() {
        store::test_support::with_postgres(async {
        let db = crate::test_fixtures::handle();
        let actor = lawyer(&db).await;
        let router = build_router(state(&db));
        let (status, body) = call_as(
            router, Some(&actor),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "list_templates",
                    "arguments": { "intent": "create a work in progress" }
                }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["result"]["structuredContent"],
            json!({
                "clarification": "Do you want a Work In Progress summary for a matter, or do you want to record time or a cost?"
            })
        );
    }).await;
    }

    /// Naming a gated tool anyway is refused *before* dispatch, with a
    /// message routing the caller to where the approval is recorded.
    #[tokio::test]
    async fn tools_call_refuses_a_gated_tool_without_dispatching() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let router = build_router(state(&application_store));
            let (_, body) = call(
                router,
                json!({
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": {
                        "name": "create_notation",
                        "arguments": { "template": "anything" }
                    }
                }),
            )
            .await;
            assert_eq!(body["result"]["isError"], true);
            let text = body["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("create_notation"), "got `{text}`");
            assert!(text.contains("Navigator app"), "got `{text}`");
            assert!(text.contains("approval"), "got `{text}`");
        })
        .await;
    }

    /// The refusal is not the unknown-tool answer. An unrecognized name
    /// still falls through to `call_tool` and comes back as unknown, so
    /// "gated" and "no such tool" stay distinguishable to a caller.
    #[tokio::test]
    async fn tools_call_still_reports_an_unknown_tool_as_unknown() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let router = build_router(state(&application_store));
            let (_, body) = call(
                router,
                json!({
                    "jsonrpc": "2.0",
                    "id": 5,
                    "method": "tools/call",
                    "params": { "name": "not_a_tool", "arguments": {} }
                }),
            )
            .await;
            assert_eq!(body["result"]["isError"], true);
            let text = body["result"]["content"][0]["text"].as_str().unwrap();
            assert!(
                !text.contains("Navigator app"),
                "unknown must not read as a gated refusal; got `{text}`"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn tools_call_create_person_inserts_a_row() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let caller = lawyer(&application_store).await;
            let router = build_router(state(&application_store));
            let (_, body) = call_as(
                router,
                Some(&caller),
                json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {
                        "name": "create_person",
                        "arguments": { "name": "Libra", "email": "libra@example.com" }
                    }
                }),
            )
            .await;
            assert_ne!(body["result"]["isError"].as_bool(), Some(true));
            assert_eq!(body["result"]["structuredContent"]["name"], "Libra");

            let rows = store::persons::list_directory(&application_store)
                .await
                .unwrap();
            assert!(rows.iter().any(|row| row.email == "libra@example.com"));
        })
        .await;
    }

    #[tokio::test]
    async fn tools_call_show_person_returns_an_existing_row() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let caller = lawyer(&application_store).await;
            let router = build_router(state(&application_store));
            // Seed via the create tool so the test exercises both surfaces.
            let (_, _) = call_as(
                router.clone(),
                Some(&caller),
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "create_person",
                        "arguments": { "name": "Libra", "email": "libra@example.com" }
                    }
                }),
            )
            .await;
            let owner = store::persons::create(
                &application_store,
                &store::persons::NewPerson::with_role(
                    "Directory owner",
                    "owner@example.invalid",
                    store::persons::Role::Owner,
                ),
            )
            .await
            .unwrap();
            let (_, body) = call_as(
                router,
                Some(&owner.email),
                json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {
                        "name": "show_person",
                        "arguments": { "email": "libra@example.com" }
                    }
                }),
            )
            .await;
            assert_ne!(body["result"]["isError"].as_bool(), Some(true));
            assert_eq!(body["result"]["structuredContent"]["count"], 1);
            assert_eq!(
                body["result"]["structuredContent"]["persons"][0]["name"],
                "Libra"
            );
            assert_eq!(
                body["result"]["structuredContent"]["persons"][0]["email"],
                "libra@example.com"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn tools_call_list_jurisdictions_returns_seeded_rows() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            store::jurisdictions::create(
                &application_store,
                &store::jurisdictions::NewJurisdiction::new("Nevada", "NV", "state"),
            )
            .await
            .unwrap();

            let router = build_router(state(&application_store));
            let caller = lawyer(&application_store).await;
            let (_, body) = call_as(
                router,
                Some(&caller),
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "list_jurisdictions",
                        "arguments": {}
                    }
                }),
            )
            .await;
            assert_ne!(body["result"]["isError"].as_bool(), Some(true));
            assert_eq!(body["result"]["structuredContent"]["count"], 1);
            assert_eq!(
                body["result"]["structuredContent"]["jurisdictions"][0]["code"],
                "NV"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn tools_call_with_unknown_tool_returns_iserror_result() {
        store::test_support::with_postgres(async {
            let router = build_router(state(&crate::test_fixtures::handle()));
            let (_, body) = call(
                router,
                json!({
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": { "name": "does_not_exist", "arguments": {} }
                }),
            )
            .await;
            // MCP convention: tool failure is a result with isError=true,
            // not a JSON-RPC error envelope.
            assert!(body.get("error").is_none());
            assert_eq!(body["result"]["isError"], true);
            assert!(body["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("does_not_exist"));
        })
        .await;
    }

    #[tokio::test]
    async fn tools_call_with_missing_name_param_is_invalid_params() {
        store::test_support::with_postgres(async {
            let router = build_router(state(&crate::test_fixtures::handle()));
            let (_, body) = call(
                router,
                json!({
                    "jsonrpc": "2.0",
                    "id": 5,
                    "method": "tools/call",
                    "params": {}
                }),
            )
            .await;
            assert_eq!(body["error"]["code"], -32602);
        })
        .await;
    }

    #[tokio::test]
    async fn tools_call_with_invalid_arguments_is_iserror_result() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let caller = lawyer(&application_store).await;
            let router = build_router(state(&application_store));
            let (_, body) = call_as(
                router,
                Some(&caller),
                json!({
                    "jsonrpc": "2.0",
                    "id": 6,
                    "method": "tools/call",
                    "params": {
                        "name": "create_person",
                        "arguments": { "name": "", "email": "libra@example.com" }
                    }
                }),
            )
            .await;
            assert_eq!(body["result"]["isError"], true);
            assert!(body["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("invalid arguments"));
        })
        .await;
    }

    #[tokio::test]
    async fn unknown_method_returns_method_not_found_error() {
        store::test_support::with_postgres(async {
            let router = build_router(state(&crate::test_fixtures::handle()));
            let (_, body) = call(
                router,
                json!({ "jsonrpc": "2.0", "id": 7, "method": "bogus" }),
            )
            .await;
            assert_eq!(body["error"]["code"], -32601);
            assert!(body["error"]["message"].as_str().unwrap().contains("bogus"));
        })
        .await;
    }

    #[tokio::test]
    async fn jsonrpc_version_must_be_exactly_2_0() {
        store::test_support::with_postgres(async {
            let router = build_router(state(&crate::test_fixtures::handle()));
            let (_, body) = call(
                router,
                json!({ "jsonrpc": "1.0", "id": 8, "method": "ping" }),
            )
            .await;
            assert_eq!(body["error"]["code"], -32600);
        })
        .await;
    }

    #[tokio::test]
    async fn malformed_json_body_returns_parse_error() {
        store::test_support::with_postgres(async {
            let router = build_router(state(&crate::test_fixtures::handle()));
            let req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from("{ not json"))
                .unwrap();
            let resp = router.oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"]["code"], -32700);
        })
        .await;
    }

    #[tokio::test]
    async fn ping_method_returns_empty_result() {
        store::test_support::with_postgres(async {
            let router = build_router(state(&crate::test_fixtures::handle()));
            let (_, body) = call(
                router,
                json!({ "jsonrpc": "2.0", "id": 9, "method": "ping" }),
            )
            .await;
            assert_eq!(body["result"], json!({}));
        })
        .await;
    }

    #[tokio::test]
    async fn a_notification_is_accepted_without_a_response_body() {
        store::test_support::with_postgres(async {
            let router = build_router(state(&crate::test_fixtures::handle()));
            let (status, body) = call(
                router,
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            )
            .await;
            // No `id` in the request: JSON-RPC sends no response to answer.
            assert_eq!(status, StatusCode::ACCEPTED);
            assert_eq!(body, Value::Null);
        })
        .await;
    }

    #[test]
    fn tool_call_outcome_maps_ok_and_error_to_enum_labels() {
        let ok: Result<Value, ToolError> = Ok(json!({"done": true}));
        assert_eq!(tool_call_outcome(&ok), "ok");

        let err: Result<Value, ToolError> = Err(ToolError::Unknown("nope".into()));
        assert_eq!(tool_call_outcome(&err), "error");
    }

    #[test]
    fn malformed_json_parses_as_parse_error() {
        let err = parse_request("{not json").unwrap_err();
        assert_eq!(err.error.as_ref().unwrap().code, codes::PARSE_ERROR);
        assert!(err.error.unwrap().message.starts_with("parse error:"));
    }

    #[test]
    fn well_formed_json_with_the_wrong_shape_is_an_invalid_request() {
        // Well-formed JSON that is not a JSON-RPC request object: the
        // single typed parse must still classify it as INVALID_REQUEST,
        // not PARSE_ERROR.
        let err = parse_request(r#"{"no": "method field"}"#).unwrap_err();
        assert_eq!(err.error.as_ref().unwrap().code, codes::INVALID_REQUEST);
        assert!(err.error.unwrap().message.starts_with("invalid request:"));
    }

    #[test]
    fn a_valid_request_parses_with_its_fields_intact() {
        let request =
            parse_request(r#"{"jsonrpc":"2.0","id":7,"method":"tools/list","params":{}}"#).unwrap();
        assert_eq!(request.method, "tools/list");
        assert_eq!(request.id, Some(json!(7)));
    }

    #[test]
    fn error_responses_keep_the_json_rpc_envelope_shape() {
        let err = parse_request("not json at all").unwrap_err();
        assert_eq!(err.jsonrpc, "2.0");
        assert_eq!(err.id, Value::Null);
        assert!(err.result.is_none());
        let error = err.error.as_ref().unwrap();
        assert_eq!(error.code, codes::PARSE_ERROR);
        assert!(!error.message.is_empty());
        assert!(error.data.is_none());
    }

    async fn discover(body: &str) -> (StatusCode, Value) {
        let response = public_discovery(body).into_response();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 256 * 1024).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn public_discovery_lists_only_personal_tools_and_executes_nothing() {
        let (status, body) = discover(r#"{"jsonrpc":"2.0","id":7,"method":"initialize"}"#).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("start_formation"));
        let (_, body) = discover(r#"{"jsonrpc":"2.0","id":8,"method":"tools/list"}"#).await;
        let names: Vec<&str> = body["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(names.contains(&"start_formation") && names.contains(&"glossary_show"));
        assert!(names.iter().all(|name| personal_tool(name)), "{names:?}");
        assert!(!personal_tool("create_person"));
        let (status, body) = discover(r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#).await;
        assert_eq!((status, &body["result"]), (StatusCode::OK, &json!({})));
        let call =
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"list_projects"}}"#;
        assert_eq!(discover(call).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(
            discover(r#"{"jsonrpc":"2.0","method":"ping"}"#).await.0,
            StatusCode::ACCEPTED
        );
        let (status, body) = discover("{not json").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["error"]["code"], codes::PARSE_ERROR);
    }

    #[tokio::test]
    async fn a_firm_connector_reads_its_own_instructions_and_a_personal_one_its_own_catalog() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let state = state(&m.db);
            let start: crate::protocol::Request =
                serde_json::from_value(json!({"jsonrpc":"2.0","id":1,"method":"initialize"}))
                    .unwrap();
            let mut principal = crate::Principal::new(m.email.clone());
            principal.firm_id = Some(m.firm);
            let greet =
                async || serialize(super::dispatch(&state, Some(&principal), &start, false).await);
            assert!(greet().await["result"]["instructions"]
                .as_str()
                .unwrap()
                .contains("authorized Firm records"));

            sqlx::query("UPDATE person_firm_role SET is_principal=true WHERE person_id=$1")
                .bind(m.lawyer)
                .execute(m.pg.pool())
                .await
                .unwrap();
            store::firm_assumptions::set(
                &m.pg,
                m.firm,
                m.lawyer,
                &store::firm_assumptions::NewFirmAssumption {
                    key: store::firm_assumptions::MCP_INSTRUCTIONS.into(),
                    value: json!("Answer in plain English."),
                    reason: None,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                greet().await["result"]["instructions"],
                "Answer in plain English."
            );
            store::test_support::hide_table(&m.pg, "firm_assumption").await;
            let failed = greet().await;
            assert_eq!(failed["error"]["code"], codes::INTERNAL_ERROR);
            store::test_support::restore_table(&m.pg, "firm_assumption").await;

            let personal =
                build_router(state.clone()).layer(axum::Extension(super::PersonalCatalog));
            let (_, listed) = call(
                personal.clone(),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            )
            .await;
            let tools = listed["result"]["tools"].as_array().unwrap();
            assert!(!tools.is_empty());
            for tool in tools {
                assert!(personal_tool(tool["name"].as_str().unwrap()));
                assert_eq!(tool["securitySchemes"][0]["type"], "oauth2");
            }
            let (_, listed) = call_as(
                personal,
                Some(&m.email),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
                    "params":{"name":"list_projects"}}),
            )
            .await;
            assert_eq!(listed["result"]["structuredContent"]["count"], 1);
        })
        .await;
    }

    #[tokio::test]
    async fn the_endpoint_takes_no_get_and_a_call_without_arguments_names_what_is_missing() {
        store::test_support::with_postgres(async {
            let db = crate::test_fixtures::handle();
            let email = lawyer(&db).await;
            let router = build_router(state(&db));
            let get = Request::builder().uri("/mcp").body(Body::empty()).unwrap();
            let refused = router.clone().oneshot(get).await.unwrap();
            assert_eq!(refused.status(), StatusCode::METHOD_NOT_ALLOWED);
            let (_, body) = call_as(
                router,
                Some(&email),
                json!({"jsonrpc":"2.0","id":4,"method":"tools/call",
                    "params":{"name":"show_person"}}),
            )
            .await;
            assert_eq!(body["result"]["isError"], true);
        })
        .await;
    }
}
