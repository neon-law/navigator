//! OpenAPI 3.1 description of the JSON `/app/api/*` surface.
//!
//! Hand-curated rather than generated so the schema stays
//! deliberately small and free of toolchain ceremony — each entity
//! we expose ends up as one short `components.schemas` entry. When
//! the API grows enough to justify it, a future commit can swap
//! this for a `utoipa`-derived doc without changing the wire path.
//!
//! Scope: this document covers the JSON endpoints under `/app/api/*`.
//! Every operation requires OIDC authentication — either a
//! browser session cookie (`navigator_session`) issued by the OAuth
//! flow at `/auth/login`, or an upstream-validated JWT / Google OAuth
//! bearer token. The MCP endpoint at `/mcp` is JSON-RPC over HTTP
//! (not REST) and is intentionally NOT documented here — Swagger UI's
//! "Try it out" affordance would mislead callers and risks leaking
//! bearer tokens pasted into a static UI. MCP clients should consult
//! the MCP specification directly.
//!
//! Drift between this document and `api::routes()` is asserted by
//! `web/tests/openapi_drift.rs` at `(method, path)` granularity.
//!
//! # API versioning: `/app/api` is the pre-1.0 contract
//!
//! The surface is mounted unversioned at `/app/api`, not `/app/api/v1`. That is
//! a deliberate, current decision: while the app is pre-1.0 the `/app/api`
//! paths are the working contract and may still change shape as
//! resources move onto the command boundary (issue #355). It is not an
//! oversight and no `/app/api/v1` alias exists.
//!
//! Once the contract is depended on externally, a **breaking** change to
//! any documented request/response (a removed field, a renamed path, a
//! narrowed type) requires an explicit versioning decision — introduce
//! `/app/api/v1` and serve both for a deprecation window — rather than
//! silently changing the wire format under the existing `/app/api` path.
//! Additive, backward-compatible changes (a new optional field, a new
//! endpoint) stay on `/app/api`. This note is the record of that decision so
//! a future contributor does not either bump a version reflexively or,
//! worse, mutate the wire format in place.

use serde_json::{json, Value};

use views::brand::FIRM_BRAND;

/// Documentation placeholder used only when neither an explicit
/// override nor a request host is available. Matches the placeholder
/// substitution flow in `examples/deploy/k8s/gke/`.
const PLACEHOLDER_BASE_URL: &str = "https://www.your-domain.example";

/// Resolve the public-facing base URL for the OpenAPI `servers` and
/// `contact` blocks. Precedence, mirroring how the A2A agent card
/// resolves its authority in [`crate::a2a`]:
///
/// 1. The mounted brand bundle's `base_url`.
/// 2. `NAV_BASE_URL` — a non-brand operational override.
/// 3. The `authority` from the incoming request's `Host` header — so a
///    deploy surfaces its own host (`www.neonlaw.com` in prod) with
///    zero config and no hard-coded domain in source.
/// 4. The documentation placeholder.
#[must_use]
pub fn base_url_for(authority: Option<&str>) -> String {
    views::brand::request_base_url(authority).unwrap_or_else(|| PLACEHOLDER_BASE_URL.to_string())
}

/// The OpenAPI document with the base URL resolved from env / request
/// host. Convenience wrapper over [`document_with_base`] used by the
/// drift test and unit tests, where no request host is available.
#[must_use]
pub fn document() -> Value {
    document_with_base(&base_url_for(None))
}

/// The OpenAPI document, with every operation its `/draft` twin documents
/// beside it.
#[must_use]
pub fn document_with_base(base: &str) -> Value {
    let mut document = canonical_document(base);
    add_draft_aliases(&mut document);
    add_journal_operations(&mut document);
    add_blog_operations(&mut document);
    add_graph_operations(&mut document);
    add_relationship_log_operation(&mut document);
    add_project_reference_operations(&mut document);
    add_person_mailbox_operations(&mut document);
    add_upload_session_operations(&mut document);
    add_inbox_import_operation(&mut document);
    add_cli_operations(&mut document);
    add_fi_import_operation(&mut document);
    add_personal_chart_operation(&mut document);
    add_private_chart_operation(&mut document);
    add_ephemeris_source_operation(&mut document);
    add_inbox_attachment_operation(&mut document);
    add_assign_matches_operation(&mut document);
    add_court_date_schemas(&mut document);
    add_counsel_operations(&mut document);
    add_packet_draft_operation(&mut document);
    document["paths"]["/app/api/projects/{id}/section-counts"] = serde_json::json!({
      "get": {
        "operationId": "getProjectSectionCounts", "tags": ["Projects"],
        "summary": "Count Project sections without reading their content",
        "description": "Returns only Docket Entry, open Deadline and live Document counts. A document-scoped CI session can read only its own Project. Human lawyer-tier sessions require matter participation.",
        "parameters": [{"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}],
        "responses": {
          "200": {"description":"Content-free counts", "content":{"application/json":{"schema":{
            "type":"object","additionalProperties":false,"required":["docket","deadlines","documents"],
            "properties":{"docket":{"type":"integer","minimum":0},"deadlines":{"type":"integer","minimum":0},"documents":{"type":"integer","minimum":0}}
          }}}},
          "401":{"description":"Unauthenticated"},"403":{"description":"CI scope or tier denied"},"404":{"description":"Project unavailable or outside matter scope"}
        }
      }
    });
    document
}

fn add_packet_draft_operation(document: &mut Value) {
    document["paths"]["/app/api/envelopes"] = json!({
      "post": {
        "summary": "Create a Signature Packet's unsent draft in the caller's Firm DocuSign account",
        "description": "`navigator project envelope packet --draft` posts one merged PDF, its signers, and every field at an absolute page and position in points from the page's top-left. The envelope is created with status `created` and never sent; the lawyer reviews and sends it from the returned sender view. `firm` is required only when the caller reaches more than one Firm DocuSign account. Supply project_id to bind a reviewed PDF to a Project. Project requests use the Firm's connection and resolve the signers' primary Person emails. Authorization: lawyer tier, plus firm_envelopes on the Firm and firm-side participation for a Project draft.",
        "requestBody": { "required": true, "content": { "application/json": { "schema": {
          "type": "object", "required": ["subject", "document_name", "document_base64", "signers", "tabs"],
          "properties": {
            "firm": { "type": "string", "format": "uuid" },
            "project_id": { "type": "string", "format": "uuid" },
            "filing": { "type": "boolean", "default": false, "description": "File both completed PDFs as internal Filings. Requires project_id." },
            "service_proof": { "type": "boolean", "default": false, "description": "Create a service proof with one declarant and return a review digest for Navigator approval. Requires filing and reviewed_form." },
            "reviewed_form": { "type": "object", "required": ["court_profile", "form_id", "revision", "sha256"], "properties": {
              "court_profile": { "type": "string" }, "form_id": { "type": "string" },
              "revision": { "type": "string" }, "sha256": { "type": "string" }
            } },
            "kind": { "type": "string", "enum": ["onboarding"], "description": "File both completed PDFs as the engagement's `onboarding` copies. Requires project_id; not with filing." },
            "retainer": { "type": "string", "description": "The retainer revision (`<key>@<n>`) the engagement letter was generated from, recorded on the Project envelope and on the filed copies. Implies kind `onboarding`." },
            "subject": { "type": "string", "maxLength": 100 },
            "document_name": { "type": "string" },
            "document_base64": { "type": "string" },
            "signers": { "type": "array", "items": { "type": "object", "required": ["role", "name", "email"],
              "properties": { "role": { "type": "string" }, "name": { "type": "string" }, "email": { "type": "string" }, "routing_order": { "type": "integer" } } } },
            "tabs": { "type": "array", "items": { "type": "object", "required": ["role", "field", "label", "page", "x", "y"],
              "properties": { "role": { "type": "string" }, "field": { "type": "string", "enum": ["signature", "initials", "date"] }, "label": { "type": "string" }, "page": { "type": "integer", "minimum": 1 }, "x": { "type": "integer", "minimum": 0 }, "y": { "type": "integer", "minimum": 0 } } } }
          }
        } } } },
        "responses": {
          "201": { "description": "`envelopeId`, `status` (`created`), and `senderViewUrl` or the service proof’s `reviewDigest` and `review`" },
          "401": { "description": "No authenticated session" },
          "403": { "description": "Lawyer tier required" },
          "404": { "description": "The Project is unavailable or outside the caller's scope" },
          "409": { "description": "choose_firm: more than one reachable Firm DocuSign account and no `firm`" },
          "422": { "description": "invalid_packet: an unreadable PDF, a field off the packet's pages, an undeclared role, or a signer with no signature field. filing_project_required: filing needs project_id" },
          "503": { "description": "docusign_not_configured" }
        }
      }
    });
}

fn add_counsel_operations(document: &mut Value) {
    let state = json!({"name":"state","in":"path","required":true,
        "schema":{"type":"string","pattern":"^[A-Za-z]{2}$"}});
    document["paths"]["/app/api/counsel"] = json!({
        "get": {
            "operationId":"getCounselIdentity",
            "summary":"Resolve the signed-in Person, Firm, and Brand",
            "responses":{"200":{"description":"Counsel identity"},"401":{"description":"Unauthenticated"},"403":{"description":"Interactive lawyer session required"}}
        }
    });
    document["paths"]["/app/api/counsel/booking-link"] = json!({
        "put":{
            "operationId":"setCounselBookingLink",
            "summary":"Set or clear the signed-in Counsel's Booking Link",
            "requestBody":{"required":true,"content":{"application/json":{"schema":{
                "type":"object","required":["url"],"properties":{"url":{"type":"string"}}
            }}}},
            "responses":{"204":{"description":"Booking Link saved"},"400":{"description":"Invalid link"},
                "401":{"description":"Unauthenticated"},"403":{"description":"Interactive lawyer session required"}}
        }
    });
    document["paths"]["/app/api/counsel/{state}"] = json!({
        "get": {
            "operationId":"getCounselBlock",
            "summary":"Resolve the signed-in Counsel's bar admission and Firm office for a US state or DC",
            "parameters":[state.clone()],
            "responses":{"200":{"description":"Counsel identity, admission if recorded, and office if published"},
                "400":{"description":"Unknown state"},"401":{"description":"Unauthenticated"},"403":{"description":"Interactive lawyer session required"}}
        }
    });
    document["paths"]["/app/api/people/{id}/credentials/{state}"] = json!({
        "patch": {
            "operationId":"saveCounselCredential",
            "summary":"Save a state bar admission for yourself or a lawyer you administer",
            "parameters":[{"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}},state],
            "requestBody":{"required":true,"content":{"application/json":{"schema":{
                "type":"object","additionalProperties":false,"required":["number","status"],
                "properties":{"number":{"type":"string"},"status":{"enum":["active","inactive","unknown"]},
                    "license_url":{"type":["string","null"],"format":"uri"}}
            }}}},
            "responses":{"204":{"description":"Credential saved"},"400":{"description":"Invalid state or Credential"},"401":{"description":"Unauthenticated"},
                "403":{"description":"Interactive lawyer session required"},"404":{"description":"Person outside the actor's scope"}}
        }
    });
}

fn add_ephemeris_source_operation(document: &mut Value) {
    document["paths"]["/app/api/ephemeris/sources"] = json!({"get": {
        "operationId":"getEphemerisSources", "tags":["Ephemeris"],
        "summary":"Discover the pinned raw DE440 source for local acquisition",
        "description":"Requires an authenticated Owner or Admin session. Scoped CI sessions are refused. Returns the version 2 source manifest with only the unmodified NAIF-distributed DE440 kernel; it contains no personal chart inputs or results. The manifest does not authorize generated-kernel mirroring or derived-table publication.",
        "responses":{
            "200":{"description":"Pinned DE440 source manifest", "content":{"application/json":{"schema":{"type":"object"}}}},
            "401":{"description":"Unauthenticated"}, "403":{"description":"Role or session scope denied"},
            "503":{"description":"Eligible source declaration unavailable"}
        }
    }});
}

fn add_private_chart_operation(document: &mut Value) {
    let local = json!({"type":"string", "description":"Civil date and clock without a UTC offset"});
    let zone = json!({"type":"string", "description":"Pinned IANA time-zone name"});
    let offset = json!({"type":"integer", "description":"Explicit seconds east of UTC for a repeated clock"});
    let body_names: Vec<_> = ephemeris::lines::CHART_BODIES
        .into_iter()
        .map(ephemeris::lines::LineBody::name)
        .collect();
    document["paths"]["/app/api/projects/{id}/astrology-chart"] = json!({"post": {
        "operationId":"calculatePrivateAstrologyChart", "tags":["Projects"],
        "summary":"Calculate one private, request-local Astrology Chart",
        "description":"Requires Project participation and consent for personal reflection. Client and lawyer-tier participants may calculate; Clerk and read-only client viewing sessions are refused. Cookie callers require a CSRF token. Inputs belong in this JSON body only. Verified local JPL kernels are required. Neither birth inputs nor results enter a shared result cache or standing store; this operation creates no saved chart, history, or export. Responses and refusals are private, no-store.",
        "parameters":[{"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}],
        "requestBody":{"required":true,"content":{"application/json":{"schema":{
            "type":"object","additionalProperties":false,
            "required":["consent","purpose","birth_time","longitude_deg","latitude_deg","bodies"],
            "properties":{
                "consent":{"type":"boolean","enum":[true]},
                "purpose":{"type":"string","enum":["personal_reflection"]},
                "birth_time":{"oneOf":[
                    {"type":"object","additionalProperties":false,"required":["precision","local","zone"],"properties":{
                        "precision":{"type":"string","enum":["exact"]},"local":local,"zone":zone,"offset_seconds":offset}},
                    {"type":"object","additionalProperties":false,"required":["precision","local","zone","uncertainty_seconds"],"properties":{
                        "precision":{"type":"string","enum":["approximate"]},"local":local,"zone":zone,"offset_seconds":offset,
                        "uncertainty_seconds":{"type":"integer","minimum":1,"maximum":4_294_967_295_u64}}},
                    {"type":"object","additionalProperties":false,"required":["precision","date","zone"],"properties":{
                        "precision":{"type":"string","enum":["unknown"]},"date":{"type":"string","format":"date"},"zone":zone}}
                ]},
                "longitude_deg":{"type":"number","minimum":-180,"maximum":180},
                "latitude_deg":{"type":"number","minimum":-90,"maximum":90},
                "bodies":{"type":"array","uniqueItems":true,"maxItems":body_names.len(),"items":{"type":"string","enum":body_names}},
                "houses":{"type":"string","enum":["none","equal","whole_sign","placidus"],"default":"none"}
            }
        }}}},
        "responses":{
            "200":{"description":"Private calculated chart with equivalent rendering values, precision, and calculation provenance. Unknown time has no calculated positions or instant; approximate time has no houses. Tropical, geocentric, true-of-date, mean node, and no refraction conventions are explicit in metadata.",
                "headers":{"Cache-Control":{"schema":{"type":"string"},"description":"private, no-store"}},
                "content":{"application/json":{"schema":{"type":"object","required":["positions","house_cusps","precision","metadata"]}}}},
            "400":{"description":"Malformed input, unsupported purpose or house selection, or query parameters"},
            "401":{"description":"Unauthenticated"},"403":{"description":"CSRF, read-only view, or session scope refused"},
            "404":{"description":"Project unavailable or outside the participant's permitted lens"},
            "413":{"description":"Request body exceeds 16 KiB"},
            "422":{"description":"Consent required, invalid birth time, location, or body selection, or calculation unavailable for input"},
            "503":{"description":"Verified local calculation sources are unavailable"}
        }
    }});
}

fn add_personal_chart_operation(document: &mut Value) {
    let body_names: Vec<_> = ephemeris::lines::CHART_BODIES
        .into_iter()
        .map(ephemeris::lines::LineBody::name)
        .collect();
    document["paths"]["/app/api/astrology-chart"] = json!({"post": {
        "operationId":"calculatePersonalAstrologyChart", "tags":["People"],
        "summary":"Calculate the signed-in Person's own private Astrology Chart",
        "description":"Any interactive signed-in session may calculate with consent for personal reflection. CI and other scoped machine sessions and read-only client viewing sessions are refused. Cookie callers require a CSRF token. The birth city and country resolve through Navigator's offline place index to coordinates, the IANA zone, and the UTC offset in effect on that date; no place lookup leaves the server. Omitting the time calculates no positions. Verified local JPL kernels are required. On Vesta, omit birth to calculate with the signed-in Person’s saved profile details. Calculation writes no profile data or results. Responses and refusals are private, no-store.",
        "requestBody":{"required":true,"content":{"application/json":{"schema":{
            "type":"object","additionalProperties":false,
            "required":["consent","purpose","bodies"],
            "properties":{
                "consent":{"type":"boolean","enum":[true]},
                "purpose":{"type":"string","enum":["personal_reflection"]},
                "birth":{"type":"object","additionalProperties":false,"required":["date","city","country"],"properties":{
                    "date":{"type":"string","format":"date"},
                    "time":{"type":"string","description":"Local wall clock, HH:MM or HH:MM:SS"},
                    "city":{"type":"string","maxLength":128},
                    "country":{"type":"string","maxLength":128,"description":"Country name or ISO 3166-1 alpha-2 code"}}},
                "bodies":{"type":"array","uniqueItems":true,"maxItems":body_names.len(),"items":{"type":"string","enum":body_names}},
                "houses":{"type":"string","enum":["none","equal","whole_sign","placidus"],"default":"none"}
            }
        }}}},
        "responses":{
            "200":{"description":"Private calculated chart with positions, angles, optional house cusps, and calculation provenance.",
                "headers":{"Cache-Control":{"schema":{"type":"string"},"description":"private, no-store"}},
                "content":{"application/json":{"schema":{"type":"object","required":["positions","house_cusps","precision","metadata"]}}}},
            "400":{"description":"Malformed input or query parameters"},
            "401":{"description":"Unauthenticated"},"403":{"description":"CSRF, read-only view, machine session, or Vesta profile session required"},
            "404":{"description":"The signed-in Person has no saved birth details"},
            "413":{"description":"Request body exceeds 16 KiB"},
            "422":{"description":"Consent required, unknown place, invalid date, time, or selection, or calculation unavailable for input (Placidus is refused inside the polar circles)"},
            "503":{"description":"Verified local calculation sources are unavailable"}
        }
    }});
}

fn upload_session_schema() -> Value {
    json!({
        "type": "object", "required": ["id", "chunk_size", "received_bytes", "declared_size", "complete", "expires_at"],
        "properties": {
            "id": {"type": "string", "format": "uuid"},
            "chunk_size": {"type": "integer", "minimum": 1},
            "received_bytes": {"type": "integer", "minimum": 0},
            "declared_size": {"type": "integer", "minimum": 1, "maximum": store::documents::MAX_STREAMING_UPLOAD_BYTES},
            "complete": {"type": "boolean"},
            "expires_at": {"type": "string", "format": "date-time"}
        }
    })
}

fn upload_session_request(document: &Value) -> Value {
    let kind = document["paths"]["/app/api/projects/{id}/documents"]["post"]["requestBody"]
        ["content"]["application/json"]["schema"]["properties"]["kind"]
        .clone();
    json!({
        "type": "object", "required": ["filename", "kind", "declared_size", "declared_sha256"],
        "properties": {
            "filename": {"type": "string", "minLength": 1}, "slug": {"type": "string"}, "kind": kind,
            "content_type": {"type": "string", "default": "application/octet-stream"},
            "visibility": {"type": "string", "enum": ["internal", "client"], "default": "internal"},
            "description": {"type": "string"}, "metadata": {},
            "transcript_quality": {"type": "string", "enum": ["machine", "proofread"]},
            "derived_from": {"type": "object", "required": ["document_id", "version", "sha256"], "properties": {
                "document_id": {"type": "string", "format": "uuid"}, "version": {"type": "integer", "minimum": 1},
                "sha256": {"type": "string", "pattern": "^[0-9a-f]{64}$"}
            }},
            "signing": {"$ref": "#/components/schemas/DocumentSigning"},
            "envelope_id": {"type": "string", "format": "uuid",
                "description": "Required for DocuSign-signed onboarding. Verified as completed in the Firm account."},
            "notarization": {"type": "array", "items": {"$ref": "#/components/schemas/DocumentNotarization"}},
            "declared_size": {"type": "integer", "minimum": 1, "maximum": store::documents::MAX_STREAMING_UPLOAD_BYTES},
            "declared_sha256": {"type": "string", "pattern": "^[0-9a-f]{64}$"}
        }
    })
}

fn upload_session_errors() -> Value {
    json!({
        "400": {"description": "Invalid document metadata, digest format, or base64"},
        "401": {"description": "No authenticated session"},
        "403": {"description": "Lawyer-tier access required"},
        "404": {"description": "Project or session unavailable, including out-of-scope access"},
        "500": {"description": "Database or storage failure"}
    })
}

fn add_upload_session_operations(document: &mut Value) {
    let base = "/app/api/projects/{id}/documents/upload-session";
    let project_parameter = json!({"name": "id", "in": "path", "required": true, "schema": {"type": "string", "format": "uuid"}});
    let status = json!({"description": "Acknowledged upload progress", "content": {"application/json": {"schema": upload_session_schema()}}});
    let mut responses = upload_session_errors();
    responses["200"] = status.clone();
    responses["201"] = status.clone();
    responses["413"] = json!({"description": "The declared upload exceeds the streaming limit"});
    document["paths"][base] = json!({"post": {
        "operationId": "openDocumentUploadSession", "summary": "Open or resume a document upload",
        "description": "Lawyer-tier access and Project participation are required. Sessions expire after 24 hours. The filename and slug retain the same extension; transcript provenance must identify a current revision on this Project.",
        "parameters": [project_parameter], "requestBody": {"required": true, "content": {"application/json": {"schema": upload_session_request(document)}}},
        "responses": responses
    }});
    document["paths"][base]["post"]["responses"]["413"] =
        json!({"description": "The declared upload exceeds the streaming limit"});
}

/// The three read-only relationship-graph doors (`portal/src/api.rs`
/// `project_graph`/`lawyer_graph`/`firm_graph`): the AGE-backed neighborhood
/// views. Lawyer-tier only; the project door scopes by matter visibility,
/// the lawyer door by self-or-firm-directory, the firm door by
/// `FirmCapability::ViewDirectory` — out-of-scope is always the bare `404`.
fn add_graph_operations(document: &mut Value) {
    let node_schema = json!({
        "type":"object","additionalProperties":false,"required":["id","label","kind"],
        "properties":{
            "id":{"type":"string","description":"Canonical vertex id (the projected record's UUID)."},
            "label":{"type":"string","enum":["Person","Entity","Project","Firm"]},
            "kind":{"type":"string","description":"Renderer-facing vertex kind; equals the label today."},
            "name":{"type":"string","description":"Display name, when the vertex carries one."}
        }
    });
    let edge_schema = json!({
        "type":"object","additionalProperties":false,"required":["source","target","type"],
        "properties":{
            "source":{"type":"string"},"target":{"type":"string"},
            "type":{"type":"string","enum":["HAS_ROLE","RELATIONSHIP","WORKS_ON","MEMBER_OF","HANDLES"],"description":"AGE edge label."},
            "kind":{"type":"string","description":"Open-ended relationship kind (adverse_to, related_party, …)."},
            "role":{"type":"string","description":"Open-ended role value on HAS_ROLE and WORKS_ON edges."},
            "confidence_pct":{"type":"integer","minimum":0,"maximum":100},
            "source_kind":{"type":"string","description":"Edge provenance: manual, disclosure, relationship_log, or llm."}
        }
    });
    let observation_schema = json!({
        "type":"object","additionalProperties":false,
        "required":["id","source","source_name","source_kind","subject_id","subject_name","subject_kind","action"],
        "properties":{
            "id":{"type":"string","format":"uuid"},
            "source":{"type":"string","format":"uuid"},
            "source_name":{"type":"string"},"source_kind":{"type":"string"},
            "subject_id":{"type":"string","format":"uuid"},
            "subject_name":{"type":"string"},"subject_kind":{"type":"string"},
            "action":{"type":"string"}
        }
    });
    let depth_parameter = |description: &str| {
        json!({"name":"depth","in":"query","required":false,
            "schema":{"type":"integer","minimum":1,"maximum":3,"default":2},
            "description":description})
    };
    let seed_parameter = |description: &str| json!({"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"},"description":description});
    for (path, operation_id, summary, description, depth) in [
        (
            "/app/api/graph/project/{id}", "getProjectGraph",
            "A matter's relationship graph",
            "The matter's parties, their entity roles, the adverse/related relationships, and the firms handling each side — the conflict check, made visible. Lawyer-tier and matter-scoped: a caller with no view of the matter gets 404. Read-only over the AGE projection; depth caps the frontier walk server-side.",
            true,
        ),
        (
            "/app/api/graph/lawyer/{id}", "getLawyerGraph",
            "One person's working relationship graph",
            "Matters worked on, entity roles, firm membership, and the client/adverse relationships around one person. Lawyer-tier; visible to the person themself or through firm directory authorization — anyone else gets 404.",
            true,
        ),
        (
            "/app/api/graph/firm/{id}", "getFirmGraph",
            "A firm's aggregated relationship graph",
            "Firm-to-firm ties aggregated up from person-level edges: adversary, co-counsel, of-counsel, client. Lawyer-tier and directory-gated (FirmCapability::ViewDirectory on the firm). The aggregation is a fixed three-hop read, so depth is validated for consistency and then ignored.",
            false,
        ),
    ] {
        let mut parameters = vec![seed_parameter("Seed vertex id.")];
        if depth {
            parameters.push(depth_parameter("Neighborhood depth in hops; capped server-side."));
        }
        document["paths"][path]["get"] = json!({
            "operationId":operation_id,"tags":["Graph"],"summary":summary,
            "description":description,
            "parameters":parameters,
            "responses":{
                "200":{"description":"The {nodes, edges} neighborhood","content":{"application/json":{"schema":{
                    "type":"object","additionalProperties":false,"required":["nodes","edges","relationship_logs"],
                    "properties":{"nodes":{"type":"array","items":node_schema},"edges":{"type":"array","items":edge_schema}, "relationship_logs":{"type":"array","items":observation_schema}}
                }}}},
                "400":{"description":"A depth outside 1–3 (or non-numeric)"},
                "401":{"description":"Unauthenticated"},
                "403":{"description":"Non-lawyer tier"},
                "404":{"description":"Seed or neighborhood outside the caller's scope"},
                "503":{"description":"The PostgreSQL graph store is not configured"}
            }
        });
    }
}

fn add_person_mailbox_operations(document: &mut Value) {
    let body = json!({"required": true, "content":{"application/json":{"schema":{
        "type": "object", "additionalProperties": false, "required": ["email"],
        "properties": {"email": {"type": "string", "format": "email"}}
    }}}});
    let responses = json!({
        "200": {"description": "The Person's contact record"},
        "400": {"description": "Invalid email address"},
        "401": {"description": "Unauthenticated"},
        "403": {"description": "Caller cannot reach or manage this directory surface"},
        "404": {"description": "Person unavailable"}
    });
    document["paths"]["/app/api/people/resolve"] = json!({
        "post": {
            "summary": "Resolve a Person and read their saved phones by email",
            "description": "The Firm directory accepts primary and secondary email. A lawyer can look up a Person referenced by a Project in their workload by primary email. This lookup returns the Person's ID, name, primary email and saved phones.",
            "requestBody": body.clone(),
            "responses": responses.clone()
        }
    });
    let mut responses = responses;
    responses["409"] = json!({"description": "The email is already claimed by another Person"});
    document["paths"]["/app/api/people/{id}/emails"] = json!({
        "post": {
            "summary": "Assert a Person's secondary email without replacing their primary",
            "parameters": [{"name": "id", "in": "path", "required": true,
                "schema": {"type": "string", "format": "uuid"}}],
            "requestBody": body,
            "responses": responses
        }
    });
}

fn add_project_reference_operations(document: &mut Value) {
    let path_id = json!([{
        "name": "id", "in": "path", "required": true,
        "schema": {"type": "string", "format": "uuid"}
    }]);
    let party = json!({
        "type": "object", "additionalProperties": false, "required": ["kind", "id"],
        "properties": {
            "kind": {"type": "string", "enum": ["person", "entity"]},
            "id": {"type": "string", "format": "uuid"}
        }
    });
    document["paths"]["/app/api/projects/{id}/references"] = json!({
        "get": {
            "summary": "List this Project's References",
            "parameters": path_id.clone(),
            "responses": {
                "200": {"description": "The reference rows"},
                "401": {"description": "Unauthenticated"},
                "403": {"description": "No interactive lawyer session"},
                "404": {"description": "The Project is unavailable"}
            }
        },
        "patch": {
            "summary": "Correct or remove one Project Reference",
            "description": "Requires firm-side Project participation and records the change in the Relationship Log.",
            "parameters": path_id,
            "requestBody": {"required": true, "content": {"application/json": {"schema": {
                "type": "object", "required": ["party", "reason", "change"],
                "properties": {
                    "party": party,
                    "reason": {"type": "string"},
                    "change": {"type": "object", "required": ["operation"], "properties": {
                        "operation": {"type": "string", "enum": ["remove", "retype", "correct_entity_type"]},
                        "new_reason": {"type": "string"},
                        "entity_type": {"type": "string"}
                    }}
                }
            }}}},
            "responses": {
                "200": {"description": "Whether the reference or Entity changed"},
                "400": {"description": "Invalid reference change"},
                "401": {"description": "Unauthenticated"},
                "403": {"description": "No interactive lawyer session"},
                "404": {"description": "The Project or reference is unavailable"},
                "409": {"description": "The change would duplicate a reference or modify a shared Entity"}
            }
        }
    });
}

fn add_relationship_log_operation(document: &mut Value) {
    document["paths"]["/app/api/graph/relationship-log"]["post"] = json!({
        "operationId":"recordRelationshipLog","tags":["Graph"],
        "summary":"Record a Relationship Log observation",
        "description":"The session supplies the author. Observations are recorded on a Project; the lawyer and Firm graphs derive from Project rows.",
        "requestBody":{"required":true,"content":{"application/json":{"schema":{
            "type":"object","additionalProperties":false,
            "required":["request_id","scope","project_id","subject","action","detail"],
            "oneOf": [
                {"required": ["subject_id"]},
                {"required": ["person_email"], "properties": {"subject": {"const": "person"}}}
            ],
            "properties":{
                "request_id":{"type":"string","format":"uuid"},
                "scope":{"type":"string","enum":["project"]},
                "firm_id":{"type":"null"},
                "project_id":{"type":"string","format":"uuid"},
                "subject":{"type":"string","enum":["person","entity"]},
                "subject_id":{"type":"string","format":"uuid"},
                "person_email":{"type":"string","format":"email"},
                "action":{"type":"string","maxLength":48},
                "detail":{"type":"string","maxLength":8192}
            }
        }}}},
        "responses":{
            "201":{"description":"The observation was recorded","content":{"application/json":{"schema":{
                "type":"object","required":["id"],"properties":{"id":{"type":"string","format":"uuid"}}
            }}}},
            "400":{"description":"Invalid scope, relationship type, or detail"},
            "401":{"description":"Unauthenticated"},
            "403":{"description":"No interactive lawyer session"},
            "404":{"description":"The scope or subject is unavailable"},
            "409":{"description":"The request id already identifies a different observation"},
            "503":{"description":"The PostgreSQL graph store is not configured"}
        }
    });
    document["paths"]["/app/api/graph/relationships"]["post"] = json!({
        "operationId":"recordRelationshipEdge","tags":["Graph"],
        "summary":"Record an explicit Relationship Edge between existing records",
        "description":"Writes a directed Relationship Edge in PostgreSQL and Apache AGE between an existing Person or Entity on each end. Retrying with the same request_id and payload is idempotent. The session supplies the author.",
        "requestBody":{"required":true,"content":{"application/json":{"schema":{
            "type":"object","additionalProperties":false,
            "required":["request_id","from","from_id","to","to_id","kind"],
            "properties":{
                "request_id":{"type":"string","format":"uuid"},
                "from":{"type":"string","enum":["person","entity"]},
                "from_id":{"type":"string","format":"uuid"},
                "to":{"type":"string","enum":["person","entity"]},
                "to_id":{"type":"string","format":"uuid"},
                "kind":{"type":"string","enum":model::relationship_kinds::RelationshipKind::ALL},
                "project_id":{"type":"string","format":"uuid"},
                "firm_id":{"type":"string","format":"uuid"},
                "detail":{"type":"string","maxLength":8192}
            }
        }}}},
        "responses":{
            "201":{"description":"The recorded Relationship Edge"},
            "400":{"description":"Invalid kind, endpoint types, scope, or detail"},
            "401":{"description":"Unauthenticated"},
            "403":{"description":"No interactive lawyer session"},
            "404":{"description":"The scope or an endpoint record is unavailable"},
            "409":{"description":"The request_id already identifies a different Relationship Edge"},
            "503":{"description":"The PostgreSQL graph store is not configured"}
        }
    });
    document["paths"]["/app/api/graph/entity-roles"]["post"] = json!({
        "operationId":"recordEntityRole","tags":["Graph"],
        "summary":"Record a Person-Entity Role between an existing Person and Entity",
        "description":"Writes a Person-Entity Role in PostgreSQL and Apache AGE between an existing Person and Entity. Idempotent within the same Firm.",
        "requestBody":{"required":true,"content":{"application/json":{"schema":{
            "type":"object","additionalProperties":false,
            "required":["person_id","entity_id","role"],
            "properties":{
                "person_id":{"type":"string","format":"uuid"},
                "entity_id":{"type":"string","format":"uuid"},
                "role":{"type":"string","enum":model::relationship_kinds::EntityRole::ALL},
                "project_id":{"type":"string","format":"uuid"},
                "firm_id":{"type":"string","format":"uuid"}
            }
        }}}},
        "responses":{
            "201":{"description":"The recorded Person-Entity Role"},
            "400":{"description":"Invalid role or scope"},
            "401":{"description":"Unauthenticated"},
            "403":{"description":"No interactive lawyer session"},
            "404":{"description":"The scope, Person, or Entity is unavailable"},
            "409":{"description":"The Person-Entity Role could not be recorded for this Firm and needs review"},
            "503":{"description":"The PostgreSQL graph store is not configured"}
        }
    });
}

fn record_post_schema() -> Value {
    let legacy = json!({
        "type":"object","additionalProperties":false,
        "required":["brand","slug","title","description","body_markdown","publish_at"],
        "properties":{
            "brand":{"type":"string"},"slug":{"type":"string"},
            "title":{"type":"string","maxLength":120},
            "description":{"type":"string","maxLength":200},
            "body_markdown":{"type":"string"},
            "publish_at":{"type":"string","format":"date-time","description":"Actual publication time, no later than now."},
            "video_asset":{"type":"string","description":"Existing MP4 below img/<brand>/; measured before recording."}
        }
    });
    let authored = json!({
        "type":"object","additionalProperties":false,
        "required":["post_source","body_markdown"],
        "properties":{
            "body_markdown":{"type":"string"},
            "post_source":{
                "type":"object","additionalProperties":false,
                "required":["kind","brand","slug","title","description","status","publish_at"],
                "properties":{
                    "kind":{"const":"post"},
                    "brand":{"type":"string"},"slug":{"type":"string"},
                    "title":{"type":"string","maxLength":120},"description":{"type":"string","maxLength":200},
                    "status":{"type":"string","enum":["draft","scheduled","published"]},
                    "publish_at":{"type":"string","format":"date-time"},
                    "video_asset":{"type":"string"},"vertical_video":{"type":"boolean"},
                    "tiktok_ai_generated":{"type":"boolean"},
                    "facebook_caption":{"type":"string"},"instagram_caption":{"type":"string"},
                    "threads_caption":{"type":"string"},"youtube_caption":{"type":"string"},
                    "tiktok_caption":{"type":"string"},"linkedin_caption":{"type":"string"},"x_caption":{"type":"string"},
                    "accounts":{"type":"array","items":{"type":"object","additionalProperties":false,
                        "required":["provider","account"],"properties":{
                            "provider":{"type":"string","enum":["facebook","instagram","threads","youtube","linkedin","x","tiktok"]},
                            "account":{"type":"string"}
                        }}},
                    "social_links":{"type":"array","items":{"type":"object","additionalProperties":false,
                        "required":["provider","account","post_id","permalink"],"properties":{
                            "provider":{"type":"string"},"account":{"type":"string"},
                            "post_id":{"type":"string"},"permalink":{"type":"string","format":"uri"}
                        }}}
                }
            }
        }
    });
    json!({"oneOf":[legacy, authored]})
}

fn add_blog_operations(document: &mut Value) {
    let publish = json!({
        "type":"object", "additionalProperties":false,
        "required":["brand","slug","title","description","body_markdown","providers","account_ids"],
        "properties":{
            "brand":{"type":"string"},"slug":{"type":"string"},
            "title":{"type":"string","maxLength":120},"description":{"type":"string","maxLength":200},
            "body_markdown":{"type":"string"},
            "providers":{"type":"array","minItems":1,"uniqueItems":true,"items":{"type":"string","enum":["facebook","instagram","threads","youtube","linkedin","x","tiktok"]}},
            "account_ids":{"type":"object","additionalProperties":{"type":"string"},"description":"Approved provider account ID for every selected provider; mismatches are refused before writing."},
            "publish_at":{"type":"string","format":"date-time"},
            "video_asset":{"type":"string","description":"Uploaded MP4 under img/<brand>/; server measures orientation."},
            "tiktok_ai_generated":{"type":"boolean","description":"Required explicit disclosure for TikTok."}
        }
    });
    for (path, method, id, summary, parameters, body, success) in [
        (
            "/app/api/blog",
            "post",
            "publishBrandPost",
            "Queue a Brand Post through the durable social publisher",
            vec![],
            Some(publish),
            "202",
        ),
        (
            "/app/api/blog/record",
            "post",
            "recordBrandPost",
            "Record authored Post Markdown or published website copy",
            vec![],
            Some(record_post_schema()),
            "201",
        ),
        (
            "/app/api/blog/{brand}/{slug}",
            "get",
            "getBrandPostStatus",
            "Read a Post and social publication receipts",
            vec!["brand", "slug"],
            None,
            "200",
        ),
        (
            "/app/api/blog/{brand}/handles/{provider}",
            "put",
            "setBrandSocialHandle",
            "Record a Brand social handle",
            vec!["brand", "provider"],
            Some(
                json!({"type":"object","additionalProperties":false,"required":["handle"],"properties":{"handle":{"type":"string"}}}),
            ),
            "200",
        ),
        (
            "/app/api/blog/{brand}/{slug}/links/{provider}",
            "put",
            "linkBrandSocialPost",
            "Record an existing public provider post without sending",
            vec!["brand", "slug", "provider"],
            Some(
                json!({"type":"object","additionalProperties":false,"required":["post_id","permalink"],"properties":{"post_id":{"type":"string"},"permalink":{"type":"string","format":"uri"}}}),
            ),
            "200",
        ),
    ] {
        let mut operation = json!({
            "operationId":id,"tags":["Blog"],"summary":summary,
            "description":"Requires Owner or the Brand Firm's Admin DRI. Publication reuses stored provider receipts; queued does not mean published.",
            "parameters":parameters.iter().map(|name| json!({"name":name,"in":"path","required":true,"schema":{"type":"string"}})).collect::<Vec<_>>(),
            "responses":{success:{"description":"Successful command or status read"},"401":{"description":"Unauthenticated"},"403":{"description":"Administrator tier required"},"404":{"description":"Brand or Post outside actor scope"},"409":{"description":"Post already exists or is public"},"422":{"description":"Invalid content, media, or social connection"},"503":{"description":"Publisher unavailable"}}
        });
        if let Some(schema) = body {
            operation["requestBody"] =
                json!({"required":true,"content":{"application/json":{"schema":schema}}});
        }
        if id == "recordBrandPost" {
            operation["responses"]["200"] = json!({"description":"Existing Post recorded"});
        }
        document["paths"][path][method] = operation;
    }
    document["paths"]["/app/api/blog/schedule"]["post"] = json!({
        "operationId":"scheduleBrandPostForm", "tags":["Blog"],
        "summary":"Approve and schedule a Post from the native website form",
        "description":"Uses the same Brand authority, destination checks and durable publisher as the JSON command. Cookie callers must include _csrf. Invalid submissions retain authored copy in an editable HTML response.",
        "requestBody":{"required":true,"content":{"application/x-www-form-urlencoded":{"schema":{
            "type":"object", "required":["brand","slug","title","description","body_markdown","publish_at","video_asset","tiktok_ai_generated"],
            "properties":{
                "brand":{"type":"string"}, "slug":{"type":"string"}, "title":{"type":"string"},
                "description":{"type":"string"}, "body_markdown":{"type":"string"},
                "publish_at":{"type":"string","description":"Future RFC3339 time including UTC offset, or empty for now."},
                "video_asset":{"type":"string"}, "tiktok_ai_generated":{"type":"string","enum":["","true","false"]},
                "_csrf":{"type":"string"},
                "facebook":{"type":"string"}, "instagram":{"type":"string"}, "threads":{"type":"string"},
                "youtube":{"type":"string"}, "tiktok":{"type":"string"}, "linkedin":{"type":"string"}, "x":{"type":"string"}
            }
        }}}},
        "responses":{"303":{"description":"Queued; redirect to publishing calendar"},"401":{"description":"Unauthenticated"},"403":{"description":"Administrator tier or CSRF denied"},"404":{"description":"Brand outside actor scope"},"422":{"description":"Review retained form and validation error"}}
    });
}

/// The canonical `/templates` path of each documented operation that has a
/// `/drafts` twin, and the twin's path. The twin is served by the very same
/// handler and policy rule as the canonical operation (Draft is Template),
/// so it is documented, but it carries no MCP tool of its own: the canonical
/// operation already names the tool, and one tool does not get two names.
const DRAFT_ALIASES: [(&str, &str, &str, &str); 1] = [(
    "/app/api/templates/validate",
    "/app/api/drafts/validate",
    "validateTemplate",
    "validateDraft",
)];

/// Document each [`DRAFT_ALIASES`] twin: a copy of the canonical path item
/// with its own `operationId`, a summary that names the alias, and no
/// `x-mcp-tool`.
fn add_draft_aliases(document: &mut Value) {
    for (canonical, twin, canonical_id, twin_id) in DRAFT_ALIASES {
        let mut item = document["paths"][canonical].clone();
        for operation in operations(&mut item) {
            operation.remove("x-mcp-tool");
            let summary = operation
                .get("summary")
                .and_then(Value::as_str)
                .map(|summary| {
                    format!(
                        "{} (Draft is Template: same as `{canonical}`)",
                        summary.replace("Template", "Draft")
                    )
                });
            operation.extend(summary.map(|summary| ("summary".into(), Value::String(summary))));
            operation.insert("operationId".into(), Value::String(twin_id.to_string()));
        }
        for operation in operations(&mut document["paths"][canonical]) {
            operation.insert(
                "operationId".into(),
                Value::String(canonical_id.to_string()),
            );
        }
        document["paths"][twin] = item;
    }
}

/// The operations of one path item.
fn operations(item: &mut Value) -> impl Iterator<Item = &mut serde_json::Map<String, Value>> {
    let entries = item.as_object_mut().into_iter().flatten();
    entries.filter_map(|(_, operation)| operation.as_object_mut())
}

fn add_inbox_attachment_operation(document: &mut Value) {
    let parameters = ["id", "conversation_id", "message_id", "asset_id"]
        .map(|name| json!({"name": name, "in": "path", "required": true, "schema": {"type": "string", "format": "uuid"}}));
    document["paths"]["/app/api/projects/{id}/inbox/{conversation_id}/messages/{message_id}/attachments/{asset_id}"] = json!({"get": {
        "operationId": "downloadInboxMessageAttachment", "tags": ["Inbox"],
        "summary": "Download a Project Message attachment",
        "description": "Requires a Lawyer participating in the Project. The Conversation must belong to that Project, the Message to that Conversation, and the Asset to that Message and Firm. The attachment retains its provider filename; bare Inbox assets do not need a Project document identity.",
        "parameters": parameters,
        "responses": {
            "200": {"description": "Attachment bytes with Content-Disposition attachment and the provider filename", "content": {"application/octet-stream": {"schema": {"type": "string", "format": "binary"}}}},
            "401": {"description": "No authenticated session"},
            "403": {"description": "The caller is not Lawyer tier"},
            "404": {"description": "No visible Project/Conversation/Message attachment with these identities"}
        }
    }});
}

fn fi_import_mapping_schema() -> Value {
    let optional_column = json!({"type": ["string", "null"], "description": "Exact CSV header, or null when absent."});
    json!({
        "type": "object", "additionalProperties": false,
        "required": ["columns", "kinds", "directions", "timestamp_format", "timestamp_separator", "timezone", "duration_unit"],
        "properties": {
            "columns": {
                "type": "object", "additionalProperties": false,
                "required": ["kind", "direction", "counterparty", "timestamp"],
                "properties": {
                    "kind": {"type": "string"}, "direction": {"type": "string"},
                    "counterparty": {"type": "string", "description": "Counterparty telephone-number header."},
                    "timestamp": {"type": "array", "minItems": 1, "maxItems": 2, "items": {"type": "string"}},
                    "duration": optional_column, "identity": optional_column, "status": optional_column
                }
            },
            "kinds": {"type": "object", "minProperties": 1, "maxProperties": 32, "additionalProperties": {"enum": ["call", "sms"]}},
            "directions": {"type": "object", "minProperties": 1, "maxProperties": 32, "additionalProperties": {"enum": ["inbound", "outbound"]}},
            "statuses": {"type": "object", "default": {}, "maxProperties": 32, "additionalProperties": {"enum": ["completed", "missed", "unknown"]}},
            "timestamp_format": {"type": "string", "minLength": 1, "maxLength": 128, "description": "Explicit Chrono strftime format; embedded_offset requires an offset-bearing format. Local times must resolve uniquely in the declared timezone."},
            "timestamp_separator": {"type": "string", "maxLength": 8, "description": "Join separator when timestamp names two headers; required even for one header."},
            "timezone": {"oneOf": [
                {"type": "object", "additionalProperties": false, "required": ["mode"], "properties": {"mode": {"const": "embedded_offset"}}},
                {"type": "object", "additionalProperties": false, "required": ["mode", "value"], "properties": {"mode": {"const": "iana"}, "value": {"type": "string", "description": "IANA timezone, such as America/Los_Angeles."}}},
                {"type": "object", "additionalProperties": false, "required": ["mode", "value"], "properties": {"mode": {"const": "fixed_offset"}, "value": {"type": "string", "description": "Fixed offset, such as -08:00."}}}
            ]},
            "duration_unit": {"enum": ["seconds", "minutes"], "description": "Explicit source duration unit, normalized to whole seconds; invalid or inexact values are refused."}
        }
    })
}

fn add_assign_matches_operation(document: &mut Value) {
    let decision = json!({"oneOf": [
        {"type": "object", "required": ["decision", "project_id"],
         "properties": {"decision": {"const": "assigned"}, "project_id": {"type": "string", "format": "uuid"}}},
        {"type": "object", "required": ["decision", "project_id"],
         "properties": {"decision": {"const": "proposed"}, "project_id": {"type": "string", "format": "uuid"}}},
        {"type": "object", "required": ["decision", "reason"],
         "properties": {"decision": {"const": "left_in_inbox"},
                        "reason": {"enum": ["no_sender_person", "no_match", "ambiguous"],
                                   "description": "no_sender_person: the From address resolves to no Person row; no_match: identifying addresses named no open Project; ambiguous: more than one open Project matched."}}},
        {"type": "object", "required": ["decision", "project_id"],
         "properties": {"decision": {"const": "already_filed"}, "project_id": {"type": "string", "format": "uuid"}}}
    ]});
    let thread = json!({
        "type": "object", "required": ["message", "conversation_id", "from", "decision", "steps", "applied"],
        "properties": {
            "message": {"type": "string", "format": "uuid"},
            "conversation_id": {"type": "string", "format": "uuid"},
            "from": {"type": "string", "description": "The stored sender address. Empty for scheduled previews."},
            "subject": {"type": ["string", "null"]},
            "decision": decision,
            "steps": {"type": "array", "description": "The decision-tree steps that ran, in order. Each also writes one `inbox triage step` log.",
                      "items": {"type": "object",
                                "required": ["step", "outcome", "reason", "project_id", "jurisdiction", "court", "sender_rule"],
                                "properties": {
                                    "step": {"enum": ["already_filed", "sender_rule", "case_lookup", "jev_scoped", "address_match", "jev_full"]},
                                    "outcome": {"enum": ["assigned", "proposed", "left_in_inbox", "continue", "already_filed"]},
                                    "reason": {"type": ["string", "null"]},
                                    "project_id": {"type": ["string", "null"], "format": "uuid"},
                                    "jurisdiction": {"type": ["string", "null"], "description": "Null until a court rule tags it."},
                                    "court": {"type": ["string", "null"]},
                                    "sender_rule": {"type": ["string", "null"]}}}},
            "copy_of": {"type": "string", "format": "uuid", "description": "The first copy of this original in the current page, when this row is a later mailbox copy."},
            "archive": {"type": "boolean", "description": "True when the original is already filed and the message can leave the inbox with no new filing."},
            "applied": {"const": false, "description": "The preview does not apply the proposal."}
        }
    });
    document["paths"]["/app/api/inbox/assign-matches"] = json!({"post": {
        "operationId": "assignInboxMatches", "tags": ["Inbox"],
        "summary": "Preview Inbox Project matches",
        "description": "Requires lawyer-tier access. Each page considers up to 50 unprocessed, unattributed email messages visible to the caller in oldest-first order. The first step looks up the RFC 5322 Message-ID, then the original SHA-256, against filed Communications and the Inbox. An already filed original decides already_filed and sets archive. A later copy of a message in this page attaches to the first copy's decision. Otherwise the preview proposes assignments by matching From/To/Cc addresses against the Person CRM and same-Firm open Project participations. Shared inboxes are non-identifying. The preview leaves the Inbox and Projects unchanged. Each proposed filing requires individual lawyer confirmation. The learned Jev method is unreachable until the zero-data-retention gate confirms. Scheduled previews require the configured actor and use only address matches in the configured mailbox, Firm, and Brand. They omit sender and subject.",
        "requestBody": {"required": true, "content": {"application/json": {"schema": {
            "type": "object", "additionalProperties": false,
            "properties": {"apply": {"const": false, "default": false, "description": "An older client requesting true receives a confirmation-required error."},
                "scheduled": {"type": "boolean", "default": false, "description": "Use the server-configured mailbox scope and return only identifiers and decisions."},
                "after": {"type": "array", "minItems": 2, "maxItems": 2, "items": {"type": "string"}, "description": "Continuation cursor decoded from the preceding response header."}}
        }}}},
        "responses": {
            "200": {"description": "One preview result per considered Message", "headers": {"x-navigator-next-cursor": {"description": "JSON continuation cursor when more eligible messages remain.", "schema": {"type": "string"}}}, "content": {"application/json": {"schema": {"type": "array", "items": thread}}}},
            "400": {"description": "Batch apply requires individual filing confirmation"},
            "401": {"description": "No authenticated session"},
            "403": {"description": "The caller is not Lawyer tier"},
            "500": {"description": "Database, storage, or Inbox authority unavailable"}
        }
    }});
}

fn add_fi_import_operation(document: &mut Value) {
    let imported = json!({"type": "array", "items": {
        "type": "object", "required": ["row", "message_id", "conversation_id", "deduped"],
        "properties": {"row": {"type": "integer"}, "message_id": {"type": "string", "format": "uuid"},
            "conversation_id": {"type": "string", "format": "uuid"}, "deduped": {"type": "boolean"}}
    }});
    let preview = json!({"type": "object", "required": ["dry_run", "new", "existing", "conflicts", "rows", "imported"],
        "properties": {"dry_run": {"type": "boolean"}, "new": {"type": "integer"}, "existing": {"type": "integer"}, "conflicts": {"type": "integer"},
            "imported": {"type": "array", "maxItems": 0}, "rows": {"type": "array", "items": {
                "type": "object", "required": ["row", "status", "kind", "direction", "occurred_at", "duration_seconds"],
                "properties": {"row": {"type": "integer"}, "status": {"enum": ["new", "identical", "conflict"]},
                    "kind": {"enum": ["call", "sms"]}, "direction": {"enum": ["inbound", "outbound"]},
                    "occurred_at": {"type": "string", "format": "date-time"}, "duration_seconds": {"type": ["integer", "null"]}}
            }}}
    });
    let partial = json!({"type": "object", "required": ["dry_run", "failed_row", "error", "imported", "reconcile"],
        "properties": {"dry_run": {"const": false}, "failed_row": {"type": "integer"}, "error": {"type": "string"},
            "imported": imported, "outcome_may_be_committed": {"type": "boolean", "description": "Storage uncertainty may include the failed row; absent for attribution failures."},
            "reconcile": {"type": "string", "description": "Retry the unchanged batch and Project to reconcile source identities."}}
    });
    let committed = json!({"type": "object", "required": ["dry_run", "new", "existing", "conflicts", "imported"],
        "properties": {"dry_run": {"const": false}, "new": {"type": "integer"}, "existing": {"type": "integer"},
            "conflicts": {"const": 0}, "imported": imported}
    });
    document["paths"]["/app/api/inbox/import/fi"] = json!({"post": {
        "operationId": "importFiMetadata", "tags": ["Inbox"], "summary": "Preview or import Google Fi call and SMS metadata",
        "description": "Requires lawyer-tier access, a same-Firm Brand, and native PostgreSQL Inbox authority even for preview. Explicit mappings name CSV headers, values, timestamp format, timezone, and duration units; no header or timezone guessing. Both historical directions are recorded without an author, raw-payload archive, outbound dispatch, or Fi bill. Optional visible Project attribution is initial-only. Defaults to dry-run preview. Up to 4 MiB decoded CSV and 10,000 rows; the JSON request limit is 8 MiB. Full parsing and identity preflight precede writes; later failures may leave the reported imported rows committed. Retry the unchanged batch and Project to reconcile, including a possibly committed failed row after storage uncertainty.",
        "requestBody": {"required": true, "content": {"application/json": {"schema": {
            "type": "object", "additionalProperties": false, "required": ["account", "brand", "mapping", "payload_base64"],
            "properties": {"account": {"type": "string", "description": "Google Fi account telephone number in E.164 format."},
                "brand": {"type": "string", "description": "Same-Firm Brand key."},
                "project": {"type": ["string", "null"], "description": "Optional visible Project code."},
                "mapping": fi_import_mapping_schema(), "payload_base64": {"type": "string", "contentEncoding": "base64", "description": "Metadata CSV bytes; raw payload is not archived."},
                "dry_run": {"type": "boolean", "default": true}}
        }}}},
        "responses": {
            "200": {"description": "Read-only preview", "content": {"application/json": {"schema": preview}}},
            "201": {"description": "Imported or reconciled metadata", "content": {"application/json": {"schema": committed}}},
            "400": {"description": "Invalid account, mapping, CSV, payload, scope selection, or decoded byte/row limit"},
            "401": {"description": "No authenticated session"}, "403": {"description": "Lawyer-tier access required"},
            "404": {"description": "Brand or Project absent or outside the caller's Firm/scope"},
            "409": {"description": "Preflight identity conflicts (no writes), or a conflict after earlier rows committed", "content": {"application/json": {"schema": {"oneOf": [preview, partial]}}}},
            "413": {"description": "JSON request exceeds the body limit"},
            "500": {"description": "Native Inbox authority, database, or dependency projection unavailable"},
            "503": {"description": "Import busy, storage uncertainty, or Project attribution needs reconciliation; earlier rows may be committed", "content": {"application/json": {"schema": partial}}}
        }
    }});
}

fn add_inbox_import_operation(document: &mut Value) {
    let project = json!({"type": ["string", "null"], "description": "Optional visible Project code for attribution."});
    let attachment = json!({
        "type": "object", "required": ["filename", "content_type", "size_bytes", "asset_id"],
        "properties": {
            "filename": {"type": "string", "description": "Original provider filename."},
            "content_type": {"type": "string"}, "size_bytes": {"type": "integer", "minimum": 0},
            "asset_id": {"type": "string", "format": "uuid"}
        }
    });
    let message = json!({
        "type": "object", "required": ["message_id", "conversation_id", "deduped", "direction", "attachments"],
        "properties": {
            "message_id": {"type": "string", "format": "uuid"},
            "conversation_id": {"type": "string", "format": "uuid"},
            "deduped": {"type": "boolean", "description": "The Message already existed; interrupted filing or attribution can still finish."},
            "direction": {"type": "string", "enum": ["inbound", "outbound"]},
            "attachments": {"type": "array", "items": attachment}
        }
    });
    let preview = json!({
        "type": "object", "required": ["source", "mailbox", "dry_run", "would_import", "project"],
        "properties": {
            "source": {"type": "string"}, "mailbox": {"type": "string"},
            "dry_run": {"const": true}, "would_import": {"type": "integer", "minimum": 1}, "project": project
        }
    });
    let imported = json!({
        "type": "object", "required": ["source", "mailbox", "archived_key", "project", "imported"],
        "properties": {
            "source": {"type": "string"}, "mailbox": {"type": "string"},
            "archived_key": {"type": "string", "description": "The Firm-scoped verbatim payload object key."},
            "project": project, "imported": {"type": "array", "minItems": 1, "items": message}
        }
    });
    document["paths"]["/app/api/inbox/import"] = json!({"post": {
        "operationId": "importInboxMessages", "tags": ["Inbox"], "summary": "Import historical Messages without sending",
        "description": "Requires lawyer-tier access; writing imports also requires the PostgreSQL Inbox authority. Imports RFC 5322 email or a LinkedIn messages.csv export. The mailbox identifies the importing account. Gmail imports require the caller’s verified mailbox and current Firm membership. They scan attachments and stage clean files in My Inbox for individual filing approval. Other imports may name a Project if the caller has access. Filed content is internal by default. Retries reuse Messages and finish missing attachment filings. A dry run parses and previews without archiving or writing records.",
        "requestBody": {"required": true, "content": {"application/json": {"schema": {
            "type": "object", "additionalProperties": false, "required": ["source", "mailbox", "payload_base64"],
            "properties": {
                "source": {"type": "string", "enum": ["email", "gmail", "linkedin"]},
                "gmail_thread_id": {"type": "string", "minLength": 1, "maxLength": 128, "pattern": "^[A-Za-z0-9_-]+$", "description": "Optional provider thread ID for the verified Gmail source."},
                "mailbox": {"type": "string", "minLength": 1, "description": "Mailbox address or LinkedIn profile URL."},
                "payload_base64": {"type": "string", "contentEncoding": "base64", "description": "Verbatim .eml or CSV payload bytes."},
                "project": project, "dry_run": {"type": "boolean", "default": false}
            }
        }}}},
        "responses": {
            "200": {"description": "Dry-run preview; nothing written", "content": {"application/json": {"schema": preview}}},
            "201": {"description": "Imported or resumed Messages", "content": {"application/json": {"schema": imported}}},
            "400": {"description": "Invalid source, mailbox, payload, Project code, or ambiguous Firm"},
            "401": {"description": "No authenticated session"},
            "403": {"description": "Lawyer-tier access or verified Gmail mailbox scope required"},
            "404": {"description": "Project or Conversation outside the caller's scope"},
            "413": {"description": "Payload or Gmail attachment exceeds its size limit"},
            "422": {"description": "Malware detected in a Gmail attachment"},
            "500": {"description": "Database, storage, or Inbox authority unavailable"},
            "503": {"description": "Gmail attachment scanner unavailable"}
        }
    }});
}

fn add_cli_operations(document: &mut Value) {
    document["paths"]["/app/api/mail/plan"] = json!({
        "post": {
            "summary": "Build a read-only per-Project client email readiness plan for a template",
            "description": "List existing unsent drafts in the lawyer's mailbox first, pass any matching Project codes or recipient addresses, then set drafts_checked to true. While drafts_checked is false, any otherwise-ready Project is held with drafts_not_checked.",
            "requestBody": {
                "required": true,
                "content": {
                    "application/json": {
                        "schema": {
                            "type": "object",
                            "required": ["template"],
                            "properties": {
                                "template": { "type": "string" },
                                "drafts_checked": {
                                    "type": "boolean",
                                    "default": false,
                                    "description": "Set to true after listing existing unsent drafts in the mailbox and supplying any matches."
                                },
                                "existing_draft_projects": {
                                    "type": "array",
                                    "items": { "type": "string" }
                                },
                                "existing_draft_recipients": {
                                    "type": "array",
                                    "items": { "type": "string", "format": "email" }
                                }
                            }
                        }
                    }
                }
            },
            "responses": {
                "200": { "description": "One readiness row per readable Project without creating, changing, or sending mail" },
                "400": { "description": "Missing template name" },
                "401": { "description": "Sign in required" },
                "403": { "description": "Lawyer role required" }
            }
        }
    });
    document["paths"]["/app/api/mail-signature"] = json!({
        "get": {
            "summary": "Read the signed-in lawyer's mail signature",
            "parameters": [{ "name": "account", "in": "query", "required": true,
                "schema": { "type": "string", "format": "email" } }],
            "responses": {
                "200": { "description": "Signature with Person id and revision" },
                "404": { "description": "No signature for the caller's account" }
            }
        }
    });
    document["paths"]["/app/api/forms/{code}/blank"] = json!({
        "get": {
            "summary": "Read a pin-verified registered form blank",
            "parameters": [{ "name": "code", "in": "path", "required": true,
                "schema": { "type": "string" } }],
            "responses": {
                "200": { "description": "Form blank", "content": { "application/pdf": {
                    "schema": { "type": "string", "format": "binary" }
                } } },
                "404": { "description": "Unknown form code" }
            }
        }
    });
    let fields = &mut document["components"]["schemas"]["CreatePersonRequest"]["properties"];
    fields["project_id"] = json!({ "type": ["string", "null"], "format": "uuid",
        "description": "Optional Project context; requires participation when supplied by a Lawyer." });
    fields["firm_id"] = json!({ "type": ["string", "null"], "format": "uuid",
        "description": "Firm-role grants require an administered Firm; Project context must agree." });
    document["paths"]["/app/api/people"]["post"]["description"] = json!(
        "Lawyers create client contacts without a Project requirement. Admins may also grant Lawyer or Clerk roles within an administered Firm. Only Owners create Admins or Owners. Creation grants no Project participation."
    );
}

#[allow(clippy::too_many_lines)]
fn canonical_document(base: &str) -> Value {
    let contact_url = base.to_string();
    let stripe_key_parameters = json!([
      { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
      { "name": "account", "in": "path", "required": true, "schema": { "type": "string", "enum": ["nevada", "operating"] } },
      { "name": "kind", "in": "path", "required": true, "schema": { "type": "string", "enum": ["publishable", "secret"] } },
      { "name": "mode", "in": "path", "required": true, "schema": { "type": "string", "enum": ["sandbox", "live"] } }
    ]);
    json!({
      "openapi": "3.1.0",
      "info": {
        "title": "Neon Law Navigator API",
        "version": "0.1.0",
        "description":
          "JSON listings and commands for the Neon Law Navigator domain tables, plus a stateless \
           markdown notation validator. The surface itself lives under `/app/api`, and every \
           endpoint requires OIDC authentication — either a browser session cookie issued by \
           the OAuth flow at `/auth/login`, or a JWT bearer token. This document and the \
           Swagger UI that renders it (at `/app/api` and its shorter alias `/api`) are public: \
           reading the reference needs no session, only calling an operation it describes does. \
           The MCP endpoint at `/mcp` (JSON-RPC, Google OAuth bearer) is documented separately.",
        "contact": { "name": FIRM_BRAND.site_name, "url": contact_url }
      },
      "servers": [
        { "url": base, "description": "Production" }
      ],
      "security": [
        { "bearerAuth": [] },
        { "sessionCookie": [] }
      ],
      "paths": {
        "/app/api/mail-signature": {
          "get": {
            "summary": "Read the signed-in lawyer's stored mail signature",
            "parameters": [{"name": "account", "in": "query", "required": true, "schema": {"type": "string"}}],
            "responses": {
              "200": {"description": "The sending account's signature body and revision"},
              "401": {"description": "Authentication required"},
              "403": {"description": "Lawyer tier required"},
              "404": {"description": "Account does not belong to this person, or no signature exists"},
              "500": {"description": "Signature storage is unavailable"}
            }
          }
        },
        "/app/api/people": {
          "get": {
            "summary": "List people, one page at a time",
            "x-mcp-tool": "show_person",
            "description":
              "JSON:API filtering, sorting, and pagination. `filter[name]` and \
               `filter[email]` match a case-insensitive substring. `filter[search]` matches a \
               case-insensitive substring in either field. `sort` takes `name` and \
               `email`, comma separated, `-` for descending; the default is `name`. \
               `page[size]` is 1 to 100 (default 50). Follow `links.next` / `links.prev`. \
               A cursor walk uses opaque `page[after]` / `page[before]` values valid only \
               for the sort they were cut for. `page[offset]` skips that many rows and \
               returns that offset and the match count in `meta.page`; it cannot be \
               combined with a cursor. An unsupported member or a stale cursor is a 400.",
            "parameters": [
              { "name": "filter[name]", "in": "query", "schema": { "type": "string" } },
              { "name": "filter[email]", "in": "query", "schema": { "type": "string" } },
              { "name": "filter[search]", "in": "query", "schema": { "type": "string" } },
              { "name": "sort", "in": "query", "schema": { "type": "string", "example": "-name,email" } },
              { "name": "page[size]", "in": "query",
                "schema": { "type": "integer", "minimum": 1, "maximum": 100, "default": 50 } },
              { "name": "page[offset]", "in": "query",
                "schema": { "type": "integer", "minimum": 0, "default": 0 } },
              { "name": "page[after]", "in": "query", "schema": { "type": "string" } },
              { "name": "page[before]", "in": "query", "schema": { "type": "string" } }
            ],
            "responses": {
              "200": { "description": "One page of people", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/PersonPage" }
              } } },
              "400": { "description": "Unsupported filter, sort, or page member, or a stale cursor",
                "content": { "application/json": {
                  "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          },
          "post": {
            "summary": "Create a person",
            "x-mcp-tool": "create_person",
            "description":
              "Creates one Person row. The `role` field defaults conservatively to `client`; \
               supported values are `owner`, `admin`, `lawyer`, `clerk`, and `client`, and non-empty invalid \
               values are rejected. Blank structured legal-name fields are stored as null. \
               Lawyers create Clients. Admins can also create Lawyers and Clerks. \
               Only Owners can create Admins or Owners.",
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/CreatePersonRequest" }
              } }
            },
            "responses": {
              "201": { "description": "Created person", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Person" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "400": { "description": "Validation failed", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "Email already exists", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/firms/{id}/people": {
          "post": {
            "summary": "Create a Person through a Firm's administration boundary",
            "description": "Requires the Firm's Admin or an Owner. Only an Owner may create an Admin. \
                            The path selects the Firm membership. No Project participation is granted.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/CreatePersonRequest" }
              } }
            },
            "responses": {
              "201": { "description": "Created Person", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Person" }
              } } },
              "400": { "description": "Validation failed" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Insufficient authority for the operation or requested role" },
              "404": { "description": "Firm is unavailable to the caller" },
              "409": { "description": "Email already exists" }
            }
          }
        },
        "/app/api/people/{id}": {
          "get": {
            "summary": "Get one person by id",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "Person", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/DirectoryPerson" }
              } } },
              "404": { "description": "Not found" }
            }
          },
          "patch": {
            "summary": "Update a person",
            "description":
              "Updates one Person row. A blank/absent `role` preserves the row's current role; \
               a submitted `role` is honored only for `admin` callers (a `lawyer` caller's role \
               change is ignored) and the bootstrap Owner is pinned to `owner`. An Admin cannot \
               edit or assign Owner. Structured \
               legal-name fields preserve an omitted value and store a present-but-blank one as \
               null. Authorization: the caller's `persons.role` must be `lawyer` or `admin`; \
               anonymous, `client`, and non-lawyer `clerk` callers are rejected.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/UpdatePersonRequest" }
              } }
            },
            "responses": {
              "200": { "description": "Updated person", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Person" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "400": { "description": "Validation failed", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No person with that id", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "Email already exists", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          },
          "delete": {
            "summary": "Delete a person",
            "description":
              "Deletes one Person row. The configured bootstrap Owner (see \
               `NAVIGATOR_BOOTSTRAP_OWNER_EMAIL`) is undeletable and returns 409. \
               Authorization: the caller's `persons.role` must be `lawyer` or `admin`; \
               anonymous and `client` callers are rejected.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "Deleted person", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Person" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No person with that id", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The bootstrap Owner cannot be deleted", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/people/merge": {
          "post": {
            "summary": "Merge a duplicate Person into the Person to keep",
            "description":
              "Moves every relationship the dropped Person holds (Conflict-Check Graph edges, \
               Project participation, Relationship Log rows, and the rest) to the kept Person, \
               keeps both email addresses on the kept Person as aliases, and deletes the \
               duplicate last. Both Persons are named by an email they answer to. Only a client \
               Person can be dropped. Authorization: the caller's `persons.role` must be \
               `lawyer` or `admin`; scoped sessions are refused.",
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "type": "object", "required": ["keep", "drop"], "properties": {
                "keep": { "type": "string", "description": "Email of the Person to keep" },
                "drop": { "type": "string", "description": "Email of the duplicate to remove" }
              } }
            } } },
            "responses": {
              "200": { "description": "Merged", "content": { "application/json": {
                "schema": { "type": "object", "properties": {
                  "kept_id": { "type": "string", "format": "uuid" },
                  "dropped_id": { "type": "string", "format": "uuid" },
                  "emails": { "type": "array", "items": { "type": "string" } }
                } }
              } } },
              "400": { "description": "Keep and drop are the same Person", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin, or the session is scoped", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No Person answers to one of the emails", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The Person to drop is not a client", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/people/{id}/primary-email": {
          "patch": {
            "summary": "Correct and attest to a Person's primary email",
            "description": "A signed-in Admin verifies the corrected address with the Person. Records the actor and attestation on a changed address. A repeated correction records no further event.",
            "parameters": [{ "name": "id", "in": "path", "required": true,
              "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": {
              "required": true,
              "content": { "application/json": { "schema": { "type": "object", "required": ["email"],
                "properties": { "email": { "type": "string", "format": "email" } } } } }
            },
            "responses": {
              "200": { "description": "Updated Person" },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Admin authority required", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "Person not found" },
              "409": { "description": "Address already belongs to another Person or the Person edit is blocked" }
            }
          }
        },
        "/app/api/people/{id}/welcome": {
          "post": {
            "summary": "Send this person the welcome email",
            "x-mcp-tool": "send_welcome_email",
            "description":
              "Renders and dispatches the welcome email to the Person, journaling one \
               `sent_emails` row per attempt. Authorization: the caller's `persons.role` must be \
               `lawyer` or `admin`; anonymous and `client` callers are rejected.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "Welcome email dispatched", "content": { "application/json": {
                "schema": { "type": "object", "properties": { "status": { "type": "string" } } }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No person with that id", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "502": { "description": "The email could not be dispatched", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/brands/{key}": {
          "delete": {
            "operationId": "deleteBrand",
            "summary": "Delete an unworn Brand",
            "description": "Deletes the Brand row. Refused while any Firm wears it or any Project names it: detach it first. Uploaded logo and font objects stay in the public assets bucket. Owner, or the owning Firm's Admin DRI.",
            "parameters": [{ "name": "key", "in": "path", "required": true, "schema": { "type": "string" } }],
            "responses": {
              "204": { "description": "The Brand is deleted" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is not Owner or Admin, or holds a scoped session" },
              "404": { "description": "Brand unavailable to this caller" },
              "409": { "description": "A Firm still wears the Brand or a Project names it" }
            }
          },
          "patch": {
            "summary": "Update a brand's typeface and palette",
            "description":
              "Sets the brand row's typeface and palette. `typeface` is `\"uploaded\"` or one \
               of the closed catalog ids in `views::brand`; free CSS is refused. The path \
               parameter is the brand key string, not a UUID. Every brand is Firm-scoped: \
               Owner may edit any Firm's brand, and that Firm's own Admin DRI may edit its \
               own. Lawyer and Clerk are denied.",
            "parameters": [
              { "name": "key", "in": "path", "required": true,
                "schema": { "type": "string" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/UpdateBrandPresentationRequest" }
              } }
            },
            "responses": {
              "200": { "description": "Updated brand", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Brand" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Caller may not edit this brand", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "400": { "description": "Typeface or palette is not on the closed list", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No brand with that key", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/brands/{key}/letterhead": {
          "get": {
            "summary": "Read a brand's resolved letterhead",
            "description":
              "Returns the letterhead row the brand's letters wear, fully resolved — an \
               unset line is the brand's own fallback, and the firm's legal name is always \
               the brand's own `legal_entity`. The CLI's `notation` render reads this door \
               with the `site login` bearer (LAW-341) instead of the deployment's stores \
               directly. Authorization: lawyer tier and above; a client or clerk session \
               is refused, and an unknown key answers the same bare 404 every brand door \
               gives (ENG-626).",
            "parameters": [
              { "name": "key", "in": "path", "required": true,
                "schema": { "type": "string" } }
            ],
            "responses": {
              "200": { "description": "The resolved letterhead row", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/BrandLetterhead" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Caller is below lawyer tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No brand with that key", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/entities": {
          "get": {
            "summary": "List Entities visible in the caller’s Firm directory",
            "x-mcp-tool": "list_entities",
            "responses": {
              "200": { "description": "Entity list", "content": { "application/json": {
                "schema": { "type": "array", "items": { "$ref": "#/components/schemas/DirectoryEntity" } }
              } } }
            }
          },
          "post": {
            "summary": "Create an entity",
            "description":
              "Creates one Entity row from a name, an entity type, and a jurisdiction. \
               The name is required and trimmed; the type and jurisdiction must reference \
               existing rows. Entity names are deliberately not unique — namesakes are real — \
               with one exception: the firm's own anchor Entity (`NAVIGATOR_BOOTSTRAP_COMPANY`, \
               falling back to the shipped firm) cannot be duplicated and returns 409. \
               Authorization: the caller's `persons.role` must be `lawyer` or `admin`; \
               anonymous, `client`, and non-lawyer `clerk` callers are rejected.",
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/CreateEntityRequest" }
              } }
            },
            "responses": {
              "201": { "description": "Created entity", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Entity" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "400": { "description": "Validation failed: a blank name, or an entity type or jurisdiction that references no existing row", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The firm anchor entity already exists", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/firms": {
          "get": {
            "summary": "List Firms the caller may administer",
            "description":
              "Owner sees every Firm. Admin sees only Firms where their membership admits `manage_membership`. \
               This directory lets the CLI resolve a Firm name and discover the brand keys each authorized Firm wears.",
            "responses": {
              "200": { "description": "Visible Firm ids, names, slugs, and brand keys", "content": { "application/json": {
                "schema": { "type": "array", "items": { "type": "object", "required": ["id", "name", "slug", "brands"], "properties": {
                  "id": { "type": "string", "format": "uuid" },
                  "name": { "type": "string" },
                  "brands": { "type": "array", "items": { "type": "string" } },
                  "approved_email_domain": { "type": ["string", "null"], "description": "The primary email domain new firm-side assignments require; null when the Firm sets none." },
                  "slug": { "type": "string", "description": "The Firm's immutable slug, which names its Forgejo organization." }
                } } }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Owner or Admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/firm-libraries": {
          "get": {
            "summary": "List the caller's Firm Libraries",
            "description":
              "Every Firm the caller belongs to (a Firm role, or participation in a Project the Firm owns), sorted by slug, \
               with the https clone URL of the Firm's `library` repository on this deployment's Forgejo. No other Firm is listed. \
               `repository_url` is null when the Firm has no recorded Forgejo organization or the deployment has no Forgejo. \
               Scoped sessions are refused.",
            "tags": ["Firms"],
            "responses": {
              "200": { "description": "The caller's Firms and their library clone URLs", "content": { "application/json": {
                "schema": { "type": "array", "items": { "type": "object", "required": ["name", "slug", "repository_url"], "properties": {
                  "name": { "type": "string", "description": "The Firm's display name." },
                  "slug": { "type": "string", "description": "The Firm's immutable slug." },
                  "repository_url": { "type": ["string", "null"], "description": "`<forgejo root>/<organization>/library.git`." }
                } } }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Scoped session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/firms/{id}": {
          "patch": {
            "operationId": "renameFirm",
            "summary": "Rename a Firm",
            "description": "Sets the Firm's display name. The slug, and the Forgejo organization it names, is unchanged. Owner, or an Admin whose membership admits `manage_membership` on the Firm.",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["name"], "properties": { "name": { "type": "string" } } } } } },
            "responses": {
              "200": { "description": "The renamed Firm", "content": { "application/json": { "schema": {
                "type": "object", "required": ["id", "name", "slug"], "properties": {
                  "id": { "type": "string", "format": "uuid" }, "name": { "type": "string" }, "slug": { "type": "string" } } } } } },
              "400": { "description": "The name is empty" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is not Owner or Admin, or holds a scoped session" },
              "404": { "description": "Firm unavailable to this caller" }
            }
          },
          "delete": {
            "operationId": "deleteFirm",
            "summary": "Delete an empty Firm",
            "description": "Deletes a Firm and its memberships. Refused while the Firm owns any Project or Brand: move those first. Owner, or an Admin whose membership admits `manage_membership` on the Firm.",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": {
              "204": { "description": "The Firm is deleted" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is not Owner or Admin, or holds a scoped session" },
              "404": { "description": "Firm unavailable to this caller" },
              "409": { "description": "The Firm still owns a Project or a Brand" }
            }
          }
        },
        "/app/api/firms/{id}/members": {
          "post": {
            "operationId": "addFirmMember",
            "summary": "Give an existing Person a Firm membership",
            "description": "Grants the Person who answers to `email` the membership their role names; never the Admin DRI. Owner, or an Admin whose membership admits `manage_membership` on the Firm. An Admin reaches only a Person already in the Firm's directory, and only the Owner grants an Admin membership.",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["email"], "properties": { "email": { "type": "string" } } } } } },
            "responses": {
              "201": { "description": "The new membership", "content": { "application/json": { "schema": {
                "type": "object", "required": ["person_id", "firm_id", "membership"], "properties": {
                  "person_id": { "type": "string", "format": "uuid" }, "firm_id": { "type": "string", "format": "uuid" },
                  "membership": { "type": "string", "enum": ["admin", "lawyer", "clerk"] } } } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is not Owner or Admin, or holds a scoped session" },
              "404": { "description": "Firm or Person unavailable to this caller" },
              "409": { "description": "The Person already belongs to the Firm, or is a client" }
            }
          },
          "delete": {
            "operationId": "removeFirmMember",
            "summary": "Remove a Person's Firm membership",
            "description": "Removes the membership of the Person who answers to `email`. Owner, or an Admin whose membership admits `manage_membership` on the Firm. Removing an Admin takes the Firm's Admin DRI, and the Admin DRI itself is refused: transfer the designation first. Project participation is unchanged.",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["email"], "properties": { "email": { "type": "string" } } } } } },
            "responses": {
              "204": { "description": "The Person no longer belongs to the Firm" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is not Owner or Admin, or holds a scoped session" },
              "404": { "description": "Firm, Person, or membership unavailable to this caller, or an Admin the caller may not remove" },
              "409": { "description": "The Person is the Firm's Admin DRI" }
            }
          }
        },
        "/app/api/firms/{id}/admin-dri": {
          "get": {
            "operationId": "getFirmAdminDri",
            "summary": "Read the Firm's current Admin DRI",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": {
              "200": { "description": "The current designation", "content": { "application/json": { "schema": {
                "type": "object", "required": ["person_id"], "properties": {
                  "person_id": { "type": ["string", "null"], "format": "uuid" } } } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is not Owner or Admin, or holds a scoped session" },
              "404": { "description": "Firm unavailable to this caller" }
            }
          },
          "put": {
            "operationId": "transferFirmAdminDri",
            "summary": "Transfer the Firm's sole Admin DRI designation",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["person_id"], "properties": {
                "person_id": { "type": "string", "format": "uuid" } } } } } },
            "responses": {
              "204": { "description": "The designation is saved" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is not Owner or holds a scoped session" },
              "404": { "description": "Firm or Person unavailable" },
              "409": { "description": "Person is ineligible for this Firm's designation" }
            }
          }
        },
        "/app/api/firms/{id}/members/demote": {
          "post": {
            "operationId": "demoteFirmAdmin",
            "summary": "Demote an Admin to Lawyer membership in this Firm",
            "description": "Only the Firm's Admin DRI may demote another Admin. Repeating the command returns that Person's Lawyer membership.",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["person_id"], "properties": {
                "person_id": { "type": "string", "format": "uuid" } } } } } },
            "responses": {
              "200": { "description": "The Person's saved Lawyer membership", "content": { "application/json": { "schema": {
                "type": "object", "required": ["person_id", "firm_id", "membership", "is_dri"], "properties": {
                  "person_id": { "type": "string", "format": "uuid" },
                  "firm_id": { "type": "string", "format": "uuid" },
                  "membership": { "const": "lawyer" }, "is_dri": { "const": false } } } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is not Owner or Admin, or holds a scoped session" },
              "404": { "description": "Firm, Person or membership unavailable to this caller" },
              "409": { "description": "The Person is the Firm's current Admin DRI" }
            }
          }
        },
        "/app/api/firms/{id}/brands/{key}": {
          "delete": {
            "operationId": "detachFirmBrand",
            "summary": "Stop a Firm wearing a Brand",
            "description": "Removes the Firm's seat on the Brand; the Brand row itself remains. A key the Firm does not wear is a no-op. Owner, or an Admin whose membership admits `manage_membership` on the Firm.",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "key", "in": "path", "required": true, "schema": { "type": "string" } }],
            "responses": {
              "204": { "description": "The Firm no longer wears the Brand" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is not Owner or Admin, or holds a scoped session" },
              "404": { "description": "Firm unavailable to this caller" }
            }
          }
        },
        "/app/api/brands/{key}/firm": {
          "put": {
            "operationId": "moveBrand",
            "summary": "Move a Brand to another Firm",
            "description": "Re-points the Brand's owning Firm and its seat in one transaction, so its public pages name the target Firm's legal entity. Owner only.",
            "tags": ["Firms"],
            "parameters": [{ "name": "key", "in": "path", "required": true, "schema": { "type": "string" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["firm_id"], "properties": { "firm_id": { "type": "string", "format": "uuid" } } } } } },
            "responses": {
              "200": { "description": "The Brand and the Firm it now belongs to", "content": { "application/json": { "schema": {
                "type": "object", "required": ["brand", "firm_id"], "properties": {
                  "brand": { "type": "string" }, "firm_id": { "type": "string", "format": "uuid" } } } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is not Owner or Admin, or holds a scoped session" },
              "404": { "description": "Brand or target Firm unavailable to this caller" }
            }
          }
        },
        "/app/api/firms/{id}/hearing-policy": {
          "put": {
            "summary": "Set a Firm's hearing buffers and daily cap",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "additionalProperties": false,
              "required": ["remote_buffer_minutes", "in_person_buffer_minutes", "daily_cap"],
              "properties": {
                "remote_buffer_minutes": { "type": "integer", "minimum": 0, "maximum": 720 },
                "in_person_buffer_minutes": { "type": "integer", "minimum": 0, "maximum": 720 },
                "daily_cap": { "type": "integer", "minimum": 1, "maximum": 30 }
              }
            } } } },
            "responses": {
              "200": { "description": "Saved Firm hearing policy" },
              "400": { "description": "Invalid hearing policy" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Firm Owner session required" },
              "404": { "description": "Firm unavailable to the caller" }
            }
          }
        },
        "/app/api/mail-provider": {
          "get": {
            "summary": "Read the Firm Mail Provider for a participating Project or the serving Brand",
            "parameters": [{
              "name": "project", "in": "query", "required": false,
              "schema": { "type": "string", "format": "uuid" },
              "description": "Resolve the owning Firm of this Project using the caller's firm-side participation and Firm access."
            }],
            "responses": {
              "200": { "description": "Firm id, mail configuration, and the verified Project id and required mailbox when a Project is selected" },
              "401": { "description": "Sign-in required" },
              "403": { "description": "Firm lawyer session required" },
              "404": { "description": "The Firm is unavailable to this caller." }
            }
          }
        },
        "/app/api/firms/{id}/mail-provider": {
          "put": {
            "summary": "Set the Firm Mail Provider",
            "parameters": [{ "name":"id", "in":"path", "required":true, "schema":{"type":"string","format":"uuid"} }],
            "responses": {
              "204": { "description": "Configuration saved" },
              "400": { "description": "Invalid provider configuration" },
              "401": { "description": "Sign-in required" },
              "403": { "description": "Firm administration required" },
              "404": { "description": "The Firm is unavailable to this caller." }
            }
          }
        },
        "/app/api/firms/{id}/calendar-owner": {
          "get": {
            "operationId": "getFirmCalendarOwner",
            "parameters": [{"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}],
            "responses": {
              "200": {"description": "The effective Calendar owner, or null"},
              "401": {"description": "No authenticated session"},
              "403": {"description": "An interactive Owner session is required"},
              "404": {"description": "Firm not found"}
            }
          },
          "put": {
            "operationId": "setFirmCalendarOwner",
            "parameters": [{"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}],
            "requestBody": {"required":true,"content":{"application/json":{"schema":{"type":"object","required":["owner"],"properties":{"owner":{"type":"string"}}}}}},
            "responses": {
              "204": {"description": "Calendar owner saved"},
              "401": {"description": "No authenticated session"},
              "403": {"description": "An interactive Owner session is required"},
              "404": {"description": "Firm not found"}
            }
          }
        },
        "/app/api/firms/{id}/secrets": {
          "get": {
            "operationId": "listFirmStripeKeys",
            "summary": "List active Stripe key metadata and the deployment mode",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Deployment mode and active keys with account, kind, recorded mode and update time" },
                           "401": { "description": "No authenticated session" },
                           "403": { "description": "Role or session scope refused" },
                           "404": { "description": "Firm unavailable to caller" } }
          }
        },
        "/app/api/firms/{id}/secrets/notion": {
          "get": {
            "operationId": "readFirmNotionCredentialStatus",
            "summary": "Read Firm Notion credential metadata and runtime encryption availability",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Active version and update time, with runtime encryption availability" },
                           "401": { "description": "No authenticated session" },
                           "403": { "description": "Administrative session required" },
                           "404": { "description": "Firm unavailable to caller" } }
          },
          "put": {
            "operationId": "setFirmNotionCredential",
            "summary": "Rotate a Notion token as the Firm's Admin DRI",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/octet-stream": {
              "schema": { "type": "string", "format": "binary", "writeOnly": true } } } },
            "responses": { "204": { "description": "Encrypted token stored" },
                           "400": { "description": "Invalid token or runtime encryption unconfigured" },
                           "401": { "description": "No authenticated session" },
                           "403": { "description": "Administrative session required" },
                           "404": { "description": "Firm unavailable to caller" } }
          },
          "delete": {
            "operationId": "revokeFirmNotionCredential",
            "summary": "Revoke the Firm's stored Notion token",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "204": { "description": "Token revoked in Navigator" },
                           "401": { "description": "No authenticated session" },
                           "403": { "description": "Administrative session required" },
                           "404": { "description": "Firm unavailable to caller" } }
          }
        },
        "/app/api/firms/{id}/secrets/slack": {
          "get": {
            "operationId": "readFirmSlackBotCredentialStatus",
            "summary": "Read Firm Slack bot credential metadata and runtime encryption availability",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Active version and update time, with runtime encryption availability" },
                           "401": { "description": "No authenticated session" },
                           "403": { "description": "Administrative session required" },
                           "404": { "description": "Firm unavailable to caller" } }
          },
          "put": {
            "operationId": "setFirmSlackBotCredential",
            "summary": "Rotate a Slack bot token as the Firm's Admin DRI",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/octet-stream": {
              "schema": { "type": "string", "format": "binary", "writeOnly": true } } } },
            "responses": { "204": { "description": "Encrypted token stored" },
                           "400": { "description": "Invalid token or runtime encryption unconfigured" },
                           "401": { "description": "No authenticated session" },
                           "403": { "description": "Administrative session required" },
                           "404": { "description": "Firm unavailable to caller" } }
          },
          "delete": {
            "operationId": "revokeFirmSlackBotCredential",
            "summary": "Revoke the Firm's stored Slack bot token",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "204": { "description": "Token revoked in Navigator" },
                           "401": { "description": "No authenticated session" },
                           "403": { "description": "Administrative session required" },
                           "404": { "description": "Firm unavailable to caller" } }
          }
        },
        "/app/api/firms/{id}/stripe/customers/reconcile": {
            "get": { "operationId": "reconcileFirmStripeCustomers", "summary": "Read Customer identity drift for Firm Stripe accounts",
                "parameters": [{"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}],
                "responses": {
                    "200":{"description":"Per-account missing Persons, drift, and duplicate email groups"},
                    "401":{"description":"Sign-in required"},"403":{"description":"Firm administrator required"},
                    "404":{"description":"Firm not found"},"500":{"description":"Stripe account unavailable"}
                }
            }
        },
        "/app/api/firms/{id}/secrets/stripe/{account}/{kind}/{mode}": {
          "put": {
            "operationId": "setFirmStripeKey",
            "parameters": stripe_key_parameters,
            "summary": "Rotate a Stripe key as the Firm's Admin DRI",
            "tags": ["Firms"],
            "requestBody": { "required": true, "content": { "application/octet-stream": {
              "schema": { "type": "string", "format": "binary", "writeOnly": true } } } },
            "responses": { "204": { "description": "Encrypted key stored" },
                           "400": { "description": "Invalid key kind or mode" },
                           "401": { "description": "No authenticated session" },
                           "403": { "description": "Role or session scope refused" },
                           "404": { "description": "Firm unavailable to caller" } }
          },
          "delete": {
            "operationId": "revokeFirmStripeKey",
            "parameters": stripe_key_parameters,
            "summary": "Revoke a stored Stripe credential as the Firm's Admin DRI",
            "tags": ["Firms"],
            "responses": { "204": { "description": "Key revoked in Navigator" },
                           "400": { "description": "Invalid deployment mode" },
                           "401": { "description": "No authenticated session" },
                           "403": { "description": "Role or session scope refused" },
                           "404": { "description": "Active key unavailable to caller" } }
          }
        },
        "/app/api/firms/{id}/forgejo-parity": {
          "get": {
            "operationId": "readFirmForgejoParity",
            "summary": "Compare live Project repository main revisions for a Firm",
            "description": "Read-only. An interactive administrator with Firm integration access receives a bounded page of Project repository statuses, including Projects without local checkouts. The response contains projects and a nullable next cursor. Forgejo-only Projects report their verified Forgejo main. Backup inventory mode returns Project identifiers and backup dispositions instead of revision comparisons.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "after", "in": "query", "schema": { "type": "string", "format": "uuid" } },
              { "name": "backup_inventory", "in": "query", "schema": { "type": "boolean", "default": false } }
            ],
            "responses": {
              "200": { "description": "Project statuses and the next inventory cursor", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is not an interactive administrator" },
              "404": { "description": "Firm unavailable to this caller" }
            }
          }
        },
        "/app/api/forgejo/git-credential": {
          "post": {
            "summary": "Mint the caller's own short-lived Forgejo Git credential",
            "description": "The operator exchange (ENG-1494). Requires an unscoped interactive session with a linked Person and a matching deployment Forgejo origin. Finds the caller's Forgejo account by exact email, replaces the account's single managed `navigator:git` access token (repository read and write scopes) through the operator-minting projection, and returns the fresh credential with its ten-minute push-ready lifetime. The deployment stores nothing. A scoped (CI) session is refused. A Person with no Forgejo account answers `404 no_forgejo_account`; the remedy is one Forgejo sign-in.",
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["forge"], "properties": { "forge": { "type": "string", "format": "uri" } } } } } },
            "responses": { "200": { "description": "A minted credential", "content": { "application/json": { "schema": { "type": "object", "required": ["login", "password", "ttl_seconds"], "properties": { "login": { "type": "string" }, "password": { "type": "string" }, "ttl_seconds": { "type": "integer" } } } } } }, "401": { "description": "Sign-in required" }, "403": { "description": "Scoped session or no linked Person" }, "404": { "description": "No Forgejo account carries the Person's email" }, "409": { "description": "More than one Forgejo account carries the email" }, "422": { "description": "The requested Forgejo does not match the deployment origin" }, "502": { "description": "Forgejo refused or failed the mint" }, "503": { "description": "The deployment Forgejo or operator-minting projection is unavailable" } }
          }
        },
        "/app/api/forgejo/releases/mirror": {
          "post": {
            "summary": "Mirror an exact Navigator release to this site's Forgejo",
            "description": "Requires an unscoped Navigator Owner session and a matching deployment Forgejo origin. Downloads the published archive and SHA-256, verifies the bytes, and publishes them with the dedicated release-publisher projection.",
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["forge", "version"], "properties": { "forge": { "type": "string", "format": "uri" }, "version": { "type": "string" } } } } } },
            "responses": { "200": { "description": "The release is available", "content": { "application/json": { "schema": { "type": "object", "required": ["uploaded"], "properties": { "uploaded": { "type": "boolean" } } } } } }, "401": { "description": "Sign-in required" }, "403": { "description": "Owner role required" }, "422": { "description": "Invalid tag or Forgejo origin" }, "502": { "description": "The source or registry refused publication" }, "503": { "description": "The deployment Forgejo or publisher projection is unavailable" } }
          }
        },
        "/app/api/firms/{id}/forgejo-organization": {
          "post": {
            "operationId": "provisionFirmForgejoOrganization",
            "summary": "Create or reconcile a Firm's Forgejo organization",
            "description":
              "Navigator's provisioning identity creates the private organization named by the Firm's slug when it is missing, \
               makes it private when it is not, and keeps the account the Firm's projected Forgejo identity authenticates in its owners team. \
               A re-run converges: nothing is created or added twice, and the Firm's one record is updated. \
               With `library=true`, it also creates or verifies the private Firm Library with the Firm's projected identity. \
               Owner, or an Admin whose membership admits `manage_membership` on the Firm.",
            "tags": ["Firms"],
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "library", "in": "query", "schema": { "type": "boolean", "default": false },
                "description": "Initialize an empty Firm Library or verify the current main commit." },
              { "name": "project_team", "in": "query", "schema": { "type": "integer", "format": "int64", "minimum": 1 },
                "description": "Verify this selected-repository read team on the organization and record it as the Firm's Project team." }
            ],
            "responses": {
              "200": { "description": "The organization as reconciled and recorded", "content": { "application/json": {
                "schema": { "type": "object",
                  "required": ["firm_id", "organization", "forgejo_id", "owner_login", "created", "made_private", "owner_added", "provisioned_at", "reconciled_at"],
                  "properties": {
                    "firm_id": { "type": "string", "format": "uuid" },
                    "organization": { "type": "string" },
                    "forgejo_id": { "type": "integer", "format": "int64" },
                    "owner_login": { "type": "string" },
                    "created": { "type": "boolean" },
                    "made_private": { "type": "boolean" },
                    "owner_added": { "type": "boolean" },
                    "library_main": { "type": "string", "description": "Verified Firm Library main commit when requested." },
                    "project_team_id": { "type": ["integer", "null"], "format": "int64", "description": "The Firm's recorded Project team." },
                    "provisioned_at": { "type": "string", "format": "date-time" },
                    "reconciled_at": { "type": "string", "format": "date-time" }
                  } }
              } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is not Owner or Admin, or holds a scoped session" },
              "404": { "description": "Firm unavailable to this caller" },
              "409": { "description": "The organization name is held by another account, or `project_team` is not a selected-repository read team of the organization" },
              "502": { "description": "Forgejo refused or failed the provisioning request" },
              "503": { "description": "PostgreSQL, the Forgejo root URL, the provisioning token, or the Firm's Forgejo token is not configured" }
            }
          }
        },
        "/app/api/assumptions": {
          "get": {
            "summary": "The assumption key catalog",
            "description": "Every Firm assumption key Navigator knows (ENG-1264), with its value type, null default, and description. This is the public vocabulary only — no Firm values, so the endpoint reads the embedded catalog and never the database. Firm values live behind `/app/api/firms/{id}/assumptions`.",
            "responses": {
              "200": { "description": "The catalog, ordered by key", "content": { "application/json": {
                "schema": { "type": "array", "items": { "type": "object", "required": ["key", "type", "default", "description"], "properties": {
                  "key": { "type": "string" },
                  "type": { "type": "string" },
                  "default": { "description": "The null default the key resolves to before the Firm has ever set it." },
                  "description": { "type": "string" }
                } } }
              } } }
            }
          }
        },
        "/app/api/firms/{id}/legal-plans": {
          "get": {
            "summary": "List a Firm's Legal Plans",
            "description": "The panel programs the Firm works (ARAG, LegalEASE, …), name order: the portal each is logged into, its provider contact, and its service levels. Plans are Firm data. Authorization: any member of the Firm (`view_directory`); anyone else gets 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": {
              "200": { "description": "The Firm's plans", "content": { "application/json": {
                "schema": { "type": "array", "items": { "type": "object", "properties": {
                  "id": { "type": "string", "format": "uuid" },
                  "firm_id": { "type": "string", "format": "uuid" },
                  "name": { "type": "string" },
                  "contact": { "type": ["string", "null"] },
                  "portal": { "type": ["string", "null"] },
                  "acceptance_sla_hours": { "type": ["integer", "null"] },
                  "turnaround_sla_days": { "type": ["integer", "null"] },
                  "reporting_requirements": { "type": ["string", "null"] },
                  "inserted_at": { "type": "string", "format": "date-time" }
                } } }
              } } },
              "401": { "description": "No authenticated session" },
              "404": { "description": "No such Firm, or the caller is not a member" }
            }
          },
          "post": {
            "summary": "Add a Legal Plan to a Firm",
            "description": "Adds one plan to the Firm's vocabulary. A name is unique per Firm. Authorization: the `manage_legal_plans` capability — Owner, or an Admin of the Firm; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "type": "object", "required": ["name"], "properties": {
                "name": { "type": "string" },
                "contact": { "type": "string" },
                "portal": { "type": "string", "description": "Where the Firm logs in to accept cases and file claims." },
                "acceptance_sla_hours": { "type": ["integer", "null"], "minimum": 1 },
                "turnaround_sla_days": { "type": ["integer", "null"], "minimum": 1 },
                "reporting_requirements": { "type": "string" }
              } }
            } } },
            "responses": {
              "201": { "description": "The new plan", "content": { "application/json": { "schema": { "type": "object", "properties": {
                  "id": { "type": "string", "format": "uuid" },
                  "firm_id": { "type": "string", "format": "uuid" },
                  "name": { "type": "string" },
                  "contact": { "type": ["string", "null"] },
                  "portal": { "type": ["string", "null"] },
                  "acceptance_sla_hours": { "type": ["integer", "null"] },
                  "turnaround_sla_days": { "type": ["integer", "null"] },
                  "reporting_requirements": { "type": ["string", "null"] },
                  "inserted_at": { "type": "string", "format": "date-time" }
                } } } } },
              "401": { "description": "No authenticated session" },
              "404": { "description": "No such Firm, or the caller does not hold the capability" },
              "409": { "description": "The Firm already has a plan of that name" },
              "422": { "description": "A field is invalid; `field` names it" }
            }
          }
        },
        "/app/api/firms/{id}/legal-plans/configuration": {
          "put": {
            "summary": "Configure a Firm's Legal Plan and its dated filing rules",
            "description": "Adds one plan by name or updates its supplied metadata, preserving omitted fields and existing filing rules. Rules with changed terms require a new effective date. The manage_legal_plans capability and an unscoped session are required.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "dry_run", "in": "query", "schema": { "type": "boolean", "default": false } }
            ],
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "type": "object", "additionalProperties": false, "required": ["name"], "properties": {
                "name": { "type": "string" },
                "contact": { "type": ["string", "null"] },
                "portal": { "type": ["string", "null"] },
                "acceptance_sla_hours": { "type": ["integer", "null"], "minimum": 1 },
                "turnaround_sla_days": { "type": ["integer", "null"], "minimum": 1 },
                "reporting_requirements": { "type": ["string", "null"] },
                "filing_rules": { "type": "array", "items": { "type": "object", "additionalProperties": false,
                  "required": ["benefit_code", "effective_on", "trigger", "filing_destination", "filer"],
                  "properties": {
                    "benefit_code": { "type": "string" },
                    "effective_on": { "type": "string", "format": "date" },
                    "trigger": { "type": "string", "enum": ["service_completed", "hours_exhausted", "matter_closed", "hours_exhausted_or_matter_closed"] },
                    "filing_window_days": { "type": ["integer", "null"], "minimum": 1 },
                    "filing_destination": { "type": "string" },
                    "filer": { "type": "string" }
                  }
                } }
              } }
            } } },
            "responses": {
              "204": { "description": "Configuration applied, or validated only during a dry run" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Session lacks lawyer-tier access" },
              "404": { "description": "Firm unavailable to this session" },
              "409": { "description": "Ambiguous plan name or changed terms for an existing effective date" },
              "422": { "description": "Invalid configuration" },
              "503": { "description": "Legal Plan storage is unavailable" }
            }
          }
        },
        "/app/api/billing": {
          "get": {
            "summary": "Read the signed-in lawyer's billing worklist",
            "responses": {
              "200": { "description": "The caller's claim actions, time, fee projections and recorded payment figures" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "The session lacks lawyer-tier access or a Person" },
              "503": { "description": "Billing storage is unavailable" }
            }
          }
        },
        "/app/api/projects/{id}/billing": {
          "get": {
            "summary": "Read a participating lawyer's billing view of one Project",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": {
              "200": { "description": "Claim actions, time across Project timekeepers, fee projections and recorded payments" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "The session lacks lawyer-tier access" },
              "404": { "description": "Project outside the caller's firm-side participation" },
              "503": { "description": "Billing storage is unavailable" }
            }
          }
        },
        "/app/api/projects/{id}/legal-plan-claims": {
          "get": {
            "summary": "Read a private Project's claims and evidence",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The Project's claims and structured evidence" }, "404": { "description": "Project outside the caller's Firm and participation scope" } }
          },
          "post": {
            "summary": "Record one lawyer-confirmed claim event",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["claim_id", "event_id", "occurred_on", "event"], "properties": {
                "claim_id": { "type": "string", "format": "uuid" },
                "event_id": { "type": "string", "format": "uuid" },
                "occurred_on": { "type": "string", "format": "date" },
                "event": { "type": "object", "required": ["type"], "properties": {
                  "type": { "type": "string", "enum": ["work_recorded", "authorization_confirmed", "prepared", "prepared_with_interim_authorization", "submission", "group_submission", "provider_reference", "approval", "denial", "correction", "payment", "reversal"] },
                  "authorization_reference": { "type": "string", "description": "Provider evidence for verified interim filing of a capped-hours claim" },
                  "provider_reference": { "type": "string" },
                  "claimed_cents": { "type": "integer", "description": "Total on the verified provider filing" },
                  "allocations": { "type": "object", "additionalProperties": { "type": "integer", "minimum": 1 }, "description": "For a grouped submission, map each work entry's claim UUID to its share of the filed total in cents" },
                  "sent_message_id": { "type": "string", "description": "A submission filed by email: the sent message's id, in place of a provider reference" }
                } }
              }
            } } } },
            "responses": {
              "200": { "description": "The claim after the write or an identical retry" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "The session lacks lawyer-tier access" },
              "404": { "description": "Claim or Project outside the caller's scope" },
              "409": { "description": "A key or provider reference is already used" },
              "422": { "description": "Invalid claim evidence or transition" }
            }
          }
        },
        "/app/api/projects/{id}/legal-plan-claims/{claim_id}/packet": {
          "post": {
            "summary": "File a Legal Plan claim packet",
            "description": "Renders the plan's claim form, an itemized invoice with the covered amount and member share, and the proof the plan's filing rules ask for as one PDF. Files it on the Project as an internal invoice document and links it to the claim. Filing the same packet again changes nothing.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "claim_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": {
              "200": { "description": "The claim, the filed document, the filing destination, any missing proof, and the PDF as base64", "content": { "application/json": { "schema": { "type": "object", "properties": { "asset_id": { "type": "string", "format": "uuid" }, "filename": { "type": "string" }, "sha256": { "type": "string" }, "file_with": { "type": ["string", "null"] }, "filer": { "type": ["string", "null"] }, "subject": { "type": ["string", "null"] }, "missing_proof": { "type": "array", "items": { "type": "string", "enum": ["engagement_letter", "filed_document"] } }, "pdf_base64": { "type": "string" } } } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "The session lacks lawyer-tier access" },
              "404": { "description": "Claim or Project outside the caller's scope" },
              "422": { "description": "The claim is decided, or a proof document or the render failed" }
            }
          }
        },
        "/app/api/projects/{id}/legal-plan-disengagement": {
          "get": {
            "summary": "Read a Legal Plan matter's disengagement status",
            "description": "Reports the disengagement letter as sent, its delivery evidence and confirmed delivery date, each Legal Plan Claim's stage, and the Project's closure status, each on its own, with what is still missing before the matter may close.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": {
              "200": { "description": "The disengagement status", "content": { "application/json": { "schema": { "type": "object", "properties": { "delivered": { "type": "boolean" }, "missing": { "type": "array", "items": { "type": "string" } } } } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "The session lacks lawyer-tier access" },
              "404": { "description": "Project outside the caller's scope" }
            }
          },
          "post": {
            "summary": "File a sent disengagement letter and its delivery evidence",
            "description": "Files the letter exactly as sent and the delivery evidence as internal Project documents. The lawyer's delivery date confirms delivery. A retry with the same sent message files nothing new.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["sent_message_id", "delivered_on", "letter", "delivery"], "properties": { "sent_message_id": { "type": "string" }, "delivered_on": { "type": "string", "format": "date" }, "letter": { "$ref": "#/components/schemas/FiledFile" }, "delivery": { "$ref": "#/components/schemas/FiledFile" } } } } } },
            "responses": {
              "200": { "description": "The disengagement status after filing" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "The session lacks lawyer-tier access" },
              "404": { "description": "Project outside the caller's scope" },
              "409": { "description": "A different sent letter is already filed" },
              "422": { "description": "A missing or unsupported file, message id, or date" }
            }
          }
        },
        "/app/api/projects/{id}/legal-plan-claims/{claim_id}/review": {
          "get": {
            "summary": "Review a Legal Plan claim before submission",
            "description": "Reads the claim's verified fee terms and amount, confirmed and itemized time, other claims on the plan case, the evidence ready to attach, the fields to prefill, and what still needs evidence. A case that proceeds by complaint reports no citation and the court record. Writes nothing; the lawyer accepts terms, certifies, signs, and submits.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "claim_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "citation", "in": "query", "required": false, "schema": { "type": "string" } }, { "name": "by_complaint", "in": "query", "required": false, "schema": { "type": "boolean" } }],
            "responses": {
              "200": { "description": "The claim review", "content": { "application/json": { "schema": { "type": "object", "properties": { "ready": { "type": "boolean" }, "verified_cents": { "type": ["integer", "null"] }, "needs_evidence": { "type": "array", "items": { "type": "string" } }, "lawyer_steps": { "type": "array", "items": { "type": "string" } } } } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "The session lacks lawyer-tier access" },
              "404": { "description": "Claim or Project outside the caller's scope" },
              "422": { "description": "A citation was given for a case that proceeds by complaint" }
            }
          }
        },
        "/app/api/projects/{id}/legal-plan-claims/{claim_id}/receipt": {
          "post": {
            "summary": "File a Legal Plan claim's submission confirmation",
            "description": "Files the provider's original confirmation as an internal Project document, records the submission or matches the recorded one by provider reference, date, and amount, links the receipt to the claim, and completes the claim's filing Deadline. A retry with the same provider reference or message returns the earlier filing.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "claim_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["provider_reference", "filed_on", "filename", "content_type", "content_base64"], "properties": { "provider_reference": { "type": "string" }, "filed_on": { "type": "string", "format": "date" }, "filed_cents": { "type": ["integer", "null"] }, "message_id": { "type": ["string", "null"] }, "filename": { "type": "string" }, "content_type": { "type": "string", "enum": ["application/pdf", "image/png", "image/jpeg", "message/rfc822", "text/html"] }, "content_base64": { "type": "string" } } } } } },
            "responses": {
              "200": { "description": "The claim, the receipt document, whether an earlier filing was reused, and the filing Deadline", "content": { "application/json": { "schema": { "type": "object", "properties": { "receipt_asset_id": { "type": "string", "format": "uuid" }, "reused": { "type": "boolean" }, "filing_deadline": { "type": ["object", "null"] } } } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "The session lacks lawyer-tier access" },
              "404": { "description": "Claim or Project outside the caller's scope" },
              "409": { "description": "The provider reference is already used by another claim" },
              "422": { "description": "The confirmation does not match the claim, or the file is missing or unsupported" }
            }
          }
        },
        "/app/api/projects/{id}/claim-member-birth-date": {
          "get": {
            "summary": "Read whether the Legal Plan Claim Member Birth Date is on file",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": {
              "200": { "description": "Presence and the authenticated browser form link", "content": { "application/json": { "schema": { "type": "object", "required": ["present", "form"], "properties": { "present": { "type": "boolean" }, "form": { "type": "string" } } } } } },
              "401": { "description": "Authenticated session required" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "Project or claim member outside the caller's Firm or participation" },
              "503": { "description": "Claim member records unavailable" }
            }
          }
        },
        "/app/api/projects/{id}/claim-member-birth-date/form": {
          "get": {
            "summary": "Open the signed-in browser form for a Claim Member Birth Date",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Date entry form without the saved value" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer browser session required" }, "404": { "description": "Matter outside the caller's Firm or participation" } }
          },
          "post": {
            "summary": "Save the verified birth date from the signed-in browser form",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "303": { "description": "Date saved and form status updated" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer browser session and valid CSRF token required" }, "404": { "description": "Matter outside the caller's Firm or participation" }, "422": { "description": "Invalid date" }, "503": { "description": "Claim member records or encryption unavailable" } }
          }
        },
        "/app/api/projects/{id}/legal-plan-claims/{claim_id}/drafts": {
          "post": {
            "summary": "Prepare an encrypted initial consultation claim using the approved blank",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "claim_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["form_id", "request_id"], "properties": { "form_id": { "type": "string", "format": "uuid" }, "request_id": { "type": "string", "format": "uuid" } } } } } },
            "responses": { "200": { "description": "Draft status, form version, browser link and missing field labels" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "Claim outside the caller's Firm or participation" }, "409": { "description": "The approved form version does not match the request" }, "422": { "description": "Consultation claim or field mapping refused" }, "503": { "description": "Claim draft store or encryption unavailable" } }
          }
        },
        "/app/api/projects/{id}/legal-plan-claims/{claim_id}/drafts/{draft}": {
          "get": {
            "summary": "Download an editable claim draft using a signed-in browser",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "claim_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "draft", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Editable PDF", "content": { "application/pdf": { "schema": { "type": "string", "format": "binary" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer browser session required" }, "404": { "description": "Matter outside the caller's Firm or participation" }, "503": { "description": "Claim draft store or encryption unavailable" } }
          }
        },
        "/app/api/firms/{id}/practice-economics": {
          "get": {
            "summary": "Read the Firm's recorded practice economics for the past 12 months",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Firm-scoped activity, receipts, and plan time and collections totals" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "Firm outside the caller's plan-metrics capability" }, "503": { "description": "Practice reporting unavailable" } }
          }
        },
        "/app/api/firms/{id}/legal-plan-payments": {
          "post": {
            "summary": "Match legal-plan payments to their claims",
            "description": "Each payment notice's Explanation of Payment lines are matched to the Firm's claims by the provider claim number recorded at submission, across the Projects the caller can see. The deposit must equal the payment total and arrive within 14 days of the payment date. Without `write` nothing is recorded. With `write`, the Explanation of Payment is filed on each Project with a line to record, and one payment is recorded per claim with the payment number as its reference. A claim already holding a payment entered by hand for the line's amount gets the payment number attached to that payment instead, without a second payment. A line already recorded is reported, not recorded again; an unmatched line or a short payment is flagged for review.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["payments"], "properties": {
              "write": { "type": "boolean", "default": false },
              "payments": { "type": "array", "items": { "type": "object", "additionalProperties": false, "required": ["notice"], "properties": {
                "notice": { "type": "object", "additionalProperties": false, "required": ["payment_number", "paid_on", "total_cents", "lines", "deposit"], "properties": {
                  "payment_number": { "type": "string" }, "paid_on": { "type": "string", "format": "date" }, "total_cents": { "type": "integer" },
                  "notice_message_id": { "type": "string" },
                  "lines": { "type": "array", "items": { "type": "object", "additionalProperties": false, "required": ["claim_reference", "cents"], "properties": { "claim_reference": { "type": "string" }, "cents": { "type": "integer" } } } },
                  "deposit": { "type": "object", "additionalProperties": false, "required": ["cents", "deposited_on"], "properties": { "cents": { "type": "integer" }, "deposited_on": { "type": "string", "format": "date" } } }
                } },
                "explanation": { "$ref": "#/components/schemas/FiledFile" },
                "project_explanations": { "type": "object", "description": "For a payment spanning Projects: each Project's own extract, by Project code. The original names other matters and is never filed whole on one.", "additionalProperties": { "$ref": "#/components/schemas/FiledFile" } }
              } } }
            } } } } },
            "responses": { "200": { "description": "Each payment's deposit check; per paid line, the matched claim and action (`record_payment`, `add_reference` for a payment entered by hand, `already_recorded`, or `review`); and every `review` line across all payments" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "Firm or Project outside the caller's scope" }, "409": { "description": "A recorded payment reference conflicts" }, "422": { "description": "Missing Explanation of Payment or an invalid line" }, "503": { "description": "Legal Plan storage unavailable" } }
          }
        },
        "/app/api/firms/{id}/legal-plan-billable": {
          "get": {
            "summary": "Report plan-billable work, member-billable work, and expenses for every plan matter",
            "description": "One row per plan matter the caller may see, claimed or not, grouped by Legal Plan with confirmed totals. `plan_cents` is logged time at the plan's rates up to the cap, less submitted claims; `member_cents` is time past an hourly cap at the member rate; `expenses_cents` is confirmed, unbilled Project Costs. An amount the records cannot settle is null, its blank terms are named in `missing_terms`, and it is in no total.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": { "200": { "description": "Plan matters and confirmed totals by Legal Plan" }, "404": { "description": "Firm outside the caller's scope" } }
          }
        },
        "/app/api/firms/{id}/legal-plan-collections": {
          "get": {
            "summary": "Review plan claims and confirmed net collections",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "totals_only", "in": "query", "description": "Firm aggregate without Project details, with Firm plan-metrics access", "schema": { "type": "boolean", "default": false } }
            ],
            "responses": { "200": { "description": "Plan worklist or Firm aggregates" }, "404": { "description": "Firm outside the caller's scope" } }
          }
        },
        "/app/api/firms/{id}/legal-plans/{plan_id}/claim-filing": {
          "put": {
            "summary": "Record where and how a plan takes its claims",
            "description": "Firm data the claim packet reads: the claims address or portal, the email subject (`{case_number}` is replaced), a separate invoice address, the plan's claim form title, and the proof to include. Requires plan-management capability on the Firm; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "plan_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["file_with"], "properties": { "file_with": { "type": "string" }, "subject": { "type": "string" }, "invoice_to": { "type": "string" }, "form_title": { "type": "string" }, "proof": { "type": "array", "items": { "type": "string", "enum": ["engagement_letter", "filed_document"] } } } } } } },
            "responses": { "200": { "description": "The plan with its filing rules" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "Plan or Firm outside the caller's capability" }, "422": { "description": "Invalid filing rules" } }
          }
        },
        "/app/api/firms/{id}/legal-plans/{plan_id}/logo": {
          "put": {
            "summary": "Set or clear a plan's logo",
            "description": "Names an image already published to the public assets bucket under `brand/`; `null` clears it. Lawyers see it on every matter linked to the plan. Requires plan-management capability on the Firm; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "plan_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["logo_object_key"], "properties": { "logo_object_key": { "type": ["string", "null"] } } } } } },
            "responses": { "200": { "description": "The plan with its logo" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "Plan or Firm outside the caller's capability" }, "422": { "description": "Not an image key under `brand/`" } }
          }
        },
        "/app/api/firms/{id}/legal-plans/{plan_id}/claim-forms": {
          "get": {
            "summary": "List the Firm's active and previous ARAG claim form versions",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "plan_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Stored version IDs, active status, checksums, and field maps" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "Plan or Firm outside the caller's capability" } }
          },
          "post": {
            "summary": "Register and activate an approved ARAG claim blank and field map",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "plan_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["provider_version", "pdf_base64", "fields"], "properties": { "provider_version": { "type": "string" }, "pdf_base64": { "type": "string", "format": "byte" }, "fields": { "type": "array", "items": { "type": "object", "additionalProperties": false, "required": ["source", "field", "kind"], "properties": { "source": { "type": "string" }, "field": { "type": "string" }, "kind": { "enum": ["text", "button", "choice"] }, "values": { "type": "array", "items": { "type": "string" } } } } } } } } } },
            "responses": { "200": { "description": "Repeated registration of an identical version" }, "201": { "description": "New active version" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "Plan or Firm outside the caller's capability" }, "409": { "description": "Provider version already registered with different content" }, "422": { "description": "Invalid PDF or field map" } }
          }
        },
        "/app/api/firms/{id}/legal-plans/{plan_id}/claim-forms/{version}": {
          "get": {
            "summary": "Read the exact blank PDF for a pinned version",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "plan_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "version", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The approved blank PDF", "content": { "application/pdf": { "schema": { "type": "string", "format": "binary" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "Version, Plan, or Firm outside the caller's capability" } }
          }
        },
        "/app/api/projects/{id}/legal-plan": {
          "get": {
            "summary": "Read how a Project is paid",
            "description": "The Legal Plan this matter works under, its Plan Case Number, and its plan dates. `legal_plan` is null for a matter no plan referred. Authorization: Lawyer tier and membership of the Project's Firm; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": {
              "200": { "description": "The matter's plan link", "content": { "application/json": { "schema": { "type": "object", "properties": {
                "project_id": { "type": "string", "format": "uuid" },
                "code": { "type": "string" },
                "legal_plan": { "oneOf": [{ "type": "object", "properties": {
                  "id": { "type": "string", "format": "uuid" },
                  "firm_id": { "type": "string", "format": "uuid" },
                  "name": { "type": "string" },
                  "contact": { "type": ["string", "null"] },
                  "portal": { "type": ["string", "null"] },
                  "acceptance_sla_hours": { "type": ["integer", "null"] },
                  "turnaround_sla_days": { "type": ["integer", "null"] },
                  "reporting_requirements": { "type": ["string", "null"] },
                  "logo_object_key": { "type": "string", "description": "The plan's logo, served at `/assets/{key}`; absent when none is set." },
                  "inserted_at": { "type": "string", "format": "date-time" }
                } }, { "type": "null" }] },
                "plan_contact_email": { "type": ["string", "null"], "description": "The one address the Firm writes from on this matter; null without a plan or when the Firm sets none." },
                "plan_case_number": { "type": ["string", "null"], "description": "The plan's own number for this referral (ARAG CaseAssist, LegalEASE member case), verbatim." },
                "plan_member_id": { "type": ["string", "null"] },
                "benefit_code": { "type": ["string", "null"] },
                "plan_matter_type": { "type": ["string", "null"], "enum": ["document_review", "letter", "uncontested_divorce", "court_appearance", "contested_divorce", "custody", "probate", "post_divorce", "adoption", "conservatorship", "school_proceedings", null] },
                "plan_state": { "type": ["string", "null"], "description": "Lowercase jurisdiction code." },
                "plan_assigned_on": { "type": ["string", "null"], "format": "date" },
                "plan_accepted_on": { "type": ["string", "null"], "format": "date" },
                "plan_closed_on": { "type": ["string", "null"], "format": "date" }
              } } } } },
              "401": { "description": "No authenticated session" },
              "404": { "description": "No such Project, a Project with no Firm, or the caller is not a member of its Firm" },
              "503": { "description": "The matter links a plan and the PostgreSQL plan store is unavailable (`legal_plans_unavailable`)" }
            }
          },
          "patch": {
            "summary": "Link a Project to a Legal Plan",
            "description": "Links the matter to one of its Firm's plans (named in `legal_plan`, ignoring case) and records its Plan Case Number and plan dates. An absent field keeps its value; an empty string clears it. Dates are ISO `YYYY-MM-DD`; the matter type is the closed Plan Matter Type vocabulary; the Plan Case Number is one token of up to 64 visible characters. Authorization: Lawyer tier and membership of the Project's Firm; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "type": "object", "additionalProperties": false, "properties": {
                "manifest_legal_plan": {
                  "type": "object",
                  "description": "Apply the plan declared by the Project manifest. Supply this alone. Requires interactive firm-side Project access. A different existing plan blocks the update.",
                  "additionalProperties": false,
                  "required": ["name", "firm_id", "brand"],
                  "properties": {
                    "name": { "type": "string" },
                    "firm_id": { "type": "string", "format": "uuid" },
                    "brand": { "type": "string" },
                    "dry_run": { "type": "boolean", "default": false }
                  }
                },
                "legal_plan": { "type": "string", "description": "One of the Firm's plan names; empty clears the link." },
                "plan_case_number": { "type": "string", "description": "The plan's own number for this referral (ARAG CaseAssist, LegalEASE member case), verbatim." },
                "plan_member_id": { "type": "string" },
                "benefit_code": { "type": "string" },
                "plan_matter_type": { "type": "string", "enum": ["document_review", "letter", "uncontested_divorce", "court_appearance", "contested_divorce", "custody", "probate", "post_divorce", "adoption", "conservatorship", "school_proceedings"] },
                "plan_state": { "type": "string", "description": "Lowercase jurisdiction code." },
                "plan_assigned_on": { "type": "string", "format": "date" },
                "plan_accepted_on": { "type": "string", "format": "date" },
                "plan_closed_on": { "type": "string", "format": "date" }
              } }
            } } },
            "responses": {
              "204": { "description": "Manifest plan verified or applied" },
              "200": { "description": "The matter's plan link after the change", "content": { "application/json": { "schema": { "type": "object", "properties": {
                "project_id": { "type": "string", "format": "uuid" },
                "code": { "type": "string" },
                "legal_plan": { "oneOf": [{ "type": "object", "properties": {
                  "id": { "type": "string", "format": "uuid" },
                  "firm_id": { "type": "string", "format": "uuid" },
                  "name": { "type": "string" },
                  "contact": { "type": ["string", "null"] },
                  "portal": { "type": ["string", "null"] },
                  "acceptance_sla_hours": { "type": ["integer", "null"] },
                  "turnaround_sla_days": { "type": ["integer", "null"] },
                  "reporting_requirements": { "type": ["string", "null"] },
                  "logo_object_key": { "type": "string", "description": "The plan's logo, served at `/assets/{key}`; absent when none is set." },
                  "inserted_at": { "type": "string", "format": "date-time" }
                } }, { "type": "null" }] },
                "plan_contact_email": { "type": ["string", "null"], "description": "The one address the Firm writes from on this matter; null without a plan or when the Firm sets none." },
                "plan_case_number": { "type": ["string", "null"], "description": "The plan's own number for this referral (ARAG CaseAssist, LegalEASE member case), verbatim." },
                "plan_member_id": { "type": ["string", "null"] },
                "benefit_code": { "type": ["string", "null"] },
                "plan_matter_type": { "type": ["string", "null"], "enum": ["document_review", "letter", "uncontested_divorce", "court_appearance", "contested_divorce", "custody", "probate", "post_divorce", "adoption", "conservatorship", "school_proceedings", null] },
                "plan_state": { "type": ["string", "null"], "description": "Lowercase jurisdiction code." },
                "plan_assigned_on": { "type": ["string", "null"], "format": "date" },
                "plan_accepted_on": { "type": ["string", "null"], "format": "date" },
                "plan_closed_on": { "type": ["string", "null"], "format": "date" }
              } } } } },
              "400": { "description": "A field is invalid, or `legal_plan` names no plan of the Firm" },
              "401": { "description": "No authenticated session" },
              "404": { "description": "No such Project, a Project with no Firm, or the caller is not a member of its Firm" },
              "503": { "description": "The PostgreSQL plan store is unavailable (`legal_plans_unavailable`)" }
            }
          }
        },
        "/app/api/firms/{id}/assumptions": {
          "get": {
            "summary": "List a Firm's current assumptions",
            "description": "One row per key, the newest version of each, ordered by key. Another Firm's rows never appear. Authorization: the `manage_firm_assumptions` capability — Owner, or an Admin whose membership admits it on the Firm; anyone else gets 404, indistinguishable from a Firm that does not exist.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": {
              "200": { "description": "The Firm's current assumptions", "content": { "application/json": {
                "schema": { "type": "array", "items": { "$ref": "#/components/schemas/FirmAssumption" } }
              } } },
              "401": { "description": "No authenticated session" },
              "404": { "description": "No such Firm, or the caller does not hold the capability" },
              "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/firms/{id}/assumptions/{key}": {
          "get": {
            "summary": "Read a Firm's current value for one key",
            "description": "The newest version of one key, or 404 when the Firm has never set it — the blank a fresh deployment renders. Authorization: the `manage_firm_assumptions` capability; otherwise 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "key", "in": "path", "required": true, "schema": { "type": "string" } }
            ],
            "responses": {
              "200": { "description": "The current version of the key", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/FirmAssumption" }
              } } },
              "401": { "description": "No authenticated session" },
              "404": { "description": "No such Firm, the caller does not hold the capability, or the Firm has never set the key" },
              "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          },
          "post": {
            "summary": "Set a Firm's value for one key",
            "description": "Records a new version of one key. Append-only: no request ever updates or deletes an existing version, so the history is complete. The value must be one JSON value of the key's declared type and the key must be in the catalog; both are refused with 422 before any write. The acting person is the session's. Authorization: the `manage_firm_assumptions` capability; otherwise 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "key", "in": "path", "required": true, "schema": { "type": "string" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "type": "object", "required": ["value"], "properties": {
                "value": { "description": "One JSON value of the key's declared type." },
                "reason": { "type": "string", "description": "Why the value changed, recorded with the version." }
              } }
            } } },
            "responses": {
              "200": { "description": "The newly recorded version", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/FirmAssumption" }
              } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "The session is not tied to a Person" },
              "404": { "description": "No such Firm, or the caller does not hold the capability" },
              "422": { "description": "The key is not in the catalog, or the value is not one JSON value of the key's type", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/firms/{id}/assumptions/{key}/history": {
          "get": {
            "summary": "Read a Firm's version history for one key",
            "description": "Every version of one key, newest first — the append-only history, complete from the first set. Authorization: the `manage_firm_assumptions` capability; otherwise 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "key", "in": "path", "required": true, "schema": { "type": "string" } }
            ],
            "responses": {
              "200": { "description": "The key's versions, newest first", "content": { "application/json": {
                "schema": { "type": "array", "items": { "$ref": "#/components/schemas/FirmAssumption" } }
              } } },
              "401": { "description": "No authenticated session" },
              "404": { "description": "No such Firm, or the caller does not hold the capability" },
              "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/seed": {
          "post": {
            "summary": "Reconcile a seed document",
            "description": "Applies one YAML document in Navigator's standard `lookup_fields` / `records` seed format. The model is a supported singular glossary term. Existing lookup matches are unchanged by default; `overwrite` replaces the fields represented in the seed record. `dry_run` performs the same lookups and reference checks, returns a per-record plan, and writes nothing. Authorization: Lawyer tier only. A session minted with a project scope (a CI-obtained token) is further restricted to its own endpoint, models, and project — a pull-request CI session is additionally dry-run-only and rejects `overwrite`; any request outside that scope is refused as `403 scope_violation`, distinguishable from an ordinary role failure. An unscoped session may ask for the same rules with `as_ci` and `project` on a dry run, so an operator's plan says whether CI could perform the write.",
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/SeedRequest" }
              } }
            },
            "responses": {
              "200": { "description": "Reconciliation summary", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/SeedReport" }
              } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Authenticated caller is not Lawyer/admin, or a project-scoped session wrote outside its endpoint, model, or project scope (`error: scope_violation`); a refusal raised by one record carries `record: { position, key }`, its 1-based position in `records` and its key" },
              "422": { "description": "Unsupported model or invalid seed document" }
            }
          }
        },
        "/integrations/slack/interactivity": {
          "post": {
            "summary": "Slack interactivity Request URL: complete a Deadline from its reminder",
            "description": "Receives Slack interactive callbacks for a reminder's **Mark complete** button. The callback is verified against the Firm's own Slack signing secret (`slack_signing_secret`) with Slack's `v0` HMAC signature and a timestamp window, never a session. The clicking Slack member is resolved to a currently admitted lawyer holding a firm-side participation on the named Project, and the durable `DeadlineSlackAction` workflow completes the Deadline, records the lawyer and Slack as the source in Deadline history, and updates the clicked message while preserving its Review in Navigator link. A retried delivery or a second click joins the first run, so one click records one completion. Callbacks whose interaction the door does not implement are acknowledged without changing anything. The Firm must enable Interactivity & Shortcuts in its Slack app and store the app's Signing Secret; without it the callback is refused with `409 interactivity_not_configured`. Authorization: Slack signature verification plus an admitted lawyer with firm-side participation.",
            "requestBody": { "required": true, "content": { "application/x-www-form-urlencoded": {
              "schema": { "type": "object", "required": ["payload"], "properties": {
                "payload": { "type": "string", "description": "Slack's JSON-encoded interactive callback, urlencoded" }
              } }
            } } },
            "responses": {
              "200": { "description": "The verified click was accepted and the durable completion queued (`{\"outcome\": \"queued\"}`), or an unimplemented interaction was acknowledged (`{\"ignored\": true}`)" },
              "400": { "description": "The callback is not a readable `block_actions` payload or names no implemented action" },
              "401": { "description": "The callback's Slack signature is missing, stale, or invalid" },
              "403": { "description": "The clicker holds no linked Navigator Person, is not an admitted lawyer, or holds no firm-side participation on the Project" },
              "404": { "description": "The callback names no known Project" },
              "409": { "description": "The Firm's Slack interactivity signing secret is not configured, so the callback cannot be verified" },
              "500": { "description": "An internal failure while resolving the clicker or queuing the completion" },
              "503": { "description": "The durable workflow ingress is unavailable" }
            }
          }
        },
        "/app/api/authorities": {
          "post": {
            "summary": "Create (or find) the global Authority for a citation, archiving its artifact",
            "description": "Global legal reference data (#890): a case, statute, court rule, regulation, administrative proceeding, or secondary source, shared across every matter rather than scoped to one. `archive_base64` is ingested as a bare content asset (content-addressed, deduped by SHA-256) and the resulting asset id is recorded as `archived_asset_id`. Find-or-create on `citation`: repeating an already-recorded citation returns the existing row untouched, including its original archive — the second call's bytes are still ingested as an asset (so the request is never rejected for carrying them) but never replace the first row's archive or metadata. Authorization: Lawyer tier only, the same gate as every other `/app/api` authoring door.",
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["class", "citation", "title", "archive_base64"],
                  "properties": {
                    "class": { "type": "string", "enum": ["case_law", "statute", "court_rule", "regulation", "administrative", "secondary"] },
                    "citation": { "type": "string" },
                    "title": { "type": "string" },
                    "short_cite": { "type": "string" },
                    "publisher": { "type": "string" },
                    "issued_on": { "type": "string" },
                    "canonical_url": { "type": "string" },
                    "checked_on": { "type": "string" },
                    "archive_base64": { "type": "string", "format": "byte", "description": "The archived artifact's bytes, base64-encoded." },
                    "content_type": { "type": "string", "description": "Defaults to application/octet-stream when absent or blank." }
                  }
                }
              } }
            },
            "responses": {
              "200": { "description": "The recorded (or already-existing) Authority", "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "properties": {
                    "id": { "type": "string", "format": "uuid" },
                    "class": { "type": "string" },
                    "citation": { "type": "string" },
                    "short_cite": { "type": "string", "nullable": true },
                    "title": { "type": "string" },
                    "publisher": { "type": "string", "nullable": true },
                    "issued_on": { "type": "string", "nullable": true },
                    "canonical_url": { "type": "string", "nullable": true },
                    "checked_on": { "type": "string", "nullable": true },
                    "archived_asset_id": { "type": "string", "format": "uuid", "nullable": true },
                    "inserted_at": { "type": "string", "format": "date-time" },
                    "updated_at": { "type": "string", "format": "date-time" }
                  }
                }
              } } },
              "400": { "description": "class is outside the closed vocabulary (`invalid_class`), or archive_base64 is missing, not valid base64, or decodes to zero bytes (`archive_unreadable`)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          },
          "patch": {
            "summary": "Correct a field on an existing Authority (LAW-61)",
            "description": "Exactly one of `id` or `citation` locates the Authority to update. Every other field is optional and left unchanged when absent. `citation` and `class` are immutable — they are the Authority's identity (see `POST /app/api/authorities`); changing either means a new Authority, not an update of this one. When `archive_base64` is given it is ingested as a new content asset and replaces `archived_asset_id`; the previous archive is left in place. Authorization: Lawyer tier only, the same gate as create.",
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "properties": {
                    "id": { "type": "string", "format": "uuid" },
                    "citation": { "type": "string", "description": "Looks up the existing Authority. Give this or `id`, not both." },
                    "title": { "type": "string" },
                    "short_cite": { "type": "string" },
                    "publisher": { "type": "string" },
                    "issued_on": { "type": "string" },
                    "canonical_url": { "type": "string" },
                    "checked_on": { "type": "string" },
                    "archive_base64": { "type": "string", "format": "byte", "description": "A new artifact version's bytes, base64-encoded." },
                    "content_type": { "type": "string", "description": "Defaults to application/octet-stream when absent or blank." }
                  }
                }
              } }
            },
            "responses": {
              "200": { "description": "The updated Authority", "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "properties": {
                    "id": { "type": "string", "format": "uuid" },
                    "class": { "type": "string" },
                    "citation": { "type": "string" },
                    "short_cite": { "type": "string", "nullable": true },
                    "title": { "type": "string" },
                    "publisher": { "type": "string", "nullable": true },
                    "issued_on": { "type": "string", "nullable": true },
                    "canonical_url": { "type": "string", "nullable": true },
                    "checked_on": { "type": "string", "nullable": true },
                    "archived_asset_id": { "type": "string", "format": "uuid", "nullable": true },
                    "inserted_at": { "type": "string", "format": "date-time" },
                    "updated_at": { "type": "string", "format": "date-time" }
                  }
                }
              } } },
              "400": { "description": "Neither id nor citation was given (`identifier_required`), both were (`ambiguous_identifier`), or archive_base64 is not valid base64 or decodes to zero bytes (`archive_unreadable`)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No authority matches the given id or citation (`not_found`)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/authorities/{id}": {
          "get": {
            "operationId": "readFiledAuthority",
            "summary": "Read a filed Authority's canonical citation",
            "description": "Resolves the Authority id and canonical citation only while its archived artifact remains available in storage. This is global reference data with no Project-scoped usage or disposition. Authorization: Lawyer tier only (Owner, Admin, or Lawyer); Clerk and Client are refused. Inherits the API's bearer-token or session-cookie authentication.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The filed Authority's id and canonical citation", "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["id", "citation"],
                  "properties": {
                    "id": { "type": "string", "format": "uuid" },
                    "citation": { "type": "string" }
                  }
                }
              } } },
              "400": { "description": "The path id is not a valid UUID" },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is below Lawyer tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "The Authority, archive reference, asset record, or stored bytes are missing", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The Authority or its archived artifact could not be read", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/authorities/{id}/archive": {
          "get": {
            "summary": "Read an Authority's archived artifact (LAW-93)",
            "description": "The bytes `POST /app/api/authorities` archived for the Authority, served as an attachment with the content type recorded at upload. `navigator project sync` hydrates `documents/cases/**` and `documents/rules/**` from this door, verifying each against the pointer's committed SHA-256. Authorization: Lawyer tier only, the same gate as the write.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The archived bytes", "content": { "application/octet-stream": { "schema": { "type": "string", "format": "binary" } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Authenticated caller is not Lawyer/admin" },
              "404": { "description": "No Authority with that id, or it carries no archive" }
            }
          }
        },
        "/app/api/assets": {
          "post": {
            "summary": "Publish one public-safe asset to the deployment's public assets bucket",
            "description": "The authenticated sibling of the ADC-backed `navigator ops assets upload` batch command (ENG-909): a single brand mark, hero image, or web font goes out with nothing but a `navigator site login` bearer, no bucket name or GCP credential. `key` is the exact bucket key, reachable immediately afterwards at `GET /assets/{key}`, and must fall below `brand/`, `img/`, or `fonts/` — the three bucket-served lanes `docs/assets.md` documents. No `project_id` — like `/app/api/authorities`, a public asset is deployment-wide, not matter-scoped. The handler writes only to the public assets bucket; it never touches the private documents bucket. `content_type` must match what `key`'s extension requires, and `sha256` must match the decoded bytes — both checked before a single byte reaches storage, catching transit corruption a post-write read-back alone could not. Writing the same key with the same bytes and content type again is a no-op (`unchanged: true`, `200`); a new or changed key writes through `cloud::StorageService` and answers `201`. Either way the handler then reads the object back from the same storage the public route serves, so the returned `sha256` and `bytes` certify what a browser will actually receive. Authorization: Owner/Admin only, the same gate `PATCH /app/api/brands/{key}` uses — a public asset is site-branding configuration, not matter-scoped lawyer work.",
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["key", "content_base64", "content_type", "sha256"],
                  "properties": {
                    "key": { "type": "string", "description": "The bucket key, e.g. `img/vesta-home/logo.svg` or `brand/rabbit.svg`. Must fall below brand/, img/, or fonts/, with no leading `/` and no `.` or `..` path segment." },
                    "content_base64": { "type": "string", "format": "byte", "description": "The asset's bytes, base64-encoded." },
                    "content_type": { "type": "string", "description": "Must equal the type key's extension requires (an image type, video/mp4, a web-font format, or text/plain for a fonts/*/OFL.txt license notice)." },
                    "sha256": { "type": "string", "description": "Lowercase hex SHA-256 of the decoded bytes; checked against the server's own digest." }
                  }
                }
              } }
            },
            "responses": {
              "200": { "description": "The key already held these exact bytes and content type; the write was skipped (`unchanged: true`)", "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "properties": {
                    "key": { "type": "string" },
                    "bytes": { "type": "integer" },
                    "content_type": { "type": "string" },
                    "sha256": { "type": "string" },
                    "unchanged": { "type": "boolean" }
                  }
                }
              } } },
              "201": { "description": "The asset was written (or overwritten) and read back", "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "properties": {
                    "key": { "type": "string" },
                    "bytes": { "type": "integer" },
                    "content_type": { "type": "string" },
                    "sha256": { "type": "string" },
                    "unchanged": { "type": "boolean" }
                  }
                }
              } } },
              "400": { "description": "key is outside brand/img/fonts, absolute, or traverses a segment (`invalid_key`), key's extension is not published by this door (`unsupported_content_type`), content_type does not match what the extension requires (`content_type_mismatch`), content_base64 is missing, not valid base64, or decodes to zero bytes (`content_unreadable`), the asset exceeds the size limit (`asset_too_large`), a font/woff2 payload is missing its signature (`invalid_font`), a fonts/*/OFL.txt payload is not valid UTF-8 or exceeds 64 KiB (`invalid_license`), or sha256 does not match the decoded bytes (`sha256_mismatch`)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Owner/Admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/entities/{id}": {
          "get": {
            "summary": "Get one entity by id",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "Entity", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/DirectoryEntity" }
              } } },
              "404": { "description": "Not found" }
            }
          },
          "patch": {
            "summary": "Update an entity",
            "description":
              "Partial update for one Entity row: every field is optional, and an absent one \
               leaves its column unchanged — a caller correcting only `jurisdiction_id` sends only \
               that field. A present `name` must not be blank, and `entity_type_id`/`jurisdiction_id` \
               must reference existing rows. The firm's own anchor Entity \
               (`NAVIGATOR_BOOTSTRAP_COMPANY`, falling back to the shipped firm) has \
               an immutable name — its type and jurisdiction remain editable — and renaming any \
               other Entity *into* the anchor's name is refused; both return 409. The name is \
               compared byte for byte, so a case or whitespace variant of the anchor's name counts \
               as a rename. Authorization: the caller's `persons.role` must be `lawyer` or \
               `admin`; anonymous, `client`, and non-lawyer `clerk` callers are rejected.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/UpdateEntityRequest" }
              } }
            },
            "responses": {
              "200": { "description": "Updated entity", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Entity" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "400": { "description": "Validation failed — a blank name, or an entity type or jurisdiction naming no existing row", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No entity with that id", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The firm anchor's name is immutable, or the rename would duplicate it", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          },
          "delete": {
            "summary": "Delete an entity",
            "description":
              "Removes one Entity row and returns it. The firm's own anchor Entity \
               (`NAVIGATOR_BOOTSTRAP_COMPANY`, falling back to the shipped firm) is undeletable and \
               returns 409 — `store::seed` re-creates that row by exact name on every boot, so \
               removing it would never stick. An Entity other rows still reference (a matter, say) \
               is also refused with 409, carrying the database's own detail naming the referencing \
               table. Authorization: the caller's `persons.role` must be `lawyer` or `admin`; \
               anonymous, `client`, and non-lawyer `clerk` callers are rejected.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The deleted entity", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Entity" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No entity with that id", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The firm anchor is protected, or other rows still reference this entity", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/jurisdictions": {
          "get": {
            "summary": "List all jurisdictions",
            "x-mcp-tool": "list_jurisdictions",
            "responses": {
              "200": { "description": "Jurisdiction list", "content": { "application/json": {
                "schema": { "type": "array",
                            "items": { "$ref": "#/components/schemas/Jurisdiction" } }
              } } }
            }
          }
        },
        "/app/api/entity-types": {
          "get": {
            "summary": "List all entity types",
            "responses": {
              "200": { "description": "EntityType list", "content": { "application/json": {
                "schema": { "type": "array",
                            "items": { "$ref": "#/components/schemas/EntityType" } }
              } } }
            }
          }
        },
        "/app/api/integrations/notion/ensure": {
          "post": {
            "summary": "Create or adopt each Project's Firm-private Notion page (admin)",
            "description":
              "Verifies the owning Firm’s selected Notion Projects database and uses that Firm’s credential on the current host. An incomplete lookup, conflicting match, or missing recorded page prevents creation. A successful ensure records the Firm-private page address before reporting the outcome. Outcomes include created, adopted, duplicate, wrong_parent, recorded_resource_missing, runtime_not_configured, credential_missing, credential_unusable, provider_unavailable, and address_not_recorded. The response carries outcomes only. Authorization requires an admin-tier session and use_integrations on the owning Firm.",
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "$ref": "#/components/schemas/ProjectSelector" }
            } } },
            "responses": {
              "200": { "description": "One outcome per selected Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/IntegrationReport" } } } },
              "400": { "description": "The selector or the event kind is not accepted", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not admin-tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No Project with that code is visible to the caller, or the caller may not use its Firm's integrations — the two answer identically on purpose", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/calendars/freebusy": {
            "post": {
                "summary": "Read merged attorney free/busy",
                "description": "Set personal=true for the signed-in attorney's busy blocks. Set project_code for the Project and its participating attorneys. Without either, the report covers the caller's Firms. An unreadable calendar is reported and is never an empty busy list. Event details are not included. Authorization: lawyer tier, plus read_attorney_calendars on the owning Firm.",
                "responses": { "200": { "description": "Busy blocks and any unreadable calendars" }, "401": { "description": "No authenticated session" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "The Project or Firm is outside the caller's scope" } }
            }
        },
        "/app/api/calendars/invitation-check": {
          "post": {
            "summary": "Compare an invitation with the participating lawyer's signed-in agenda",
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "additionalProperties": false,
              "required": ["uid", "participants"],
              "oneOf": [
                { "required": ["start", "end"], "properties": { "cancelled_without_start": { "const": false } } },
                { "required": ["cancelled_without_start"], "properties": { "cancelled_without_start": { "const": true } },
                  "not": { "anyOf": [{ "required": ["start"] }, { "required": ["end"] }] } }
              ],
              "properties": {
                "project_code": { "type": "string", "description": "Omit to match an accessible open Project by invitation participants." },
                "project_hint": { "type": "string", "maxLength": 80, "description": "Exact Project code from the invitation title. A recognized code also requires a matching participant." },
                "uid": { "type": "string" },
                "cancelled_without_start": { "type": "boolean", "description": "Read only exact UID matches when a whole-event cancellation supplies no start. Otherwise start and end are required." },
                "start": { "type": "string", "format": "date-time" },
                "end": { "type": "string", "format": "date-time" },
                "participants": { "type": "array", "items": { "type": "string" } }
              }
            } } } },
            "responses": {
              "200": { "description": "Calendar read coverage and exact UID matches, or an unresolved Project selection" },
              "400": { "description": "Invalid invitation scope or time window" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Unrestricted lawyer-tier session required" },
              "404": { "description": "No accessible Project" }
            }
          }
        },
        "/app/api/calendars/events": {
            "post": {
                "summary": "Read personal or Project Calendar events",
                "description": "Without project_code, event details come from the signed-in attorney's primary calendar. With project_code, the caller must have firm-side access to the Project and read_attorney_calendars on its Firm.",
                "responses": { "200": { "description": "Events, or an unreadable calendar" }, "401": { "description": "No authenticated session" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "The caller is outside the Firm" } }
            }
        },
        "/app/api/calendars/check": {
            "post": {
                "summary": "Check a window for conflicts and duplicate titles",
                "description": "Set personal=true for the signed-in attorney's calendars, or project_code for a Project. clear is false when a required calendar is unreadable, busy time or a Deadline overlaps the window, or the signed-in attorney's events repeat a title.",
                "responses": { "200": { "description": "The check result" }, "401": { "description": "No authenticated session" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "The Project or Firm is outside the caller's scope" } }
            }
        },
        "/app/api/calendars/invitations": {
            "post": {
                "summary": "Read or change Project Calendar participant invitations",
                "description": "Submit project_code and mode as form fields. Use show, shared or invite for a Project. For an event, submit its ID with inherit or choose and a person_<Person UUID> field for each chosen participant. An empty choice is retained.",
                "responses": { "200": { "description": "The recorded setting or guest choice" }, "303": { "description": "Return to the Calendar page" }, "400": { "description": "Invalid guest choice" }, "401": { "description": "Authentication required" }, "403": { "description": "Firm-side access required" }, "404": { "description": "Project outside caller scope" } }
            }
        },
        "/app/api/calendars/access": {
            "post": {
                "summary": "Report whether each attorney calendar can be read",
                "description": "Names each attorney in scope and reports whether free/busy can be read. Set personal=true to restrict the report to the signed-in attorney, or project_code for a Project.",
                "responses": { "200": { "description": "Per-attorney calendar access" }, "401": { "description": "No authenticated session" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "The Project or Firm is outside the caller's scope" } }
            }
        },
        "/app/api/calendars/access/report": {
            "post": {
                "summary": "Read recorded Calendar access",
                "description": "Reports Calendar access without enrolling the caller or changing Calendar settings. Send personal=true for the caller's recorded calendars or project_code for a Project.",
                "responses": { "200": { "description": "Recorded Calendar access evidence" }, "401": { "description": "No authenticated session" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "The Project or Firm is outside the caller's scope" } }
            }
        },
        "/app/api/calendars/participant-access": {
            "post": {
                "summary": "Read one participant's Project Calendar access within one Firm",
                "description": "Submit firm_id and person_id as UUIDs. Firm administrators see assignment, eligibility, and calendar ACL evidence. Apply requires project_code and quietly verifies the named reader assignment.",
                "responses": { "200": { "description": "Project Calendar access evidence" }, "401": { "description": "No authenticated session" }, "403": { "description": "Firm administration required" }, "404": { "description": "Firm outside caller scope" } }
            }
        },
        "/app/api/calendars/register": {
            "post": {
                "summary": "Record the signed-in attorney's calendar",
                "description": "Records a primary calendar or an opt-in free/busy calendar on the signed-in Person. A Google OIDC subject is not accepted as a calendar id.",
                "responses": { "200": { "description": "The recorded calendar" }, "400": { "description": "The calendar id is not valid" }, "401": { "description": "No authenticated session" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "The caller is outside the Firm" } }
            }
        },
        "/app/api/integrations/calendar/events": {
            "post": {
                "summary": "Read events from an authorized synthetic Project Calendar on staging",
                "requestBody": { "required": true, "content": { "application/json": { "schema": {
                    "type": "object",
                    "required": ["project_code", "start", "end"],
                    "properties": {
                        "project_code": { "type": "string" },
                        "start": { "type": "string", "format": "date-time" },
                        "end": { "type": "string", "format": "date-time" }
                    }
                } } } },
                "responses": {
                    "200": { "description": "Calendar event list" },
                    "400": { "description": "Invalid event window" },
                    "401": { "description": "No authenticated session" },
                    "403": { "description": "Administrator access required" },
                    "404": { "description": "Project Calendar outside the authorized staging scope" },
                    "502": { "description": "Calendar provider unavailable" }
                }
            }
        },
        "/app/api/integrations/calendar/ensure": {
          "post": {
            "summary": "Create or adopt each Project's shared Google Calendar (admin)",
            "description":
              "Creates or adopts the Project's Google Calendar under the Firm's delegated Workspace calendar owner. The name is the Project code, with a staging- prefix on staging. It records the calendar id for the existing Project resources link. Firm membership and Deadline mirroring reconcile separately. A recorded calendar is checked by id and never replaced. A closed or archived Project's calendar is made read-only instead and its booking link cleared. Outcomes: `created`, `adopted`, `present`, `read_only`, `recorded_resource_missing`, `duplicate`, `runtime_not_configured`, `credential_unusable`, `provider_unavailable`, `address_not_recorded`; `runtime_not_configured` carries a `detail` naming the missing deployment variable and the operator step that supplies it. Calendar outcomes include the identifier when known and the dry-run flag. Authorization: admin-tier, plus `use_integrations` on the Project's owning Firm.",
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "type": "object", "additionalProperties": false, "properties": {
                "project_code": { "type": "string" },
                "all": { "type": "boolean", "default": false },
                "dry_run": { "type": "boolean", "default": false, "description": "Plan with provider reads and no writes" }
              } }
            } } },
            "responses": {
              "200": { "description": "One outcome per selected Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/IntegrationReport" } } } },
              "400": { "description": "The selector is not accepted", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not admin-tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No Project with that code is visible to the caller, or the caller may not use its Firm's integrations — the two answer identically on purpose", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/integrations/contacts/sync": {
          "post": {
            "summary": "Sync each firm member's Google Contacts with their matters (admin)",
            "description":
              "For every firm-side participant on each selected Project, makes the contacts Navigator manages in that member's own Google Contacts exactly the other people on the member's open matters: creates missing ones, updates changed names, emails, and phone numbers, and removes people no longer on any of the member's open matters. Google Voice and Google Fi read those contacts to name a caller. Contacts Navigator did not create are never read or changed. Each provider write is verified by reading the managed contact back. Outcomes: `present` when already current, `synced` after changes, `verification_failed`, `runtime_not_configured`, `credential_unusable`, and `provider_unavailable`. The response carries counts only, never names or numbers. Authorization: admin-tier, plus `use_integrations` on the Project's owning Firm.",
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "$ref": "#/components/schemas/ProjectSelector" }
            } } },
            "responses": {
              "200": { "description": "One outcome per selected Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/IntegrationReport" } } } },
              "400": { "description": "The selector is not accepted", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not admin-tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No Project with that code is visible to the caller, or the caller may not use its Firm's integrations — the two answer identically on purpose", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/integrations/calendar/deadline-mirror": {
          "post": {
            "summary": "Reconcile Deadline events against the stored Project rows",
            "description":
              "Reconciles the Project's shared Google Calendar against its Deadline rows. The applied pass ensures the calendar before reconciling events. A dry run reads provider state and plans writes without making them. After a lost response, use a dry run to verify whether the calendar is recorded and how many event changes remain. Mirrored events carry the Deadline id so a retry can resume from provider state. An incomplete or unavailable result can follow partial writes. Calendar provider refusals include a sanitized reason and the action when available. A participating lawyer with Firm calendar access may sync one Project. A single-Project request returns calendar_owner_missing before calling Google when the owning Firm has no Workspace calendar owner. Bulk sync requires the admin tier and reports one outcome per Project.",
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "$ref": "#/components/schemas/DeadlineMirrorRequest" }
            } } },
            "responses": {
              "200": { "description": "One outcome per selected Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/IntegrationReport" } } } },
              "400": { "description": "The selector is not accepted", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Session cannot sync the selected Projects", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No Project with that code is visible to the caller, or the caller may not use its Firm's integrations — the two answer identically on purpose", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "422": { "description": "The selected Project's Firm has no Workspace calendar owner", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/integrations/notion/reconcile": {
          "post": {
            "summary": "Reconcile each Project against the selected Notion database (admin)",
            "description":
              "Compares the Project's recorded page address against every page in the owning Firm’s verified Notion Projects database on the current host carrying its code, and reports the repair decision. A missing, moved, duplicated, conflicting, or unshared page is an operator-visible outcome rather than a silent second page: outcomes are `unchanged`, `repaired`, `missing`, `duplicate`, `conflict`, `unavailable`, `not_recorded`, plus the resolution outcomes `ensure` reports. Only a `Repair` writes, and it preserves manual Notion fields. Authorization: admin-tier, plus `use_integrations` on the Project's owning Firm.",
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "$ref": "#/components/schemas/ProjectSelector" }
            } } },
            "responses": {
              "200": { "description": "One outcome per selected Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/IntegrationReport" } } } },
              "400": { "description": "The selector or the event kind is not accepted", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not admin-tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No Project with that code is visible to the caller, or the caller may not use its Firm's integrations — the two answer identically on purpose", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/integrations/slack/ensure": {
          "post": {
            "summary": "Create or adopt one Project's Firm-private Slack channel (admin)",
            "description":
              "Find-then-create a private channel named for the Project code, using the Firm's own bot token resolved from the Project's `firm_id`. The invite list is empty by construction: the adapter accepts only provider-issued member ids, Navigator stores none, and it will not turn a participation row or an email address into an invite — so the Firm's own Slack membership governs who joins. The channel id is recorded on the Project row. Outcomes: `created`, `adopted`, and the resolution outcomes. Authorization: admin-tier, plus `use_integrations` on the Project's owning Firm.",
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "$ref": "#/components/schemas/SlackIntegrationRequest" }
            } } },
            "responses": {
              "200": { "description": "One outcome per selected Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/IntegrationReport" } } } },
              "400": { "description": "The selector or the event kind is not accepted", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not admin-tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No Project with that code is visible to the caller, or the caller may not use its Firm's integrations — the two answer identically on purpose", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/integrations/slack/notify": {
          "post": {
            "summary": "Post one mechanism-only notice to a Project's Firm-private channel (admin)",
            "description":
              "`event` must be one of `project_opened`, `project_closed`, `project_reconciled`, or `integration_unavailable`; anything else is a 400 before any provider call. The vocabulary is closed precisely so this door cannot carry arbitrary text — a client name, a document title, a provider URL — into a channel; the posted message is derived from the event kind alone. Notify never provisions: a Project with no channel reports `no_channel` so an operator runs `ensure` deliberately. Outcomes: `notified`, `no_channel`, and the resolution outcomes. Authorization: admin-tier, plus `use_integrations` on the Project's owning Firm.",
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "$ref": "#/components/schemas/SlackIntegrationRequest" }
            } } },
            "responses": {
              "200": { "description": "One outcome per selected Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/IntegrationReport" } } } },
              "400": { "description": "The selector or the event kind is not accepted", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not admin-tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No Project with that code is visible to the caller, or the caller may not use its Firm's integrations — the two answer identically on purpose", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/integrations/project-resources/quarantine": {
          "post": {
            "summary": "Quarantine stale Project collaboration references",
            "description": "Atomically detaches the selected provider's references and records the actor on the Project's Relationship Log. Scoped to one Project and its owning Firm. Admin tier and use_integrations required.",
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "type": "object", "required": ["project_code", "provider"], "additionalProperties": false,
                "properties": { "project_code": { "type": "string" },
                  "provider": { "type": "string", "enum": ["slack", "notion"] },
                  "private_only": { "type": "boolean", "default": false,
                    "description": "Clear only the private link and preserve the matching shared or external link" } }
              }
            } } },
            "responses": {
              "200": { "description": "Outcome is quarantined or no_references", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/IntegrationReport" }
              } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Administrative session required" },
              "404": { "description": "Project is outside the caller's Firm scope or does not exist" }
            }
          }
        },
        "/app/api/integrations/slack/lifecycle": {
          "post": {
            "summary": "Keep each Project's private Slack channel archived when closed and active when open (admin)",
            "description":
              "Brings each selected Project's recorded private channel in step with the Project's status: the channel of a `closed` or `archived` Project is archived, and the archived channel of an `open` Project is unarchived. Archiving keeps the channel's history, which is part of the matter's record; nothing here deletes a channel. The channel is found by its recorded id, never by name, and a Project with no recorded channel reports `no_channel` rather than being provisioned. A dry run reports `would_archive` or `would_unarchive` and changes nothing. Each change is logged against the Project. Outcomes: `archived`, `unarchived`, `unchanged`, `would_archive`, `would_unarchive`, `no_channel`, `recorded_resource_missing`, `provider_unavailable`, and the resolution outcomes. Authorization: admin-tier, plus `use_integrations` on the Project's owning Firm.",
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "$ref": "#/components/schemas/SlackLifecycleRequest" }
            } } },
            "responses": {
              "200": { "description": "One outcome per selected Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/IntegrationReport" } } } },
              "400": { "description": "The selector is not accepted", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not admin-tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No Project with that code is visible to the caller, or the caller may not use its Firm's integrations — the two answer identically on purpose", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/project-repositories": {
          "get": {
            "summary": "Reconcile Project repository coordinates (admin)",
            "description":
              "Reports where a Project row and its `repository_url` disagree. A Project code is its repository name, so a row whose recorded \
               URL names a different repository is drift provable from the row alone — no checkout \
               and no configuration required. Findings carry a `severity` of `warn` or `fail`; the \
               report's `reconciled` is false when any finding is a `fail`. Where the deployment \
               has a configured forge pair, a row recorded outside it is reported as a `warn` and \
               `compared_against_deployment_forge` is true; where it has none that comparison is \
               skipped and the flag is false. `project_codes` lists every Project code in scope, sorted, \
               including the ones with no finding — the repository-side reconciliation (`navigator \
               projects drift`) reads it to ask whether a checkout's declared code names a live row \
               at all, which the finding set alone cannot answer. Owner can reconcile the whole deployment. Admin can reconcile Projects \
               owned by Firms where they currently hold Admin membership.",
            "responses": {
              "200": { "description": "The reconciliation report", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not admin-tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The matters could not be read", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/project-private-terms-reconciliation": {
          "get": {
            "summary": "Reconcile Project private-terms records (admin)",
            "description":
              "Names each Project in scope whose `GET /app/api/projects/{id}/private-terms` response would be refused: \
               a dangling participation or referenced-person id, a missing client or referenced Entity, or Entity \
               identifier data that is malformed — a non-object `metadata`, or a `metadata.ein` present but not \
               `NN-NNNNNNN`. The report runs the same checks the private-terms read refuses on (`store::private_terms`) \
               and lists one entry per broken matter — its `project_id`, `code`, and `items`, each carrying the failing \
               `kind`, the dangling record `id`, and its `attached_as` attachment (`participation`, `reference:person`, \
               `project.client`, `reference:entity`) or malformed `field` path — so a repair can be attributed from an \
               admin workstation without server logs. Healthy matters are omitted, and no name, mailbox, phone, or EIN \
               crosses this door: a dangling id is the most the reconciliation needs. Fail-closed is unchanged — the \
               private-terms read still refuses 409/422. Owner sees deployment-wide findings. Admin sees findings for \
               Projects owned by Firms where they currently hold Admin membership.",
            "responses": {
              "200": { "description": "The reconciliation report — one entry per matter with a finding, empty on a clean deployment", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not admin-tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The matters could not be read", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/retainers": {
          "get": {
            "summary": "Read retainer revisions and the open Projects pinned to each",
            "description": "Lists every retainer revision the caller's Firm Libraries publish (`retainers/library.yaml`), with its effective date, flat fee, named variants, and whether it is current or retired, and the open participating Projects whose Notation snapshot pins it. A pin no reachable library publishes is still listed. Authorization: lawyer tier, firm-side participation.",
            "responses": {
              "200": { "description": "Participation-scoped retainer usage", "content": { "application/json": {
                "schema": { "type": "object", "required": ["revisions", "unreadable_templates"],
                  "properties": { "revisions": { "type": "array", "items": { "type": "object" } },
                                  "unreadable_templates": { "type": "integer" } } }
              } } },
              "401": { "description": "Authentication required" },
              "403": { "description": "Lawyer session required" }
            }
          }
        },
        "/app/api/clauses/{code}/usage": {
          "get": {
            "summary": "Read Clause version usage across participating Projects",
            "description": "Lists Project Templates and Notations that pin each version and open Project onboarding with no library Clause beyond arbitration.",
            "parameters": [
              { "name": "code", "in": "path", "required": true, "schema": { "type": "string" } }
            ],
            "responses": {
              "200": { "description": "Participation-scoped Clause usage", "content": { "application/json": {
                "schema": { "type": "object", "required": ["versions", "arbitration_only", "unreadable_templates"],
                  "properties": { "versions": { "type": "object" }, "arbitration_only": { "type": "array", "items": { "type": "object" } },
                                  "unreadable_templates": { "type": "integer" } } }
              } } },
              "401": { "description": "Authentication required" },
              "403": { "description": "Lawyer session required" },
              "404": { "description": "No such Clause" }
            }
          }
        },
        "/app/api/onboarding-agreements": {
          "get": {
            "summary": "List existing onboarding agreements across the lawyer's participating Projects",
            "responses": {
              "200": { "description": "Notation runs and separately filed onboarding documents", "content": {
                "application/json": { "schema": { "type": "array", "items": { "type": "object",
                  "required": ["project", "title", "state", "notation_id", "document_id", "envelope_id"],
                  "properties": {
                    "project": { "type": "string" }, "title": { "type": "string" }, "state": { "type": "string" },
                    "notation_id": { "type": ["string", "null"], "format": "uuid" },
                    "document_id": { "type": ["string", "null"], "format": "uuid" },
                    "envelope_id": { "type": ["string", "null"] }
                  } } } } } },
              "401": { "description": "Authentication required" },
              "403": { "description": "Lawyer session required" }
            }
          }
        },
        "/app/api/lawyer/hearings": {
          "get": {
            "summary": "List Hearings across the signed-in lawyer's dashboard Projects",
            "description": "Defaults to upcoming Hearings through the next 14 court-local dates, including today. Returns recorded Hearings, pending dates, and court events without a Deadline.",
            "parameters": [
              { "name": "from", "in": "query", "schema": { "type": "string", "format": "date" } },
              { "name": "through", "in": "query", "schema": { "type": "string", "format": "date" } },
              { "name": "lawyer", "in": "query", "schema": { "type": "string", "format": "uuid" } },
              { "name": "state", "in": "query", "schema": { "type": "string" } },
              { "name": "mode", "in": "query", "schema": { "type": "string", "enum": ["remote_approved", "remote_requested", "in_person", "unknown"] } },
              { "name": "needs_coverage", "in": "query", "schema": { "type": "boolean", "default": false } }
            ],
            "responses": {
              "200": { "description": "Filtered Hearing rows and Projects whose Calendars could not be read", "content": { "application/json": { "schema": {
                "type": "object", "required": ["filter", "rows", "unreadable_calendars"],
                "properties": {
                  "filter": { "type": "object" },
                  "rows": { "type": "array", "items": { "type": "object", "required": ["project", "title", "starts_at", "mode", "coverage_status", "flags"] } },
                  "unreadable_calendars": { "type": "array", "items": { "type": "string" } },
                  "lawyers": { "type": "array", "description": "Id and name of each lawyer on these dates before the other filters", "items": { "type": "array", "items": { "type": "string" } } },
                  "states": { "type": "array", "items": { "type": "string" } }
                }
              } } } },
              "400": { "description": "Invalid Hearing filters" },
              "401": { "description": "Authentication required" },
              "403": { "description": "Interactive lawyer session required" }
            }
          }
        },
        "/app/api/projects/{id}/hearings/{deadline}/work": {
          "post": {
            "summary": "Record a Hearing brief, objectives, coverage, or outcome",
            "description": "The responsible lawyer prepares a brief and offers coverage for the current Hearing revision. Brief sources and File-Ready documents must belong to the Project. The named participating lawyer accepts coverage independently. A reported next date enters Court date review as unverified.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "deadline", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "oneOf": [
                { "required": ["action", "revision", "brief"], "properties": {
                  "action": { "const": "brief" },
                  "revision": { "type": "object", "required": ["starts_at"], "properties": {
                    "starts_at": { "type": "string", "format": "date-time" },
                    "calendar_sequence": { "type": ["integer", "null"] }
                  }, "additionalProperties": false },
                  "brief": { "type": "object", "required": ["source_document_id"], "properties": {
                    "source_document_id": { "type": "string", "format": "uuid" },
                    "department": { "type": ["string", "null"], "maxLength": 500 },
                    "meeting_id": { "type": ["string", "null"], "maxLength": 500 },
                    "passcode": { "type": ["string", "null"], "maxLength": 500 },
                    "dial_in": { "type": ["string", "null"], "maxLength": 500 },
                    "client_attendance": { "type": ["string", "null"], "maxLength": 500 },
                    "client_confirmed": { "type": ["boolean", "null"] },
                    "client_phone": { "type": ["string", "null"], "maxLength": 500 },
                    "opposition": { "type": ["string", "null"], "maxLength": 500 },
                    "hearing_scope": { "type": ["string", "null"], "maxLength": 500 },
                    "outside_scope": { "type": ["string", "null"], "maxLength": 500 },
                    "what_to_bring": { "type": ["string", "null"], "maxLength": 500 },
                    "stipulations": { "type": ["string", "null"], "maxLength": 500 },
                    "paper_ids": { "type": "array", "maxItems": 20, "uniqueItems": true,
                      "items": { "type": "string", "format": "uuid" } }
                  }, "additionalProperties": false }
                }, "additionalProperties": false },
                { "required": ["action", "lines"], "properties": {
                  "action": { "const": "objectives" },
                  "lines": { "type": "array", "minItems": 1, "maxItems": 3, "items": { "type": "string", "maxLength": 240 } },
                  "dry_run": { "type": "boolean", "default": false }
                }, "additionalProperties": false },
                { "required": ["action", "offer_id", "substitute"], "properties": {
                  "action": { "const": "offer_coverage" },
                  "offer_id": { "type": "string", "format": "uuid" },
                  "substitute": { "type": "string", "format": "uuid" }
                }, "additionalProperties": false },
                { "required": ["action", "offer_id"], "properties": {
                  "action": { "const": "accept_coverage" },
                  "offer_id": { "type": "string", "format": "uuid" }
                }, "additionalProperties": false },
                { "required": ["action", "report"], "properties": {
                  "action": { "const": "report" },
                  "report": { "type": "object", "required": ["mode", "appearances", "results", "order"], "properties": {
                    "mode": { "type": "string", "enum": ["in_person", "remote"] },
                    "appearances": { "type": "string", "maxLength": 500 },
                    "results": { "type": "array", "items": { "type": "string", "enum": ["met", "partly_met", "not_met"] } },
                    "order": { "type": "string", "maxLength": 4000 },
                    "next_at": { "type": ["string", "null"], "format": "date-time" }
                  }, "additionalProperties": false },
                  "dry_run": { "type": "boolean", "default": false }
                }, "additionalProperties": false }
              ]
            } } } },
            "responses": {
              "200": { "description": "Resulting objectives and report" },
              "400": { "description": "Invalid objective, report, or Hearing state" },
              "401": { "description": "Authentication required" },
              "403": { "description": "Caller is not authorized to perform this Hearing action" },
              "404": { "description": "Hearing unavailable to the caller" }
            }
          }
        },
        "/app/api/lawyer/deadline-projects": {
          "get": {
            "summary": "List Projects for the signed-in lawyer's Deadline reports",
            "description": "Defaults to the serving Firm's dashboard inventory. The readiness inventory includes pitches and Project Skill practice area where known. With include_deadlines, returns the Projects and their Deadlines in one authorized read. Use scope=participating to include the lawyer’s Firm-side Project participation across Firms on this deployment. The response confirms that scope and includes scheduling policies by Project ID when it also includes Deadlines. Supply deadline_schedule_timezone for the signed-in attorney’s availability and work plan. Every read works without a checkout.",
            "parameters": [{ "name": "include_pitch", "in": "query", "schema": { "type": "boolean", "default": false } }, { "name": "include_deadlines", "in": "query", "schema": { "type": "boolean", "default": false } }, { "name": "scope", "in": "query", "schema": { "type": "string", "enum": ["dashboard", "participating"], "default": "dashboard" }, "description": "Participating scope returns an object with a scope marker and the authorized Projects." }, { "name": "deadline_schedule_timezone", "in": "query", "schema": { "type": "string" }, "description": "IANA time zone for the attorney’s working hours." }],
            "responses": {
              "200": { "description": "Authorized Projects in the requested scope. With include_pitch, returns Projects with practice area. Participating scope without Deadlines returns the Project inventory with a scope marker. With include_deadlines, returns Projects and their recorded Deadlines.", "content": { "application/json": { "schema": { "oneOf": [{ "type": "array", "items": { "type": "object", "required": ["id", "code", "name", "status"], "properties": { "id": { "type": "string", "format": "uuid" }, "code": { "type": "string" }, "name": { "type": "string" }, "status": { "type": "string", "enum": ["open", "closed"] } } } }, { "type": "object", "required": ["projects"], "not": { "required": ["deadlines"] }, "properties": { "scope": { "type": "string", "const": "participating" }, "projects": { "type": "array", "items": { "type": "object", "required": ["id", "code", "name", "status"], "properties": { "id": { "type": "string", "format": "uuid" }, "code": { "type": "string" }, "name": { "type": "string" }, "status": { "type": "string", "enum": ["open", "pitch"] }, "practice_area": { "type": ["string", "null"] } } } } } }, { "type": "object", "required": ["projects", "deadlines"], "properties": { "projects": { "type": "array", "items": { "type": "object" } }, "deadlines": { "type": "array", "items": { "type": "object", "required": ["id", "project_id", "due_at", "status"] } }, "scope": { "type": "string", "const": "participating", "description": "Confirms participation-wide coverage." }, "project_scheduling_policies": { "type": "object", "description": "Scheduling policies keyed by Project ID for participation-wide coverage." } } }] } } } },
              "401": { "description": "Authentication required" },
              "403": { "description": "Lawyer session required" },
              "400": { "description": "Invalid scope, deadline filter, or time zone" },
              "500": { "description": "The Project inventory could not be read" }
            }
          }
        },
        "/app/api/project-lifecycle": {
          "get": {
            "summary": "Read Project lifecycle fields (admin)",
              "description":
              "Returns one minimal row per matter with its `code`, `status`, `closed_at`, `closure_reason`, `lifecycle`, and \
               derived `source_state`. Owner sees deployment-wide rows. Admin sees Projects owned by Firms where they \
               currently hold Admin membership. The response omits the repository URL and Drive folder id.",
            "responses": {
              "200": { "description": "The lifecycle rows", "content": { "application/json": {
                "schema": { "type": "array", "items": { "type": "object", "required": ["code", "status", "lifecycle", "brand", "firm_id", "closed_at", "closure_reason", "source_state"], "properties": {
                  "code": { "type": "string" },
                  "status": { "type": "string", "enum": ["open", "closed", "archived"] },
                  "lifecycle": { "type": "string", "enum": ["open", "pitch", "active", "closed", "archived"],
                    "description": "Active requires verified completed DocuSign onboarding." },
                  "brand": { "type": "string", "description": "The house brand the Project belongs to." },
                  "firm_id": { "type": ["string", "null"], "format": "uuid", "description": "The owning Firm, or null when the Project has not been assigned." },
                  "closed_at": { "type": ["string", "null"], "format": "date-time" },
                  "closure_reason": { "type": ["string", "null"], "enum": ["pitch_declined", "pitch_lapsed", "pitch_withdrawn", "pitch_superseded", "engagement_completed", "client_terminated", "firm_withdrew", null] },
                  "source_state": { "type": "string",
                    "enum": ["not_enabled", "pending", "unknown", "attached", "initialized", "failed"],
                    "description": "Derived from repository_url/forge_provisioned_at/git_initialized_at — never a stored column. See docs/glossary/project.md." }
                } } }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not admin-tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The matters could not be read", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/project-surfaces/{id}": {
          "get": {
            "summary": "Read nonsecret Project coordinates for manifest fill and gate",
            "description":
              "Read-only. Returns Project code, repository URL, DRI email sets, and private Slack and Notion URLs for connected providers. Owners and administrators of the owning Firm may read these coordinates. CI document sessions may read only their bound Project.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The Project's nonsecret coordinates", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No Project with that id in scope. Admin needs current Admin membership on the owning Firm.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The Project coordinates could not be read", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "Create or adopt a Project's Drive ingest folder and source repository (admin)",
            "description":
              "Creates or adopts the three handles a Project opens with: the documents-bucket \
               prefix `projects/<code>/documents` (a key convention; nothing is written), the Drive ingest \
               folder named for the code, and one private source repository named for the code. \
               Each step is idempotent — an existing folder or repository is adopted, a recorded \
               `repository_url` is left alone, and an entirely absent provider configuration \
               skips that surface with a reason in the response. Partial or invalid provider \
               configuration fails the request with its initialization error. A Project whose \
               Firm is missing a Forgejo coordinate (the Forgejo root URL, or the Firm's \
               projected Forgejo identity) answers `422 forgejo_unavailable` \
               naming every missing piece, so a fleet-wide backfill sweep can report it per \
               Project and continue. \
               Matter-open runs this pass best-effort; this door is the \
               admin retry for a failed or legacy Project. Project participation is never copied \
               onto the forge. Owner has deployment-wide access. Admin needs current Admin membership on the owning Firm.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The recorded handles", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not admin-tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No matter with that id", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "422": { "description": "The Project's Firm is missing a Forgejo coordinate; the message names every missing piece", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "Drive, forge, or the store failed", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/projects": {
          "get": {
            "summary": "List the caller's matters",
            "x-mcp-tool": "list_projects",
            "description":
              "Every matter the caller may see, already scoped — the directory lens for \
               Owner/Admin, participation for lawyer/clerk, the client's own matters for a client. \
               Authorization: any authenticated session.",
            "responses": {
              "200": { "description": "The caller's visible matters", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The matters could not be read", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "Open a matter",
            "x-mcp-tool": "create_project",
            "description":
              "Opens a new Project: it runs the conflict check, requires the opening attorney's \
               conflict attestation, and designates both DRIs. The Project's Drive ingest folder \
               and source repository are then created or adopted best-effort — a Drive or forge \
               fault leaves the Project open, and `POST /app/api/project-surfaces/{id}` retries. \
               The client of record must be a pre-existing \
               `client`-role person (never a firm attorney), and the entity must \
               already exist. `attestation` must be `true` — a Project open with no attestation is \
               refused (`attestation_required`). The attorney attests they have checked for \
               conflicts, and that either none prevent the open or the Project is not legal \
               advice. A **blocking** conflict (adverse to a current client) is a hard \
               `409 conflict_blocked` that no attestation overrides. The \
               attester is the authenticated session's person, recorded on the attestation audit \
               row and designated the accountable lawyer DRI — never taken from the request body. \
               Authorization: the caller's `persons.role` must be `lawyer` or `admin`; at this firm \
               `lawyer` is an attorney, so this is the 'an attorney is opening and attesting' gate. \
               Any lawyer-tier attester may be the lawyer DRI on any Firm or Brand. \
               Anonymous, `client`, and non-lawyer `clerk` callers are rejected. Optionally opens \
               the matter already closed: `status: \"closed\"` with a required `closed_at` records \
               an engagement that ended before anyone opened its row, in one call, through the \
               same transition validation `POST /app/api/projects/{id}/lifecycle` runs.",
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/OpenMatterRequest" }
              } }
            },
            "responses": {
              "201": { "description": "The opened matter", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Project" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "400": { "description": "Validation failed, a bad client/entity reference, a non-client client of record, an ineligible lawyer DRI, or a missing attestation", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "A blocking conflict (adverse to a current client) or a duplicate project code", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/projects/{id}": {
          "get": {
            "summary": "Get one matter",
            "description":
              "One matter the caller may see. Authorization: any authenticated session; a matter \
               the caller does not participate in returns a non-disclosing 404 (Owner/Admin see \
               all).",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The matter", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "patch": {
            "summary": "Update a matter's descriptive fields or Firm/brand pair",
            "description":
              "Updates descriptive fields of an existing matter, or atomically changes its Firm and \
               brand as a matching pair. A Firm/brand update requires Owner or an Admin who can \
               administer the target Firm; ordinary descriptive updates require Lawyer-tier access. \
               This is the \
               descriptive update only: it runs no conflict check and provisions no repo (those \
               belong to matter-open and `POST /app/api/project-surfaces/{id}`), and it does not \
               change the matter's \
               lifecycle `status`/`closed_at` — moving through open/closed/archived is a transition \
               with firm retention semantics, handled by `POST /app/api/projects/{id}/lifecycle`, \
               not this edit. `status` and `closed_at` are rejected outright (`400`) rather than \
               silently dropped if a caller posts them — a caller must be told a field it named was \
               not applied. **Every field is optional and this is always a patch**: send only the \
               fields you want to change. An absent field — or an explicit `null` — leaves its \
               column exactly as it was, and an empty string clears it. Nothing is blanked out \
               because a body did not mention it. `name` is the one exception to clearing: an \
               empty `name` is rejected rather than applied, while omitting it leaves the name \
               alone. `firm_id` and `brand` must be supplied together and the Firm must wear that \
               brand. Anonymous, `client`, and non-lawyer `clerk` callers are rejected.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/UpdateProjectRequest" }
              } }
            },
            "responses": {
              "200": { "description": "The updated matter", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Project" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "400": { "description": "Validation failed — a blank name or an entity that does not exist", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No matter with that id", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          },
          "delete": {
            "summary": "Delete a matter",
            "description":
              "Removes one matter and returns it. A matter opened the normal way carries dependent \
               rows (notations, documents, invoices), \
               whose foreign keys block the delete — returned as 409 with the database's own detail \
               naming the referencing table, a conflict the caller resolves by detaching or closing \
               those records first. The matter's participation rows, Lawyer DRI included, go with it. \
               Authorization: the caller's `persons.role` must be `lawyer` or `admin`; \
               anonymous, `client`, and non-lawyer `clerk` callers are rejected.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The deleted matter", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Project" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No matter with that id", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "Other records still reference this matter", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/project-forgejo-team/{id}": {
          "get": {
            "summary": "Check membership of the Project repository in the Firm's Forgejo team",
            "description": "Requires an unscoped Owner or an Admin of the owning Firm. Reports membership for an explicitly configured selected-repository team.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Team and membership status" }, "204": { "description": "No team configured" }, "401": { "description": "Sign-in required" }, "403": { "description": "Owner or Admin role required" }, "404": { "description": "Project unavailable" }, "424": { "description": "Forgejo team or provisioning grant unavailable" } }
          },
          "post": {
            "summary": "Reconcile the Firm's Forgejo provisioning team",
            "description": "Requires an unscoped Owner or an Admin of the owning Firm. The dedicated team grants access to private, unarchived repositories corresponding to the Firm's open or pitch Projects.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Team reconciled" }, "204": { "description": "No team configured" }, "401": { "description": "Sign-in required" }, "403": { "description": "Owner or Admin role required" }, "404": { "description": "Project unavailable" }, "424": { "description": "Forgejo team or provisioning grant unavailable" } }
          }
        },
        "/app/api/projects/{id}/onboarding/verify": {
          "post": {
            "summary": "Attest a manually executed onboarding retainer",
            "description": "Lawyer-tier, firm-side participation required. The signed-in lawyer attests that the Project's current onboarding revision was fully executed outside a provider workflow: by hand (`wet_ink`), as an emailed PDF (`emailed_pdf`), or through a Firm-only DocuSign countersignature (`docusign_countersign`, which requires the Firm's completed envelope id). A dry run (`apply: false`) validates without recording. Recording the attestation makes the Project's execution verified; a newer onboarding revision clears it until re-verified.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": { "schema": { "type": "object", "required": ["asset_id", "method", "client_signed_on"], "properties": {
                "asset_id": { "type": "string", "format": "uuid", "description": "The current onboarding revision the lawyer attests." },
                "method": { "type": "string", "enum": ["wet_ink", "emailed_pdf", "docusign_countersign"], "description": "How the retainer was executed outside a provider workflow." },
                "client_signed_on": { "type": "string", "format": "date", "description": "The client's own signing date; not in the future." },
                "firm_signed_on": { "type": "string", "format": "date", "description": "The Firm's countersignature date; defaults to the client's date; not in the future." },
                "envelope_id": { "type": "string", "format": "uuid", "description": "The Firm's DocuSign envelope id; required for `docusign_countersign`." },
                "apply": { "type": "boolean", "default": false, "description": "Record the attestation. A dry run validates and reports without writing." }
              } } } }
            },
            "responses": {
              "200": { "description": "The attestation (recorded, or validated as a dry run)", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "Invalid method, dates, or missing envelope id", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No Project or onboarding revision in firm-side participation scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The onboarding revision changed under the verification, or the Project is not open for verification", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "422": { "description": "The DocuSign countersign envelope is not completed or could not be validated", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/status": {
          "get": {
            "summary": "Read live matter lifecycle and onboarding evidence",
            "description": "Lawyer-tier, firm-side participation required for every tier. Returns the Project description, workbench lifecycle label, current project_status, opened_at (Project creation), closed_at, onboarding_jurisdiction, ordered history, source_state, firm_integrations (the owning Firm's Google Calendar and Google Drive switches, both false without a Firm), onboarding presence and document visibility, recorded DocuSign envelope and signer status, and missing onboarding work; a missing Drive folder is listed only when the Firm has Drive on. Execution is verified from a completed onboarding Signature or a reviewed, manually imported retainer.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "Live lifecycle evidence", "content": { "application/json": {
                "schema": { "type": "object" }
              } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "No matter in firm-side participation scope" }
            }
          }
        },
        "/app/api/projects/portal-links": {
          "get": {
            "x-mcp-tool": "project_portal_link",
            "summary": "Read client Matter Page links",
            "description": "Lists Projects in the lawyer's firm-side participation, including closed Projects. Each result has the Brand, its portal URL or a reason it is unavailable, and the client DRI's sign-in address when available.",
            "parameters": [{ "name": "project", "in": "query", "schema": { "type": "string" }, "description": "Project code. Omit to list all accessible Projects." }],
            "responses": {
              "200": { "description": "Project portal links", "content": { "application/json": {
                "schema": { "type": "array", "items": { "type": "object", "properties": {
                  "project_code": { "type": "string" }, "brand": { "type": "string" },
                  "portal_url": { "type": ["string", "null"], "format": "uri" },
                  "host_gap": { "enum": ["no_serving_host", "wrong_brand_host", null] },
                  "sign_in_email": { "type": ["string", "null"] }, "placeholder_address": { "type": "boolean" }
                } } }
              } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "No Project in firm-side participation scope" }
            }
          }
        },
        "/app/api/projects/portal-readiness": {
          "get": {
            "summary": "Check client access to the Matter Page",
            "description": "Reports Brand host, client DRI sign-in address, client page access, visible signed engagement letter, answer count and private Slack channel. Requires lawyer-tier firm-side participation. This check records no visit and sends no notice.",
            "parameters": [{ "name": "project", "in": "query", "schema": { "type": "string" }, "description": "Project code. Omit to check all accessible Projects." }],
            "responses": {
              "200": { "description": "Portal readiness and reasons per Project", "content": { "application/json": {
                "schema": { "type": "array", "items": { "type": "object", "properties": {
                  "project_code": { "type": "string" }, "brand": { "type": "string" },
                  "portal_url": { "type": ["string", "null"], "format": "uri" }, "host_gap": { "type": ["string", "null"] },
                  "sign_in_email": { "type": ["string", "null"] }, "placeholder_address": { "type": "boolean" },
                  "client_dri_present": { "type": "boolean" }, "page_renders": { "type": "boolean" },
                  "signed_engagement_letter_visible": { "type": "boolean" }, "visible_answers": { "type": "integer", "minimum": 0 },
                  "private_slack_channel_recorded": { "type": "boolean" }, "ready": { "type": "boolean" },
                  "reasons": { "type": "array", "items": { "type": "string" } }
                } } }
              } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "No Project in firm-side participation scope" }
            }
          }
        },
        "/app/api/projects/{id}/portal-invitation": {
          "get": {
            "summary": "Read invitation details for an accepted Legal Plan Project",
            "description": "Requires lawyer-tier firm-side participation. Resolves the participating client DRI and the Project's Brand portal URL for an unsent invitation.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "Recipient and portal URL", "content": { "application/json": {
                "schema": { "type": "object", "required": ["recipient", "portal_url"], "properties": {
                  "recipient": { "type": "string", "format": "email" },
                  "portal_url": { "type": "string", "format": "uri" }
                } }
              } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "No Project in firm-side participation scope" },
              "409": { "description": "The Project, recipient, or Brand is not ready for an invitation" }
            }
          }
        },
        "/app/api/projects/{id}/testimonial": {
          "post": {
            "summary": "Submit or edit the authenticated client's testimonial",
            "description":
              "Saves the current caller's testimonial for this matter. The caller's person id is \
               derived from the authenticated session; the body cannot select a person or matter. \
               Only the matter's client DRI may write. `request_public: true` records client consent, \
               but does not publish the testimonial. Every edit clears prior publication approval.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["quote", "request_public"],
                  "additionalProperties": false,
                  "properties": {
                    "quote": { "type": "string" },
                    "attribution": { "type": ["string", "null"] },
                    "request_public": { "type": "boolean" }
                  }
                }
              } }
            },
            "responses": {
              "200": { "description": "Saved testimonial", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Testimonial" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No client-DRI testimonial in scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/testimonials/{id}/publish": {
          "post": {
            "summary": "Publish a consented testimonial",
            "description": "An Admin or Owner who participates on the Project’s firm side may approve a testimonial with current public consent. A client edit requires a fresh approval.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "Published testimonial", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Testimonial" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Admin or Owner required", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No testimonial in scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "Client consent is required", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/testimonials/{id}/unpublish": {
          "post": {
            "summary": "Unpublish a testimonial",
            "description": "An Admin or Owner who participates on the Project’s firm side may remove a testimonial from the public website while preserving the client’s consent record.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "Unpublished testimonial", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Testimonial" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Admin or Owner required", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No testimonial in scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/projects/{id}/close": {
          "post": {
            "summary": "Open a matter's closing-letter notation",
            "description":
              "Opens the firm-signed `offboarding__letter` notation on an existing matter, addressed to \
               the matter's client — the REST mirror of the lawyer close control, converging on the \
               same command. `201 Created` carrying the new notation's id; the walk that follows \
               (and the eventual flip to `closed`) is driven separately. Authorization: the \
               caller's `persons.role` must be `lawyer` or `admin`, and the caller must \
               participate in the matter — an out-of-scope matter returns 404, never disclosing its \
               existence (`admin` bypasses the scope check).",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "201": { "description": "The closing notation was opened", "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["notation_id"],
                  "properties": {
                    "notation_id": { "type": "string", "format": "uuid" }
                  }
                }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such matter, or the caller does not participate in it", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The matter has no client to address the closing letter to", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The closing notation could not be opened", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/projects/{id}/code": {
          "post": {
            "summary": "Rename a Project code",
            "description":
              "Changes `project.code` and records the DevOps follow-up for the Forgejo repository, \
               the Project Folder names, the documents and finance prefixes, and the repository URL. \
               The code is unique within the owning Firm, and unique across Firms because \
               `/app/projects/{code}` addresses one Project. `project_code_available` is the check. \
               A second rename waits until the open follow-up is finished. Authorization: Owner, or \
               an Admin who oversees the owning Firm. A Project with no Firm is Owner only. \
               `PATCH /app/api/projects/{id}` still cannot change `code`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["code"],
                  "properties": {
                    "code": { "type": "string", "description": "The new Project code." }
                  }
                }
              } }
            },
            "responses": {
              "200": { "description": "The renamed Project and its pending follow-up", "content": { "application/json": {
                "schema": { "type": "object" }
              } } },
              "400": { "description": "The code is blank, unchanged, or the wrong shape", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No matter with that id, or the caller does not oversee its Firm", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The code is already in use, or a follow-up is still open", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/projects/{id}/pitch-deletion": {
          "get": {
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "summary": "Preview deletion of a closed pitch Project",
            "description": "A participating lawyer can check whether a closed pitch can be deleted and see the number of Deadlines and live Tasks affected. The response supplies the fields required to confirm deletion.",
            "responses": {
              "200": { "description": "Project deletion preview", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ClosedPitchDeletion" }
              } } },
              "400": { "description": "The Project is ineligible or preservation is incomplete" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer-tier access required" },
              "404": { "description": "Project unavailable or outside firm-side participation" },
              "409": { "description": "Retained records prevent deletion" }
            }
          },
          "delete": {
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "summary": "Permanently delete a closed pitch Project",
            "description": "A participating lawyer confirms the Project code and sends the preview fields. Navigator checks the Project and counts again before removing the portal mount, Deadlines, and live Tasks. Task audit history and object-storage archives are preserved.",
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ClosedPitchDeletion" }
              } }
            },
            "responses": {
              "204": { "description": "Project deleted" },
              "400": { "description": "The confirmation is stale, the Project is ineligible, or preservation is incomplete" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer-tier access required" },
              "404": { "description": "Project unavailable or outside firm-side participation" },
              "409": { "description": "Retained records prevent deletion" }
            }
          }
        },
        "/app/api/projects/{id}/lifecycle": {
          "post": {
            "summary": "Move a matter through its lifecycle",
            "x-mcp-tool": "close_project",
            "description":
              "Moves a matter directly through `open` → `closed` → `archived`, the REST door onto \
               `store::projects::transition_project`. Distinct from `POST /app/api/projects/{id}/close`: \
               that door opens the firm-signed closing-letter notation and leaves the status flip to \
               the walk that follows, while this one flips `status`/`closed_at` immediately and opens \
               no notation. A close or archive also makes the Project's shared calendar read-only and \
               clears its booking link, and archives its recorded private Slack channel, best-effort; a reopen unarchives the channel. `closed_at` is derived from `transition` and optional \
               `effective_at`, never posted directly. An effective time must be RFC 3339, not be in the future, and not \
               precede matter-open. Without one, an existing close stamp is preserved. Re-applying \
               the same transition and effective time is idempotent; supplying a different valid \
               effective time corrects the retention start. `archived` is terminal — every transition off it, other than a repeated \
               archive, is refused as `400`. Routine completion requires settled ARAG and LegalEASE claims. \
               A payment conflict returns `legal_plan_payment_pending` and names claims and balances to Firm-side \
               Project participants. Archiving is final closeout: it is refused as `409` with every blocker named \
               until the matter is closed, a committed recovery generation was cut after the close with no document \
               changed since, and every required handoff is acknowledged. Authorization: the caller's `persons.role` must be \
               `lawyer` or `admin`; anonymous, `client`, and non-lawyer `clerk` callers are rejected \
               — the same tier gate as the bare `PATCH`/`DELETE` matter path, not scoped to the \
               caller's own matters.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/TransitionProjectRequest" }
              } }
            },
            "responses": {
              "200": { "description": "The matter, in its new (or unchanged) lifecycle state", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Project" }
              } } },
              "400": { "description": "Malformed or unknown fields, an invalid effective time, an unrecognized `transition`, or a transition refused because the matter is archived", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No matter with that id", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "Routine closeout has an unsettled Legal Plan Claim, or archiving has outstanding blockers", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/projects/{id}/conversation": {
          "get": {
            "summary": "Read a matter's conversation",
            "description":
              "The matter conversation thread. A client sees the client-visible thread (internal \
               notes filtered out); the firm sees the full thread. Authorization: any authenticated \
               session; out-of-scope matter → 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The conversation", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/conversation/messages": {
          "post": {
            "summary": "Post a message to a matter's conversation",
            "description":
              "Posts one message to a matter's conversation — the REST mirror of the portal message \
               control, converging on the same command. `204 No Content` on success. This is a \
               client-writable door: any authenticated caller reaches the policy layer, and the \
               command enforces either-lens matter access (a non-participant is a non-disclosing \
               404). The caller's tier decides the side: a client's message is inbound, a lawyer's \
               is outbound, or an internal note when `internal` is set (a client's `internal` flag \
               is ignored).",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["body"],
                  "properties": {
                    "body": { "type": "string", "description": "The message body" },
                    "internal": {
                      "type": "boolean",
                      "description": "Lawyer lens only: post as an internal note rather than a client-visible message"
                    }
                  }
                }
              } }
            },
            "responses": {
              "204": { "description": "The message was posted" },
              "400": { "description": "The message body is empty", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such matter, or the caller does not participate in it", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The message could not be posted", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/ssh-keys": {
          "get": {
            "summary": "List SSH public keys",
            "description": "The caller's own live SSH public keys (ENG-1219), by fingerprint and label. With `person`, another Person's keys, only when the caller may revoke them (an Owner, or an Admin who may manage one of that Person's Firm memberships); otherwise 404. Scoped sessions are refused.",
            "parameters": [{ "name": "person", "in": "query", "required": false, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The keys", "content": { "application/json": { "schema": { "type": "object", "properties": { "keys": { "type": "array", "items": { "type": "object" } } } } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Scoped session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "Not the caller's to read" }, "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          },
          "post": {
            "summary": "Register an SSH public key",
            "description": "Registers one OpenSSH public key for the caller and reconciles it onto their Forgejo account. Only ed25519 and ECDSA (nistp256, nistp384, nistp521) are accepted; the body must decode to a key of the declared type; private key material is refused and never stored. A fingerprint is live on at most one Person. The caller must hold a Firm membership. The `sync` member reports the reconciliation (`synced`, `no_forgejo_account`, `not_configured`, or `failed`); a failed sync does not undo the registration. Scoped sessions are refused.",
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["public_key"], "properties": { "public_key": { "type": "string" }, "label": { "type": "string", "maxLength": 100 } } } } } },
            "responses": { "201": { "description": "The registered key and the sync outcome", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Not a Firm member, or a scoped session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "409": { "description": "The key is already registered", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "422": { "description": "A private key, an algorithm off the allowlist, a malformed key, or an invalid label", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/ssh-keys/sync": {
          "post": {
            "summary": "Reconcile the caller's Forgejo SSH keys",
            "description": "Reconciles the caller's Forgejo account with their registered keys now, for example after their first Forgejo sign-in. Adds missing keys, removes keys Navigator manages but no longer holds, and reports unmanaged keys as drift without removing them. Scoped sessions are refused.",
            "responses": { "200": { "description": "The sync outcome", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Scoped session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/ssh-keys/{id}": {
          "delete": {
            "summary": "Revoke an SSH public key",
            "description": "Revokes a key and reconciles its owner's Forgejo account, removing it there. The key's owner may revoke it; so may an Owner, or an Admin who may manage one of the owner's Firm memberships. Anyone else gets 404. Scoped sessions are refused.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The revoked key and the sync outcome", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Scoped session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such live key, or not the caller's to revoke", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/handoffs": {
          "get": {
            "summary": "Preview the legal files in a handoff",
            "description": "Reports the bundle path, revision, checksum, matter folder, visibility, and Work Product flag for each file the recipient's current Project access admits. This reads inventory metadata and creates no handoff. Authorization: lawyer tier and Project participation.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "recipient_person_id", "in": "query", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": { "200": { "description": "The selected files and recipient lens", "content": { "application/json": { "schema": { "type": "object" } } } }, "404": { "description": "No such Project or the caller does not participate" }, "422": { "description": "The recipient does not participate in the Project" } }
          },
          "post": {
            "summary": "Prepare a legal-files-only handoff",
            "description": "Records an immutable manifest of the current revision of every live legal document the recipient's own matter lens admits, after reading and verifying every byte from Navigator storage (the active copy, or the verified archived copy). Source and history, Notation internals, deleted chains, and recovery metadata never ship. A missing or damaged file fails the handoff. `required` marks a handoff whose acknowledgment closing the Project waits for. Authorization: lawyer tier and Project participation; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["recipient_person_id"], "properties": { "recipient_person_id": { "type": "string", "format": "uuid" }, "required": { "type": "boolean" } } } } } },
            "responses": { "201": { "description": "The handoff and its manifest", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project or the caller does not participate" }, "409": { "description": "A file is missing or damaged, or the Project has no Firm", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "413": { "description": "The handoff exceeds its file or byte ceiling" }, "422": { "description": "The recipient does not participate in the Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/handoffs/{handoff_id}": {
          "get": {
            "summary": "Read a handoff's manifest",
            "description": "The immutable manifest: each file's entry name, revision id, size, and SHA-256. Authorization: a lawyer on the matter or the handoff's recipient; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "handoff_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The handoff and its manifest", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "404": { "description": "No such handoff or not the caller's" }, "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/handoffs/{handoff_id}/acknowledge": {
          "post": {
            "summary": "Acknowledge a handoff",
            "description": "The recipient confirms receipt of exactly the manifest whose SHA-256 they send. A retry with the same digest returns the original acknowledgment; a different digest is refused. Archiving the Project waits for every required handoff's acknowledgment. Authorization: the handoff's recipient; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "handoff_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["manifest_sha256"], "properties": { "manifest_sha256": { "type": "string", "pattern": "^[0-9a-f]{64}$" } } } } } },
            "responses": { "200": { "description": "The acknowledgment", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "404": { "description": "No such handoff or not the caller's" }, "409": { "description": "The digest is not this handoff's manifest", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/handoffs/{handoff_id}/bundle": {
          "get": {
            "summary": "Download a handoff bundle",
            "description": "A ZIP of MANIFEST.json and every manifest file, rebuilt and re-verified against the manifest on each download; the manifest digest is in X-Manifest-SHA256. Authorization: a lawyer on the matter or the handoff's recipient; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "handoff_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The bundle", "content": { "application/zip": { "schema": { "type": "string", "format": "binary" } } } }, "401": { "description": "Authenticated session required" }, "404": { "description": "No such handoff or not the caller's" }, "409": { "description": "A file is now missing or damaged", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/source-imports": {
          "post": {
            "summary": "Import a headless Project source archive",
            "description": "Validates a raw application/zip headless source archive with the shared bounded rules (canonical ASCII paths, no links or special entries, size and inflation ceilings, headless roots only, UTF-8 text only, no credentials) and records a durable import bound to the tree digest. The SourceImport schedule creates or adopts the Firm's Forgejo repository and writes the tree as its first commit; an existing repository with other source is never replaced. An invalid archive changes nothing. Requires NAVIGATOR_FORGEJO_ROOT_URL; otherwise 503 forgejo_not_configured. Authorization: lawyer tier and Project participation; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "operation_key", "in": "query", "required": true, "schema": { "type": "string", "minLength": 1, "maxLength": 200 } }],
            "requestBody": { "required": true, "content": { "application/zip": { "schema": { "type": "string", "format": "binary" } } } },
            "responses": { "202": { "description": "The pending or existing import", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project or the caller does not participate" }, "409": { "description": "Forgejo not selected, another import pending, source already initialized, or key conflict", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "413": { "description": "Archive exceeds the upload ceiling" }, "422": { "description": "The archive breaks a headless source rule", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/source-imports/{import_id}": {
          "get": {
            "summary": "Read a source import's state",
            "description": "Pending, committed (with its repository URL and commit), or refused, with the recorded reason. Authorization: lawyer tier and Project participation; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "import_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The import", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such import or out of scope" }, "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/archive-receipts": {
          "post": {
            "summary": "Request a paired archive capture for a fleet rollout",
            "description": "Records a durable request for a paired Navigator and Forgejo Iceberg capture before (pre) or after (post) a fleet rollout of this deployment, and returns the pending, capturing, or verified Archive Receipt. The archive worker captures, independently verifies, and records the immutable receipt. Repeating the request under the same rollout_id and phase returns the same attempt; after a failed attempt it opens the next. A rollout ID is bound to the release it was first requested for. Authorization: admin tier.",
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["release", "rollout_id", "phase"], "properties": { "release": { "type": "string", "pattern": "^[0-9]{1,4}\\.[0-9]{1,4}\\.[0-9]{1,4}(-rc\\.[0-9]{1,4})?$" }, "rollout_id": { "type": "string", "pattern": "^[a-z0-9][a-z0-9._-]{2,95}$" }, "phase": { "type": "string", "enum": ["pre", "post"] } } } } } },
            "responses": { "202": { "description": "The pending, open, or verified receipt", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Admin tier required" }, "409": { "description": "The rollout ID names a different release", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "422": { "description": "Malformed release or rollout ID", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "503": { "description": "PostgreSQL or the deployment environment is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/archive-receipts/{rollout_id}/{phase}": {
          "get": {
            "summary": "Read a rollout's Archive Receipt",
            "description": "The latest attempt for the rollout and phase: environment, release, state, and, once verified, the generation ID, sealed inventory SHA-256, both database cutoffs, verification time and scope, and aggregate object, table, and row counts. Inventories, storage paths, and table names are never returned. Authorization: admin tier.",
            "parameters": [{ "name": "rollout_id", "in": "path", "required": true, "schema": { "type": "string" } }, { "name": "phase", "in": "path", "required": true, "schema": { "type": "string", "enum": ["pre", "post"] } }],
            "responses": { "200": { "description": "The receipt", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Admin tier required" }, "404": { "description": "No receipt for this rollout and phase" }, "503": { "description": "PostgreSQL is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/recovery-archives": {
          "get": {
            "summary": "List a Project's recovery archive generations",
            "description": "Every Project Recovery Archive generation of the Project, newest first, with its state, cutoff, manifest digest, attempts, and last recorded error. Authorization: admin tier and the Firm's recovery-archive capability on the Project's Firm; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Generations", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Admin tier required" }, "404": { "description": "No such Project or outside the caller's Firm" }, "503": { "description": "The PostgreSQL archive store is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          },
          "post": {
            "summary": "Request a Project recovery archive generation",
            "description": "Records a durable request to archive the Project's complete recoverable record into the private archived-projects lane and returns the pending generation. The ProjectRecovery schedule copies, verifies, and commits it. The same operation_key returns the same generation. A Project with a repository must supply its verified Git bundle receipt. Authorization: admin tier and the Firm's recovery-archive capability on the Project's Firm; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["operation_key"], "properties": { "operation_key": { "type": "string", "minLength": 1, "maxLength": 200 }, "source_backup": { "type": "object", "required": ["format", "object", "generation", "size_bytes", "sha256", "head", "refs"], "properties": { "format": { "type": "integer" }, "object": { "type": "string" }, "generation": { "type": "integer" }, "size_bytes": { "type": "integer" }, "sha256": { "type": "string", "pattern": "^[0-9a-f]{64}$" }, "head": { "type": "string" }, "refs": { "type": "string" } } } } } } } },
            "responses": { "202": { "description": "The pending or existing generation", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Admin tier required" }, "404": { "description": "No such Project or outside the caller's Firm" }, "409": { "description": "The operation key names a different request", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "422": { "description": "Malformed key, or a missing or malformed source backup receipt", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "503": { "description": "PostgreSQL or the archived-projects lane is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/recovery-archives/{generation_id}/verify": {
          "post": {
            "summary": "Re-verify a committed recovery archive generation",
            "description": "Re-reads every archived object of a committed generation and compares its size and SHA-256 with the manifest. Writes nothing. Authorization: admin tier and the Firm's recovery-archive capability on the Project's Firm; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "generation_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Verified item count and failing paths", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Admin tier required" }, "404": { "description": "No such generation or outside the caller's Firm" }, "409": { "description": "The generation is not committed or its manifest does not match", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "503": { "description": "PostgreSQL or the archived-projects lane is unavailable", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/costs": {
          "get": {
            "summary": "List receipt-backed Project costs",
            "description": "Returns costs scoped to a participating Project. Client reads include only costs whose live receipt Document is currently client-visible; totals separate estimated from confirmed amounts by currency.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Visible costs and status-separated totals", "content": { "application/json": { "schema": { "type": "object" } } } }, "404": { "description": "No such Project or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          },
          "post": {
            "summary": "Record a receipt-backed Project cost",
            "description": "Creates one Project cost and an immutable creation audit event. The receipt must be a live Document on the same Project; internal receipts are allowed for lawyers, but clients see the cost only while the receipt is client-visible. Replaying the same idempotency_key and content returns the original row; changed content conflicts. Authorization: lawyer tier and Project participation.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["occurred_on", "payee", "description", "amount_cents", "currency", "amount_status", "receipt_document_id", "idempotency_key", "source_reference"], "properties": { "occurred_on": { "type": "string", "format": "date" }, "payee": { "type": "string" }, "description": { "type": "string" }, "amount_cents": { "type": "integer", "minimum": 1 }, "currency": { "type": "string", "pattern": "^[A-Z]{3}$" }, "amount_status": { "type": "string", "enum": ["estimated", "confirmed"] }, "receipt_document_id": { "type": "string", "format": "uuid" }, "idempotency_key": { "type": "string" }, "source_reference": { "type": "string", "description": "Canonical Mercury transaction reference (mercury::<transaction-id>)" } } } } } },
            "responses": { "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project or the caller does not participate" }, "201": { "description": "Stored cost", "content": { "application/json": { "schema": { "type": "object" } } } }, "409": { "description": "Idempotency conflict, receipt already recorded, or source transaction already recorded", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "422": { "description": "Invalid cost or receipt", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/costs/from-receipt": {
          "post": {
            "summary": "Review or post a Project Cost from a filed Receipt Document",
            "description": "Previews receipt details and pending or posted Mercury candidates when preview is true. Posting uses the receipt source or the selected matching transaction. A receipt without a match creates an estimated cost. Accepting a match later confirms the same cost. Requires lawyer tier and firm-side Project participation.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["receipt_document_id", "occurred_on"], "properties": { "receipt_document_id": { "type": "string", "format": "uuid" }, "occurred_on": { "type": "string", "format": "date" }, "preview": { "type": "boolean", "default": false }, "transaction_id": { "type": "string", "format": "uuid" } }, "additionalProperties": false } } } },
            "responses": {
              "200": { "description": "Receipt review, existing cost, or confirmed match", "content": { "application/json": { "schema": { "type": "object" } } } },
              "201": { "description": "New unbilled cost", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "Authenticated session required" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "No such Project or no firm-side participation" },
              "409": { "description": "Source or receipt conflict, or a Mercury candidate needs selection" },
              "422": { "description": "Invalid charge date, receipt, or Mercury transaction ID" },
              "503": { "description": "PostgreSQL is unavailable" }
            }
          }
        },
        "/app/api/projects/{id}/costs/{cost_id}/confirm": {
          "post": { "summary": "Confirm an estimated Project cost", "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "cost_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }], "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["amount_cents"], "properties": { "amount_cents": { "type": "integer", "minimum": 1 } } } } } }, "responses": { "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such cost or the caller does not participate" }, "200": { "description": "Confirmed cost; audit event appended", "content": { "application/json": { "schema": { "type": "object" } } } } } }
        },
        "/app/api/projects/{id}/costs/audit": {
          "get": { "summary": "Audit issued invoice lines against Project Costs", "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }], "responses": { "200": { "description": "Unbilled costs matching issued lines and unmatched expense lines", "content": { "application/json": { "schema": { "type": "object" } } } }, "404": { "description": "No such Project or the caller does not participate" } } }
        },
        "/app/api/projects/{id}/costs/{cost_id}/invoice": {
          "post": { "summary": "Link an issued Matter Invoice", "description": "Links a cost to an issued invoice on the same Project. For an earlier invoice, include the matched one-based line number and the lawyer’s reason.", "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "cost_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }], "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["matter_invoice_id"], "properties": { "matter_invoice_id": { "type": "string", "format": "uuid" }, "line": { "type": "integer", "minimum": 1 }, "reason": { "type": "string", "minLength": 1, "maxLength": 1000 } } } } } }, "responses": { "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such cost or the caller does not participate" }, "200": { "description": "Cost linked; audit event appended", "content": { "application/json": { "schema": { "type": "object" } } } } } }
        },
        "/app/api/projects/{id}/costs/{cost_id}/resolve": {
          "post": { "summary": "Resolve an unbilled Project cost", "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "cost_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }], "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["reason"], "properties": { "reason": { "type": "string" } } } } } }, "responses": { "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such cost or the caller does not participate" }, "200": { "description": "Cost resolved; reason is recorded in its audit event", "content": { "application/json": { "schema": { "type": "object" } } } } } }
        },
        "/app/api/projects/{id}/costs/{cost_id}/delete": {
          "post": { "summary": "Delete an unbilled or resolved Project cost", "description": "Marks the cost deleted with an audit event holding its whole state; every read leaves it out and its receipt can record an expense again. A cost drawn into a billing batch or invoiced is refused.", "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "cost_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }], "responses": { "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such cost, already deleted, or the caller does not participate" }, "422": { "description": "The cost is reserved or invoiced" }, "200": { "description": "Cost deleted; audit event appended", "content": { "application/json": { "schema": { "type": "object" } } } } } }
        },
        "/app/api/projects/{id}/receipts/{document_id}/details": {
          "post": { "summary": "Save what a receipt says", "description": "Stores the amount, payee, category and description read off a receipt that no expense names yet, so its row reads at a glance and Record expense opens filled. A document in Costs becomes a receipt. Records no expense.", "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "document_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }], "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["amount_cents", "payee", "category"], "properties": { "amount_cents": { "type": "integer", "minimum": 1 }, "currency": { "type": "string" }, "payee": { "type": "string" }, "category": { "type": "string" }, "description": { "type": "string" } } } } } }, "responses": { "200": { "description": "Details saved on the receipt", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such matter, or the caller does not participate" }, "409": { "description": "An expense already names the receipt" }, "422": { "description": "Not a receipt or a document in Costs, or invalid details" } } }
        },
        "/app/api/projects/{id}/costs/{cost_id}/events": {
          "get": { "summary": "Read a Project cost's audit history", "description": "Lawyer-only immutable before/after history.", "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "cost_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }], "responses": { "200": { "description": "Audit events, oldest first", "content": { "application/json": { "schema": { "type": "object" } } } }, "404": { "description": "No such cost or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } } }
        },
        "/app/api/projects/{id}/invoices": {
          "post": {
            "summary": "Draft the matter's invoice in Stripe from unbilled work",
            "description": "Composes the matter's unbilled billable time entries at their snapshotted rates and its unbilled confirmed Project costs into one unsent Stripe draft, or the remaining agreed flat fee as one line covering the entries. The draft collects into the matter's state IOLTA, else the Firm's Nevada IOLTA where permitted; earned money then moves from trust to Operating. By exception, any firm lawyer on the matter may send `operating_reason` to collect earned work into Operating, recorded as an approval; a flat fee the agreement does not make earned never collects into Operating. An explicit advance deposit creates one unearned line in the matter’s state IOLTA and consumes no work. Each billing batch reserves its work before any Stripe call and keys every Stripe write `{batch}/{step}`; a retry within 23 hours resumes the same draft, pinned to its destination. The draft becomes a Matter Invoice and its work moves to invoiced under it. The draft is never sent. Authorization: lawyer tier and a participation row; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": false, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "properties": { "preview_digest": { "type": "string" }, "through": { "type": "string", "format": "date" }, "operating_reason": { "type": "string" }, "hold_costs": { "type": "array", "items": { "type": "string", "format": "uuid" }, "description": "Unbilled expenses left off this invoice; they stay unbilled for the next one" },
              "advance": { "type":"object","required":["request_id","amount_cents","description","stripe_account_id"],
                "properties":{"request_id":{"type":"string","format":"uuid"},"amount_cents":{"type":"integer","minimum":1},
                  "description":{"type":"string"},"stripe_account_id":{"type":"string"}} }
            } } } } },
            "responses": { "200": { "description": "The Stripe draft, its Matter Invoice, its destination, and the work consumed", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project, or the caller does not participate" }, "409": { "description": "Nothing is unbilled, the compose changed since review, or a pending draft needs reconciliation" }, "422": { "description": "No trust route and no Operating approval, unearned fees sent to Operating, no client to bill, or an unbilled cost in another currency" }, "502": { "description": "Stripe refused; the work stays reserved for retry" }, "503": { "description": "PostgreSQL or the Firm's Stripe credential is unavailable" } }
          },
          "get": {
            "summary": "List a matter's invoices",
            "description": "Every Matter Invoice on the Project, newest first, with its source, status, destination, and amount paid. Replacement invoices include the carried payments and review state. Authorization: lawyer tier and firm-side participation; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The matter's invoices", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project or invoice, or the caller has no firm-side participation" }, "503": { "description": "The invoice ledger is unavailable" } }
          }
        },
        "/app/api/projects/{id}/invoices/drafts": {
          "post": {
            "summary": "Compose a draft Stripe invoice",
            "description": "Creates one unsent Stripe draft from lines, each optionally discounted or written off to $0 with a reason, an invoice discount, a credit backed by an unused recorded payment or a cleared trust transfer, and a Stripe promotion code. A replacement carries the original applied payments and requires approval before sending. The balance may be $0 but never below. The client DRI is billed and their Stripe Customer is reused. Unless `account` says otherwise, the draft collects into the matter's state IOLTA. `account: operating` is the exception for earned work, never for an `advance`, and records an approval by the firm lawyer, with `operating_reason` or a default reason, as an audit record. Replaying `request_id` returns the first draft, pinned to its destination. Nothing is sent.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["request_id", "lines"], "properties": { "request_id": { "type": "string", "format": "uuid" }, "lines": { "type": "array", "minItems": 1, "maxItems": 100, "items": { "type": "object", "additionalProperties": false, "required": ["description", "unit_amount_cents"], "properties": { "description": { "type": "string" }, "quantity": { "type": "integer", "minimum": 1, "default": 1 }, "unit_amount_cents": { "type": "integer", "minimum": 1 }, "discount": { "type": "object", "additionalProperties": false, "required": ["reason"], "properties": { "percent_bps": { "type": "integer", "minimum": 1, "maximum": 10000 }, "amount_cents": { "type": "integer", "minimum": 1 }, "reason": { "type": "string" } } } } } }, "terms": { "type": "string", "enum": ["on_receipt", "net_15", "net_30"], "default": "on_receipt" }, "due_on": { "type": "string", "format": "date" }, "memo": { "type": "string" }, "discount": { "type": "object", "additionalProperties": false, "required": ["reason"], "properties": { "percent_bps": { "type": "integer", "minimum": 1, "maximum": 10000 }, "amount_cents": { "type": "integer", "minimum": 1 }, "reason": { "type": "string" } } }, "coupon": { "type": "string" }, "credit": { "type": "object", "additionalProperties": false, "required": ["amount_cents", "reason"], "oneOf": [{ "required": ["payment_id"] }, { "required": ["transfer_entry_id"] }], "properties": { "payment_id": { "type": "string", "format": "uuid" }, "transfer_entry_id": { "type": "string", "format": "uuid" }, "amount_cents": { "type": "integer", "minimum": 1 }, "reason": { "type": "string" } } }, "replaces_invoice_id": { "type": "string", "format": "uuid" }, "advance": { "type": "boolean", "default": false }, "account": { "type": "string", "enum": ["trust", "operating"], "description": "Defaults to trust" }, "operating_reason": { "type": "string" }, "allow_card": { "type": "boolean", "description": "Let the client also pay by card. Only with account operating; otherwise the invoice is paid by ACH only" } } } } } },
            "responses": { "201": { "description": "The draft Matter Invoice and its Stripe lines", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project or invoice, or the caller has no firm-side participation" }, "409": { "description": "The request id names other terms, or the trust account changed since the draft was frozen" }, "422": { "description": "Invalid lines, discount, credit, or terms; no trust route and no Operating approval; unearned money sent to Operating; or no client to bill" }, "502": { "description": "Stripe refused; a retry with the same request id resumes the draft" }, "503": { "description": "The invoice ledger or the Firm's Stripe credential is unavailable" } }
          }
        },
        "/app/api/projects/{id}/invoices/stripe-records": {
          "post": {
            "summary": "Register an issued Stripe invoice",
            "description": "Reads the issued invoice on the selected Firm Stripe account and binds it to the participating lawyer's matter. The Stripe account and invoice id identify one ledger entry.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["external_id", "operating"], "properties": { "external_id": { "type": "string" }, "operating": { "type": "boolean" } } } } } },
            "responses": { "201": { "description": "The verified Matter Invoice" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "Matter not available to the caller" }, "409": { "description": "Invoice is already linked to another matter or account" }, "422": { "description": "Invoice has not been issued" }, "502": { "description": "Stripe refused the lookup" } }
          }
        },
        "/app/api/projects/{id}/invoices/{invoice_id}/pdf": {
          "post": {
            "summary": "Attach a PDF to an issued non-Stripe invoice",
            "description": "A firm-side participant confirms the invoice number, total, and currency printed on a client-shared invoice Document revision on this Project.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "invoice_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["document_id", "invoice_number", "amount_cents", "currency"], "properties": { "document_id": { "type": "string", "format": "uuid" }, "invoice_number": { "type": "string" }, "amount_cents": { "type": "integer" }, "currency": { "type": "string" } } } } } },
            "responses": { "200": { "description": "The linked Matter Invoice" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "Matter or invoice is unavailable to the caller" }, "409": { "description": "The Document is linked to another invoice" }, "422": { "description": "Invoice details or Document classification do not match" } }
          }
        },
        "/app/api/projects/{id}/invoices/records": {
          "post": {
            "summary": "Record an invoice collected outside Stripe",
            "description": "Records a Matter Invoice paid or issued in person, by check, by wire, or otherwise. Replaying the same source and external id with the same amount returns the first row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["source", "external_id", "amount_cents", "status"], "properties": { "source": { "type": "string", "enum": ["in_person", "check", "wire", "other", "stripe"] }, "external_id": { "type": "string" }, "amount_cents": { "type": "integer" }, "currency": { "type": "string", "default": "USD" }, "status": { "type": "string", "enum": ["draft", "sent", "paid", "void", "uncollectible"] }, "reference": { "type": "string" }, "issued_on": { "type": "string", "format": "date" }, "due_on": { "type": "string", "format": "date" }, "payer": { "type": "string" }, "memo": { "type": "string" }, "client_visible": { "type": "boolean" }, "receipt_document_id": { "type": "string", "format": "uuid" } } } } } },
            "responses": { "201": { "description": "The recorded Matter Invoice", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project or invoice, or the caller has no firm-side participation" }, "409": { "description": "That external id is recorded with other details" }, "422": { "description": "Invalid record" } }
          }
        },
        "/app/api/projects/{id}/invoices/{invoice_id}/replacement": {
          "post": {
            "summary": "Approve a reviewed Stripe invoice replacement",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "invoice_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["original_inactive"], "properties": { "original_inactive": { "type": "boolean", "const": true } } } } } },
            "responses": { "200": { "description": "Approved replacement draft" }, "401": { "description": "Authenticated session required" }, "403": { "description": "The responsible lawyer must approve" }, "404": { "description": "No replacement draft on this Project" }, "422": { "description": "Confirm collection status and review current payments" } }
          }
        },
        "/app/api/projects/{id}/invoices/{invoice_id}/send": {
          "post": {
            "summary": "Send a reviewed draft",
            "description": "Finalizes the Stripe draft and sends it with the Firm's Stripe payment methods and reminders. A zero-balance invoice is finalized as a paid record. Sending rechecks any cleared trust credit and the approved replacement amount. Repeating a successful send returns the recorded result.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "invoice_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The sent or paid Matter Invoice", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project or invoice, or the caller has no firm-side participation" }, "409": { "description": "The trust account changed since the draft was frozen" }, "422": { "description": "Not a Stripe draft, an unapproved replacement, or a trust credit without current clearance" }, "502": { "description": "Stripe refused or finalized a different replacement balance" } }
          }
        },
        "/app/api/projects/{id}/invoices/{invoice_id}/payments": {
          "get": {
            "summary": "List recorded invoice payments",
            "description": "Returns payment UUIDs on the scoped matter invoice.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "invoice_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Recorded payment receipts", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } }, "404": { "description": "No invoice visible on this Project" } }
          },
          "post": {
            "summary": "Record a payment received outside Stripe",
            "description": "Records a full or partial payment with its reason. The invoice is paid once payments cover it.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "invoice_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["amount_cents", "received_on", "source", "reason"], "properties": { "amount_cents": { "type": "integer", "minimum": 1 }, "received_on": { "type": "string", "format": "date" }, "source": { "type": "string", "enum": ["in_person", "check", "wire", "other"] }, "external_id": { "type": "string" }, "payer": { "type": "string" }, "reason": { "type": "string" } } } } } },
            "responses": { "201": { "description": "The invoice and the recorded payment", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project or invoice, or the caller has no firm-side participation" }, "409": { "description": "That payment is recorded with another amount" }, "422": { "description": "Invalid payment, or a void or uncreated invoice" } }
          }
        },
        "/app/api/projects/{id}/invoices/{invoice_id}": {
          "get": { "summary": "Read one matter invoice with its lines", "description": "The Matter Invoice with the line items it was composed with and its promotion code. An invoice recorded outside Stripe has no lines.", "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "invoice_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }], "responses": { "200": { "description": "The Matter Invoice and its `line_items`", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project or invoice, or the caller has no firm-side participation" } } }
        },
        "/app/api/projects/{id}/invoices/{invoice_id}/update": {
          "post": {
            "summary": "Edit an unsent Stripe draft",
            "description": "Changes the draft's due date, memo, or lines in Stripe first, then on the matter invoice. The invoice keeps its id, status, and destination, and nothing is sent. An absent field keeps what the draft has; an empty `memo` clears it; `lines` replace every line. Lines that carry approved time or expenses, a credit, a replacement, or an Operating approval are refused: delete the draft and create it again.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "invoice_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "properties": { "terms": { "type": "string", "enum": ["on_receipt", "net_15", "net_30"] }, "due_on": { "type": "string", "format": "date" }, "memo": { "type": "string", "maxLength": 1000 }, "lines": { "type": "array", "minItems": 1, "maxItems": 100, "items": { "type": "object" } }, "discount": { "type": "object" } } } } } },
            "responses": { "200": { "description": "The edited draft and its `line_items`", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project or invoice, or the caller has no firm-side participation" }, "422": { "description": "Nothing to change, invalid terms or lines, lines that cannot be replaced, or an invoice that is sent, paid, closed, or finalized in Stripe" }, "502": { "description": "Stripe refused" } }
          }
        },
        "/app/api/projects/{id}/invoices/{invoice_id}/delete-draft": {
          "post": { "summary": "Delete a Stripe draft that was never sent", "description": "Deletes the draft in Stripe (one Stripe already deleted closes the same way), voids the matter invoice with the reason, and returns its time entries and expenses to unbilled with a released audit event. A draft Stripe has finalized is refused: void it instead.", "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "invoice_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }], "responses": { "200": { "description": "Draft deleted; the invoice is void and its work unbilled", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such invoice, or the caller does not participate" }, "422": { "description": "The invoice was sent, finalized in Stripe, or has a payment" } } }
        },
        "/app/api/projects/{id}/invoices/{invoice_id}/{verb}": {
          "post": {
            "summary": "Void an invoice or mark it uncollectible",
            "description": "`verb` is `void` or `uncollectible`. A Stripe invoice must be sent and is closed in Stripe first. The reason is kept on the invoice.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "invoice_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "verb", "in": "path", "required": true, "schema": { "type": "string", "enum": ["void", "uncollectible"] } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["reason"], "properties": { "reason": { "type": "string" } } } } } },
            "responses": { "200": { "description": "The closed Matter Invoice", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project or invoice, or the caller has no firm-side participation" }, "422": { "description": "No reason, or an invoice that cannot close from its status" }, "502": { "description": "Stripe refused" } }
          }
        },
        "/app/api/projects/{id}/tasks": {
          "get": {
            "summary": "List a matter's tasks",
            "description": "Returns the Project's tasks with their workflow state and assignee, for the dashboard's Tasks tab. Authorization: lawyer tier and a participation row; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Open work by due date, followed by completed work. Deleted tasks are omitted.", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          },
          "post": {
            "summary": "Create a task",
            "description": "Creates one Project task in `todo` and appends an immutable creation audit event. The assignee, when given, must participate in the same Project; due_on is a calendar date. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["title"], "properties": { "title": { "type": "string" }, "body": { "type": "string" }, "assignee_id": { "type": "string", "format": "uuid" }, "due_on": { "type": "string", "format": "date" }, "filing": { "$ref": "#/components/schemas/FilingRecord" }, "reminder_minutes": { "type": "array", "maxItems": 5, "items": { "type": "integer", "minimum": 0, "maximum": 40320 }, "description": "Reminders on the task’s Google Calendar event, in minutes before." } } } } } },
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "201": { "description": "The stored task", "content": { "application/json": { "schema": { "type": "object" } } } }, "422": { "description": "Invalid task or assignee is not a participant", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/tasks/{task_id}": {
          "get": {
            "summary": "Read one task",
            "description": "Returns the task with its `resolution` (done tasks) and `blocker` (open tasks), plus `history`, the immutable Task Events oldest first.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "task_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "Stored task", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No visible task on the requested Project" } }
          },
          "patch": {
            "summary": "Edit task details",
            "description": "Updates the supplied title, body or due date and records changes in the Task audit history. A blank body clears it.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "task_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "properties": { "title": { "type": "string" }, "body": { "type": "string" }, "due_on": { "type": "string", "format": "date" }, "filing": { "description": "null clears the filing record.", "oneOf": [{ "$ref": "#/components/schemas/FilingRecord" }, { "type": "null" }] }, "reminder_minutes": { "type": "array", "maxItems": 5, "items": { "type": "integer", "minimum": 0, "maximum": 40320 }, "description": "New reminders, in minutes before; an empty list removes them. A change a lawyer makes in Google Calendar comes back here." } } } } } },
            "responses": { "200": { "description": "Stored task", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No visible task on the requested Project" }, "422": { "description": "Invalid task details" } }
          },
          "delete": {
            "summary": "Delete a task",
            "description": "Removes the task from working views and retains the task and its audit history.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "task_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "204": { "description": "Task deleted" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No visible task on the requested Project" } }
          }
        },
        "/app/api/projects/{id}/tasks/{task_id}/assign": {
          "post": {
            "summary": "Assign or clear a task's assignee",
            "description": "Sets the assignee to a participant of the same Project, or clears it with null. Repeating the current assignee is a no-op. Every change appends an audit event. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "task_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["assignee_id"], "properties": { "assignee_id": { "type": "string", "format": "uuid", "nullable": true } } } } } },
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such task on this Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "200": { "description": "The updated task; audit event appended", "content": { "application/json": { "schema": { "type": "object" } } } }, "422": { "description": "The assignee is not a participant", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/tasks/{task_id}/transition": {
          "post": {
            "summary": "Transition a task's state",
            "description": "Moves a task one step through `todo` → `in_progress` → `done` and appends an audit event; Done is a transition, never a delete. Reaching `done` may record a Resolution and clears the blocker note. An invalid transition or Resolution is refused and nothing changes. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "task_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["state"], "properties": { "state": { "type": "string", "enum": ["todo", "in_progress", "done"] }, "resolution": { "type": "object", "description": "Only with state done: why the Task is done, saved with the state change in one audited write.", "additionalProperties": false, "required": ["outcome", "explanation"], "properties": { "outcome": { "type": "string", "enum": ["completed", "already_done", "superseded", "no_action_needed"] }, "explanation": { "type": "string", "maxLength": 2000 }, "evidence": { "type": "array", "maxItems": 20, "description": "Records on the same Project; any other record is refused with 403.", "items": { "type": "object", "additionalProperties": false, "required": ["kind", "id"], "properties": { "kind": { "type": "string", "enum": ["document", "notation", "deadline", "communication"] }, "id": { "type": "string", "format": "uuid" } } } } } } } } } } },
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such task on this Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "200": { "description": "The updated task; audit event appended", "content": { "application/json": { "schema": { "type": "object" } } } }, "422": { "description": "The transition is not valid from the current state", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/tasks/{task_id}/resolution": {
          "post": {
            "summary": "Correct a done task's Resolution",
            "description": "Replaces the Resolution of a done task and appends a `resolution_recorded` Task Event that keeps the one it replaced. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "task_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["outcome", "explanation"], "properties": { "outcome": { "type": "string", "enum": ["completed", "already_done", "superseded", "no_action_needed"] }, "explanation": { "type": "string", "maxLength": 2000 }, "evidence": { "type": "array", "maxItems": 20, "description": "Records on the same Project; any other record is refused with 403.", "items": { "type": "object", "additionalProperties": false, "required": ["kind", "id"], "properties": { "kind": { "type": "string", "enum": ["document", "notation", "deadline", "communication"] }, "id": { "type": "string", "format": "uuid" } } } } } } } } },
            "responses": { "200": { "description": "The updated task", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "404": { "description": "No such task on this Project, or the caller does not participate" }, "403": { "description": "Lawyer tier required, or evidence is not on this Project" }, "422": { "description": "The task is open, or the Resolution is invalid" } }
          }
        },
        "/app/api/projects/{id}/tasks/{task_id}/blocker": {
          "post": {
            "summary": "Record or clear an open task's blocker",
            "description": "Saves what still blocks an open task and the next action, or clears it with null. The state and due date are unchanged; a `blocker_noted` Task Event keeps the prior note. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "task_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["blocker"], "properties": { "blocker": { "type": "object", "nullable": true, "additionalProperties": false, "required": ["note"], "properties": { "note": { "type": "string", "maxLength": 1000 }, "next_action": { "type": "string", "maxLength": 500, "nullable": true } } } } } } } },
            "responses": { "200": { "description": "The updated task", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required" }, "404": { "description": "No such task on this Project, or the caller does not participate" }, "403": { "description": "Lawyer tier required" }, "422": { "description": "The task is done, or the note is invalid" } }
          }
        },
        "/app/api/projects/{id}/time-entry-proposals": {
          "get": {
            "summary": "List a matter's time for review",
            "description": "Time Entry Proposals and staged Jujutsu time awaiting review, discarded proposals, and approved Time Entries, oldest work first. A backfilled row was recorded after the day of the work. Authorization: lawyer tier and firm-side participation; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "status", "in": "query", "schema": { "type": "string", "enum": ["pending_review", "approved", "unbilled", "billed", "discarded"] } }],
            "responses": { "200": { "description": "The review list", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object", "properties": { "id": { "type": "string", "format": "uuid" }, "performed_on": { "type": "string", "format": "date" }, "minutes": { "type": "integer" }, "timekeeper_id": { "type": "string", "format": "uuid" }, "narrative": { "type": "string" }, "status": { "type": "string" }, "backfilled": { "type": "boolean" }, "source": { "type": "string" }, "source_id": { "type": "string", "format": "uuid" }, "entry_id": { "type": "string", "format": "uuid" } } } } } } }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project, proposal, or claim, or the caller has no firm-side participation" }, "503": { "description": "Time storage is unavailable" } }
          },
          "post": {
            "summary": "Record time for lawyer review",
            "description": "Records time. With `charge` (`bill` or `no_charge`) it is saved as a Time Entry at once, priced at the timekeeper's matter rate or `rate_cents`; without it, the time waits as a pending Time Entry Proposal. A past date is allowed and marks it backfilled. Replaying `request_id` returns the first row. The timekeeper, a Person UUID or email, defaults to the caller and must be firm-side on the Project. 0 minutes is allowed only for no-charge time.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "required": ["request_id", "performed_on", "minutes", "narrative"], "properties": { "request_id": { "type": "string", "format": "uuid" }, "performed_on": { "type": "string", "format": "date" }, "minutes": { "type": "integer", "minimum": 0, "maximum": 1440 }, "narrative": { "type": "string" }, "timekeeper": { "type": "string" }, "activity": { "type": "string" }, "charge": { "type": "string", "enum": ["bill", "no_charge"] }, "rate_cents": { "type": "integer", "minimum": 0 } } } } } },
            "responses": { "201": { "description": "The proposal, or the first one for a replayed request", "content": { "application/json": { "schema": { "type": "object", "properties": { "id": { "type": "string", "format": "uuid" }, "performed_on": { "type": "string", "format": "date" }, "minutes": { "type": "integer" }, "timekeeper_id": { "type": "string", "format": "uuid" }, "narrative": { "type": "string" }, "status": { "type": "string" }, "backfilled": { "type": "boolean" }, "source": { "type": "string" }, "source_id": { "type": "string", "format": "uuid" }, "entry_id": { "type": "string", "format": "uuid" } } } } } }, "409": { "description": "The request id was used for other time" }, "422": { "description": "Invalid minutes, narrative, or future date, or the timekeeper is not firm-side" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project, proposal, or claim, or the caller has no firm-side participation" }, "503": { "description": "Time storage is unavailable" } }
          }
        },
        "/app/api/projects/{id}/time-entry-proposals/backfill": {
          "post": {
            "summary": "Propose Time Entries from a matter's dated record",
            "description": "Proposes one pending entry per Communication, filed document, completed Deadline, and e-filing not yet proposed, with minutes from the published default table. A dry run writes nothing. Nothing is approved.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "properties": { "since": { "type": "string", "format": "date" }, "dry_run": { "type": "boolean", "default": false } } } } } },
            "responses": { "200": { "description": "The default minutes table and the proposals written or previewed", "content": { "application/json": { "schema": { "type": "object" } } } }, "422": { "description": "The caller is not firm-side on the Project" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project, proposal, or claim, or the caller has no firm-side participation" }, "503": { "description": "Time storage is unavailable" } }
          }
        },
        "/app/api/projects/{id}/time-entry-proposals/{proposal_id}": {
          "patch": {
            "summary": "Edit a pending Time Entry Proposal",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "proposal_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "properties": { "performed_on": { "type": "string", "format": "date" }, "minutes": { "type": "integer", "minimum": 1, "maximum": 1440 }, "narrative": { "type": "string" } } } } } },
            "responses": { "200": { "description": "The edited proposal", "content": { "application/json": { "schema": { "type": "object", "properties": { "id": { "type": "string", "format": "uuid" }, "performed_on": { "type": "string", "format": "date" }, "minutes": { "type": "integer" }, "timekeeper_id": { "type": "string", "format": "uuid" }, "narrative": { "type": "string" }, "status": { "type": "string" }, "backfilled": { "type": "boolean" }, "source": { "type": "string" }, "source_id": { "type": "string", "format": "uuid" }, "entry_id": { "type": "string", "format": "uuid" } } } } } }, "409": { "description": "The proposal is approved or discarded, or the id names staged Jujutsu time" }, "422": { "description": "Invalid minutes, narrative, or date" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project, proposal, or claim, or the caller has no firm-side participation" }, "503": { "description": "Time storage is unavailable" } }
          }
        },
        "/app/api/projects/{id}/time-entry-proposals/{proposal_id}/approve": {
          "post": {
            "summary": "Approve reviewed time as a Time Entry",
            "description": "Prices the proposal or staged Jujutsu time and creates its Time Entry in one transaction: billable at the resolved rate, no charge, or linked to a Legal Plan Claim. Approving an approved proposal returns it unchanged. Staged Jujutsu time needs a narrative and may lower its minutes.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "proposal_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "properties": { "decision": { "type": "string", "enum": ["bill", "no_charge", "plan_claim"], "default": "bill" }, "claim_id": { "type": "string", "format": "uuid" }, "narrative": { "type": "string" }, "minutes": { "type": "integer" } } } } } },
            "responses": { "200": { "description": "The approved row and its Time Entry", "content": { "application/json": { "schema": { "type": "object", "properties": { "id": { "type": "string", "format": "uuid" }, "performed_on": { "type": "string", "format": "date" }, "minutes": { "type": "integer" }, "timekeeper_id": { "type": "string", "format": "uuid" }, "narrative": { "type": "string" }, "status": { "type": "string" }, "backfilled": { "type": "boolean" }, "source": { "type": "string" }, "source_id": { "type": "string", "format": "uuid" }, "entry_id": { "type": "string", "format": "uuid" } } } } } }, "409": { "description": "The proposal was discarded" }, "422": { "description": "No rate, an unmatched claim, or minutes above the staged time" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project, proposal, or claim, or the caller has no firm-side participation" }, "503": { "description": "Time storage is unavailable" } }
          }
        },
        "/app/api/projects/{id}/time-entry-proposals/{proposal_id}/discard": {
          "post": {
            "summary": "Discard a pending proposal or deny staged time",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "proposal_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "properties": { "reason": { "type": "string" } } } } } },
            "responses": { "200": { "description": "The discarded row", "content": { "application/json": { "schema": { "type": "object", "properties": { "id": { "type": "string", "format": "uuid" }, "performed_on": { "type": "string", "format": "date" }, "minutes": { "type": "integer" }, "timekeeper_id": { "type": "string", "format": "uuid" }, "narrative": { "type": "string" }, "status": { "type": "string" }, "backfilled": { "type": "boolean" }, "source": { "type": "string" }, "source_id": { "type": "string", "format": "uuid" }, "entry_id": { "type": "string", "format": "uuid" } } } } } }, "409": { "description": "The proposal was approved" }, "401": { "description": "Authenticated session required" }, "403": { "description": "Lawyer tier required" }, "404": { "description": "No such Project, proposal, or claim, or the caller has no firm-side participation" }, "503": { "description": "Time storage is unavailable" } }
          }
        },
        "/app/api/projects/{id}/time-entries": {
          "get": {
            "x-mcp-tool": "list_time",
            "summary": "List a matter's time entries",
            "description": "Returns the Project's time entries with their billing status and the rate snapshotted at creation, newest work first, for the dashboard's Billing tab. Authorization: lawyer tier and a participation row; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The stored time entries, newest work first", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          },
          "post": {
            "x-mcp-tool": "record_time",
            "summary": "Log time by hand",
            "description": "Creates one manual time entry. The attorney must participate in the same Project. The hourly rate is never taken from the request: it is resolved from the attorney's fee structure for the performed date — a matter override over the firm default — and frozen onto the row; a billable entry with no rate is refused. Minutes are whole integers, at most one day. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["attorney_id", "performed_on", "minutes", "description", "billable"], "properties": { "attorney_id": { "type": "string", "format": "uuid" }, "performed_on": { "type": "string", "format": "date" }, "minutes": { "type": "integer" }, "description": { "type": "string" }, "billable": { "type": "boolean" } } } } } },
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "201": { "description": "The stored time entry, with its rate snapshot", "content": { "application/json": { "schema": { "type": "object" } } } }, "422": { "description": "Invalid entry, the attorney is not a participant, or no rate is set for a billable entry", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/time-entries/{entry_id}": {
          "patch": {
            "x-mcp-tool": "edit_time",
            "summary": "Edit a saved time entry",
            "description": "Changes an unbilled entry's date, minutes, or narrative, the same edit the time screen makes; only the fields sent change. Only the attorney who did the work, or an Owner or Admin, may edit it. Time drawn into a billing batch, invoiced or written off is refused. Its audit history keeps the earlier version. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "entry_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "additionalProperties": false, "properties": { "performed_on": { "type": "string", "format": "date" }, "minutes": { "type": "integer", "minimum": 0, "maximum": 1440 }, "description": { "type": "string" } } } } } },
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required, or the entry is another attorney's", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such entry on this Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "200": { "description": "The edited entry; audit event appended", "content": { "application/json": { "schema": { "type": "object" } } } }, "422": { "description": "Nothing changed, invalid minutes or narrative, or the entry is no longer unbilled", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/time-entries/{entry_id}/invoice": {
          "post": {
            "summary": "Mark a time entry invoiced",
            "description": "Marks one unbilled entry `invoiced` under the Matter Invoice that carries it, appending an audit event. Replaying the same call is a no-op; the same entry under a different invoice id is a conflict. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "entry_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["matter_invoice_id"], "properties": { "matter_invoice_id": { "type": "string", "format": "uuid" } } } } } },
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such entry on this Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "200": { "description": "The updated entry; audit event appended", "content": { "application/json": { "schema": { "type": "object" } } } }, "409": { "description": "The entry is already invoiced under a different Matter Invoice", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "422": { "description": "The entry is not unbilled", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/time-entries/{entry_id}/write-off": {
          "post": {
            "summary": "Write off a time entry",
            "description": "Resolves one unbilled entry as a deliberate write-off, retaining the reason and appending an audit event. The row is retained; a resolved entry never reopens. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "entry_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["reason"], "properties": { "reason": { "type": "string" } } } } } },
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such entry on this Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "200": { "description": "The updated entry; audit event appended", "content": { "application/json": { "schema": { "type": "object" } } } }, "422": { "description": "The entry is not unbilled", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/time-entries/{entry_id}/delete": {
          "post": {
            "summary": "Delete an unbilled time entry",
            "description": "Deletes time recorded by mistake before it is billed. The entry leaves every list, total and invoice; its audit history keeps the whole entry and who deleted it. Only the attorney who did the work, or an Owner or Admin, may delete it. Invoiced, written-off, batched or legal-plan-claim time is refused. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }, { "name": "entry_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required, or the entry is another attorney's", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such entry on this Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "200": { "description": "The entry was deleted", "content": { "application/json": { "schema": { "type": "object" } } } }, "422": { "description": "The entry is no longer unbilled, or belongs to a legal plan claim", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/timer": {
          "get": {
            "summary": "Read the caller's open timer on this matter",
            "description": "Returns the calling attorney's open Timer when it runs on this matter, with its started_at; the elapsed time is computed from started_at, so a closed tab loses nothing. A Timer running on another matter is not disclosed here. Authorization: lawyer tier and a participation row; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The open timer, or null when none runs on this matter", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          },
          "post": {
            "summary": "Start a timer",
            "description": "Starts the calling attorney's single firm-wide Timer on this matter; the durable row exists the moment this returns. An attorney may hold only one open Timer firm-wide — a second is a conflict. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "properties": { "note": { "type": "string", "nullable": true } } } } } },
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "201": { "description": "The open timer", "content": { "application/json": { "schema": { "type": "object" } } } }, "409": { "description": "The attorney already holds an open timer", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "422": { "description": "The attorney does not participate in this Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/timer/stop": {
          "post": {
            "summary": "Stop the caller's timer and capture a time entry",
            "description": "Stops the calling attorney's open Timer on this matter and captures its elapsed minutes as a time entry in one transaction. The rate is resolved from the attorney's fee structure for the date the Timer started and frozen onto the entry; minutes are computed by the store, never taken from the request. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["description", "billable"], "properties": { "description": { "type": "string" }, "billable": { "type": "boolean" } } } } } },
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No open timer on this matter, no such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "200": { "description": "The captured time entry, with its rate snapshot", "content": { "application/json": { "schema": { "type": "object" } } } }, "422": { "description": "Invalid capture, or no rate is set for a billable entry", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/timer/discard": {
          "post": {
            "summary": "Discard the caller's timer",
            "description": "Discards the calling attorney's open Timer on this matter without recording anything. Deliberate, owner-only, and transactional. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No open timer on this matter, no such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "204": { "description": "The timer was discarded; nothing was recorded" } }
          }
        },
        "/app/api/projects/{id}/flat-fee": {
          "get": {
            "summary": "Read the matter's agreed flat fee",
            "description": "Returns the Project's current agreed flat fee in cents, or null when none is set. Authorization: lawyer tier and a participation row; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The current fee in cents, or null", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          },
          "post": {
            "summary": "Set the matter's agreed flat fee",
            "description": "Sets the Project's current agreed flat fee in integer cents, replacing any prior figure. Captured invoices are unaffected. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["fee_cents"], "properties": { "fee_cents": { "type": "integer" } } } } } },
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "200": { "description": "The stored fee in cents", "content": { "application/json": { "schema": { "type": "object" } } } }, "422": { "description": "The fee is not valid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/attorney-rates": {
          "get": {
            "x-mcp-tool": "attorney_rate",
            "summary": "List an attorney's rates",
            "description": "Returns the selected timekeeper's authorized hourly-rate history and the rate governing today. The timekeeper defaults to the caller. Within a matter, both the caller and timekeeper must be on the Firm side.",
            "parameters": [{ "name": "person_id", "in": "query", "required": false, "schema": { "type": "string", "format": "uuid" } }, { "name": "project_id", "in": "query", "required": false, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The rate history", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          },
          "post": {
            "summary": "Record an attorney's hourly rate",
            "description": "Records an attorney's hourly rate in integer cents, either the firm default (project_id null) or a matter override. Rows are effective-dated and insert-only; a duplicate scope and effective date returns 409. Matter overrides require firm-side Project participation; firm defaults require Firm administration.",
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["hourly_rate_cents", "effective_on"], "properties": { "person_id": { "type": "string", "format": "uuid" }, "project_id": { "type": "string", "format": "uuid", "nullable": true }, "hourly_rate_cents": { "type": "integer" }, "effective_on": { "type": "string", "format": "date" } } } } } },
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such attorney or matter", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "201": { "description": "The stored rate", "content": { "application/json": { "schema": { "type": "object" } } } }, "409": { "description": "A rate already exists for this scope and effective date", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "422": { "description": "The rate is not valid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/contingency-terms": {
          "get": {
            "summary": "Read a matter's Contingency Terms",
            "description": "Returns the matter's dated Contingency Terms, oldest effective date first: each row's tiers of Case Stage and fee in basis points, whether costs come off before or after the fee, any hybrid hourly rate in cents, and the signed fee-agreement Notation. Firm work product. Authorization: lawyer tier and a firm-side participation row; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The term history", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller is not a firm-side participant", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          },
          "post": {
            "summary": "Record a matter's Contingency Term",
            "description": "Records a new dated Contingency Term. Rows are never edited or deleted; a change is a new effective_on, and resolution takes the latest row effective on or before the date asked. Tiers name stages from the matter Firm's vocabulary in its order; fees are basis points and amounts integer cents. The fee agreement must be a Notation on this matter. Authorization: lawyer tier and a firm-side participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["effective_on", "tiers", "costs_deducted", "fee_agreement_notation_id"], "properties": { "effective_on": { "type": "string", "format": "date" }, "tiers": { "type": "array", "items": { "type": "object", "required": ["stage_definition_id", "fee_bps"], "properties": { "stage_definition_id": { "type": "string", "format": "uuid" }, "fee_bps": { "type": "integer" } } } }, "costs_deducted": { "type": "string", "enum": ["before_fee", "after_fee"] }, "rate_cents_per_hour": { "type": "integer", "nullable": true }, "fee_agreement_notation_id": { "type": "string", "format": "uuid" } } } } } },
            "responses": { "201": { "description": "The recorded term", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller is not a firm-side participant", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "422": { "description": "The term is not valid, names a stage outside the Firm's vocabulary, or names a fee agreement on another matter", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/outcome-estimates": {
          "get": {
            "summary": "Read a matter's Outcome Estimates",
            "description": "Returns every Outcome Estimate on the matter, oldest first; the newest is the current estimate. Each names win_at_trial, settle and lose with a probability in basis points and a gross recovery in cents. Firm work product. Authorization: lawyer tier and a firm-side participation row; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The estimate history", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller is not a firm-side participant", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          },
          "post": {
            "summary": "Record a matter's Outcome Estimate",
            "description": "Records a new Outcome Estimate, which becomes the current one; earlier estimates are never edited. The three probabilities sum to 10000 basis points, recoveries are integer cents of at least 0, and lose recovers 0. Authorization: lawyer tier and a firm-side participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["expected_resolution_on", "outcomes"], "properties": { "expected_resolution_on": { "type": "string", "format": "date" }, "note": { "type": "string", "nullable": true }, "outcomes": { "type": "object", "required": ["win_at_trial", "settle", "lose"], "properties": { "win_at_trial": { "type": "object", "required": ["probability_bps", "gross_recovery_cents"], "properties": { "probability_bps": { "type": "integer" }, "gross_recovery_cents": { "type": "integer" } } }, "settle": { "type": "object", "required": ["probability_bps", "gross_recovery_cents"], "properties": { "probability_bps": { "type": "integer" }, "gross_recovery_cents": { "type": "integer" } } }, "lose": { "type": "object", "required": ["probability_bps", "gross_recovery_cents"], "properties": { "probability_bps": { "type": "integer" }, "gross_recovery_cents": { "type": "integer" } } } } } } } } } },
            "responses": { "201": { "description": "The recorded estimate", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller is not a firm-side participant", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "422": { "description": "The probabilities do not sum to 10000, a recovery is negative, or lose recovers more than 0", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/matter-outcome": {
          "get": {
            "summary": "Read a matter's Matter Outcome",
            "description": "Returns the matter's outcome chain, original first; the last row is the outcome and earlier rows are the corrections' audit trail. Firm work product. Authorization: lawyer tier and a firm-side participation row; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The outcome chain", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller is not a firm-side participant", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          },
          "post": {
            "summary": "Record or correct a matter's Matter Outcome",
            "description": "Records how the matter resolved and the fee and costs received, in integer cents. A matter has one outcome: a second record is refused, and a change is a correction, sent with a correction_reason, that supersedes the current row without editing it. Authorization: lawyer tier and a firm-side participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["outcome"], "properties": { "outcome": { "type": "object", "required": ["result", "resolved_on", "gross_recovery_cents", "fee_received_cents", "costs_recovered_cents"], "properties": { "result": { "type": "string", "enum": ["won", "settled", "lost", "dismissed"] }, "resolved_on": { "type": "string", "format": "date" }, "gross_recovery_cents": { "type": "integer" }, "fee_received_cents": { "type": "integer" }, "costs_recovered_cents": { "type": "integer" }, "iolta_allocation_id": { "type": "string", "nullable": true } } }, "correction_reason": { "type": "string", "nullable": true } } } } } },
            "responses": { "201": { "description": "The recorded outcome row", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller is not a firm-side participant", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "409": { "description": "The matter already has an outcome, or a correction names no outcome to correct", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "422": { "description": "An amount is negative, or the reason or allocation reference is not valid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/labels": {
          "get": {
            "summary": "Read the Firm label catalog and the Project's assignments",
            "description": "Returns active and retired labels with their stable key, name, category, and whether this Project carries them. Requires firm-side participation.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The Firm's labels", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "Project unavailable" } }
          },
          "post": {
            "summary": "Manage the Firm's labels or change the Project's assignments",
            "description": "Create a label with key, name and category. Retire or restore by key. Add or remove assignments atomically by keys. Catalog changes require Firm administration. All actions require firm-side participation.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "oneOf": [
              { "type": "object", "required": ["action", "key", "name", "category"], "properties": { "action": { "const": "create" }, "key": { "type": "string" }, "name": { "type": "string" }, "category": { "type": "string" } } },
              { "type": "object", "required": ["action", "key"], "properties": { "action": { "enum": ["retire", "restore"] }, "key": { "type": "string" } } },
              { "type": "object", "required": ["action", "keys"], "properties": { "action": { "enum": ["add", "remove"] }, "keys": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 100 } } }
            ] } } } },
            "responses": { "200": { "description": "The Firm's labels with the current assignments", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required. Catalog changes also require Firm administration.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "Project or label unavailable" }, "409": { "description": "The key belongs to a different label" }, "422": { "description": "Invalid key, name, category, or batch size" } }
          }
        },
        "/app/api/projects/{id}/stages": {
          "get": {
            "summary": "Read a matter's stage",
            "description": "Returns the Firm's stage vocabulary, the stage the matter currently holds (null until the Firm places it), and the matter's audited stage history, oldest first. A Case Stage is where the matter sits in the Firm's own workflow — distinct from project.status and case.status. Authorization: lawyer tier and a participation row; otherwise 404.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": { "200": { "description": "The Firm's vocabulary, the matter's current stage, and its history", "content": { "application/json": { "schema": { "type": "object" } } } }, "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/stages/set": {
          "post": {
            "summary": "Set a matter's current stage",
            "description": "Moves the matter to a stage from the Firm's own vocabulary and appends the audited history row; the history is immutable and setting the stage the matter already holds is a no-op. The stage must belong to the Project's Firm. Authorization: lawyer tier and a participation row.",
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": { "type": "object", "required": ["stage_id"], "properties": { "stage_id": { "type": "string", "format": "uuid" }, "note": { "type": "string" } } } } } },
            "responses": { "401": { "description": "Authenticated session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "403": { "description": "Lawyer tier required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "404": { "description": "No such Project or stage, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }, "200": { "description": "The appended stage event (or the current one on a no-op)", "content": { "application/json": { "schema": { "type": "object" } } } }, "422": { "description": "The stage is not in the matter Firm's vocabulary, or the note is invalid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } } }
          }
        },
        "/app/api/projects/{id}/court-date-proposals": {
          "get": {
            "summary": "List Project court dates for review",
            "parameters": [
              {
                "name": "id",
                "in": "path",
                "required": true,
                "schema": {
                  "type": "string",
                  "format": "uuid"
                }
              }
            ],
            "responses": {
              "200": {
                "description": "Court-date review result"
              },
              "401": {
                "description": "Authenticated session required"
              },
              "403": {
                "description": "The session cannot perform this review action"
              },
              "404": {
                "description": "The Project or source is unavailable"
              },
              "409": {
                "description": "The submitted revision is stale"
              }
            }
          },
          "post": {
            "summary": "Stage a court-date proposal",
            "parameters": [
              {
                "name": "id",
                "in": "path",
                "required": true,
                "schema": {
                  "type": "string",
                  "format": "uuid"
                }
              }
            ],
            "responses": {
              "201": {
                "description": "Court-date review result"
              },
              "401": {
                "description": "Authenticated session required"
              },
              "403": {
                "description": "The session cannot perform this review action"
              },
              "404": {
                "description": "The Project or source is unavailable"
              },
              "409": {
                "description": "The submitted revision is stale"
              }
            },
            "requestBody": {
              "required": true,
              "content": {
                "application/json": {
                  "schema": {
                    "type": "object"
                  }
                }
              }
            }
          }
        },
        "/app/api/projects/{id}/court-date-proposals/{proposal_id}": {
          "patch": {
            "summary": "Revise a court-date proposal",
            "parameters": [
              {
                "name": "id",
                "in": "path",
                "required": true,
                "schema": {
                  "type": "string",
                  "format": "uuid"
                }
              },
              {
                "name": "proposal_id",
                "in": "path",
                "required": true,
                "schema": {
                  "type": "string",
                  "format": "uuid"
                }
              }
            ],
            "responses": {
              "200": {
                "description": "Court-date review result"
              },
              "401": {
                "description": "Authenticated session required"
              },
              "403": {
                "description": "The session cannot perform this review action"
              },
              "404": {
                "description": "The Project or source is unavailable"
              },
              "409": {
                "description": "The submitted revision is stale"
              }
            },
            "requestBody": {
              "required": true,
              "content": {
                "application/json": {
                  "schema": {
                    "type": "object"
                  }
                }
              }
            }
          }
        },
        "/app/api/projects/{id}/court-date-proposals/{proposal_id}/confirm": {
          "post": {
            "summary": "Confirm the reviewed proposal revision",
            "parameters": [
              {
                "name": "id",
                "in": "path",
                "required": true,
                "schema": {
                  "type": "string",
                  "format": "uuid"
                }
              },
              {
                "name": "proposal_id",
                "in": "path",
                "required": true,
                "schema": {
                  "type": "string",
                  "format": "uuid"
                }
              }
            ],
            "responses": {
              "200": {
                "description": "Court-date review result"
              },
              "401": {
                "description": "Authenticated session required"
              },
              "403": {
                "description": "The session cannot perform this review action"
              },
              "404": {
                "description": "The Project or source is unavailable"
              },
              "409": {
                "description": "The submitted revision is stale"
              }
            },
            "requestBody": {
              "required": true,
              "content": {
                "application/json": {
                  "schema": {
                    "type": "object"
                  }
                }
              }
            }
          }
        },
        "/app/api/projects/{id}/court-date-proposals/{proposal_id}/return": {
          "post": {
            "summary": "Return the proposal for correction",
            "parameters": [
              {
                "name": "id",
                "in": "path",
                "required": true,
                "schema": {
                  "type": "string",
                  "format": "uuid"
                }
              },
              {
                "name": "proposal_id",
                "in": "path",
                "required": true,
                "schema": {
                  "type": "string",
                  "format": "uuid"
                }
              }
            ],
            "responses": {
              "200": {
                "description": "Court-date review result"
              },
              "401": {
                "description": "Authenticated session required"
              },
              "403": {
                "description": "The session cannot perform this review action"
              },
              "404": {
                "description": "The Project or source is unavailable"
              },
              "409": {
                "description": "The submitted revision is stale"
              }
            },
            "requestBody": {
              "required": true,
              "content": {
                "application/json": {
                  "schema": {
                    "type": "object"
                  }
                }
              }
            }
          }
        },
        "/app/api/projects/{id}/court-date-proposals/{proposal_id}/evidence/{index}": {
          "get": {
            "summary": "Render a cited original page with its pinned revision",
            "parameters": [
              {
                "name": "id",
                "in": "path",
                "required": true,
                "schema": {
                  "type": "string",
                  "format": "uuid"
                }
              },
              {
                "name": "proposal_id",
                "in": "path",
                "required": true,
                "schema": {
                  "type": "string",
                  "format": "uuid"
                }
              },
              {
                "name": "index",
                "in": "path",
                "required": true,
                "schema": {
                  "type": "integer"
                }
              },
              {
                "name": "revision",
                "in": "query",
                "required": true,
                "schema": {
                  "type": "integer"
                }
              }
            ],
            "responses": {
              "200": {
                "description": "The verified original page",
                "content": {
                  "image/png": {
                    "schema": {
                      "type": "string",
                      "format": "binary"
                    }
                  }
                }
              },
              "401": {
                "description": "Authenticated session required"
              },
              "403": {
                "description": "The session cannot perform this review action"
              },
              "404": {
                "description": "The Project or source is unavailable"
              },
              "409": {
                "description": "The submitted revision is stale"
              }
            }
          }
        },
        "/app/api/projects/{id}/deadlines": {
          "get": {
            "summary": "List a Project's deadlines",
            "description": "Deadlines stored on a Project the caller participates in. Each row is read back from the store. Authorization: lawyer tier and a participation row; otherwise 404.",
            "x-mcp-tool": "list_project_deadlines",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored deadlines", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "Create a deadline",
            "description": "Store a deadline and return the written row. Supply nonnegative effort_minutes or use the Firm’s category default. A deposition includes its role, taking party, and explicitly selected preparation in the hearing object. An optional title (at most 200 characters) names what is due. Supply an RFC 3339 timestamp with an offset in due_at, or a civil due_on date with an optional IANA timezone and local cutoff. An omitted zone inherits the Project default. Submit court dates and hearings to the Project’s court-date-proposals endpoint for evidence-backed lawyer confirmation. The internal lead time is never shorter than the client lead time. Dates are stored as given; court days are not computed. Replaying a cancelled row is refused without changing it; POST to the row's /reopen endpoint first. Replaying a complete row updates its fields and preserves complete status. An optional filing object records the e-filing system (efiling_system, required), the court’s filing_code, and the court_skill that documents the court. Optional reminder_minutes sets its own reminders (minutes before, at most five, up to 40320); omitted, it takes its kind’s default.",
            "x-mcp-tool": "create_deadline",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "201": { "description": "The stored deadline", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The deadline is not valid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/deadlines/{deadline_id}": {
          "patch": {
            "summary": "Update a deadline",
            "description": "Change the stored fields and return the written row. Use effort_minutes to change the estimate. An empty title clears it. A filing object replaces the filing record and null clears it. Status changes only through complete, cancel, and reopen. reminder_minutes sets the deadline’s own reminders (minutes before, at most five, up to 40320); null returns it to its kind’s default. Reminders reach its Google Calendar event, and a change a lawyer makes there comes back.",
            "x-mcp-tool": "update_deadline",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "deadline_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored deadline", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The deadline is not valid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such deadline, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/deadlines/{deadline_id}/work-block": {
          "post": {
            "summary": "Preview or save a private work block for a Deadline",
            "description": "The signed-in Firm-side Deadline owner can place one Busy block on their verified private booking calendar. No guests are invited. A repeat reuses the same event. The Deadline's due date is preserved.",
            "parameters": [
              {"name":"id", "in":"path", "required":true, "schema":{"type":"string", "format":"uuid"}},
              {"name":"deadline_id", "in":"path", "required":true, "schema":{"type":"string", "format":"uuid"}}
            ],
            "requestBody": {"required":true, "content":{"application/json":{"schema":{
              "type":"object", "additionalProperties":false, "required":["start","timezone","minutes"],
              "properties":{
                "start":{"type":"string","format":"date-time"},
                "timezone":{"type":"string","description":"An IANA time zone"},
                "minutes":{"type":"integer","minimum":1},
                "dry_run":{"type":"boolean","default":false}
              }
            }}}},
            "responses": {
              "200": {"description":"Proposed block or verified Calendar event, including its ID and link when available"},
              "400": {"description":"Invalid duration, unavailable private booking calendar, or event to review"},
              "401": {"description":"No authenticated session", "content":{"application/json":{"schema":{"$ref":"#/components/schemas/ApiError"}}}},
              "403": {"description":"An unrestricted interactive Lawyer session with a verified mailbox is required", "content":{"application/json":{"schema":{"$ref":"#/components/schemas/ApiError"}}}},
              "404": {"description":"No eligible open Deadline on the authorized Project", "content":{"application/json":{"schema":{"$ref":"#/components/schemas/ApiError"}}}}
            }
          }
        },
        "/app/api/projects/{id}/deadlines/{deadline_id}/complete": {
          "post": {
            "summary": "Complete a deadline",
            "description": "Set status to complete and return the stored row. This is not a delete.",
            "x-mcp-tool": "complete_deadline",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "deadline_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored deadline", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The status cannot move", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such deadline, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/deadlines/{deadline_id}/cancel": {
          "post": {
            "summary": "Cancel a deadline",
            "description": "Set status to cancelled and return the stored row. This is not a delete.",
            "x-mcp-tool": "cancel_deadline",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "deadline_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored deadline", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The status cannot move", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such deadline, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/deadlines/{deadline_id}/reopen": {
          "post": {
            "summary": "Reopen a cancelled deadline",
            "x-mcp-tool": "reopen_deadline",
            "description": "Restore a cancelled or completed deadline to open and return the same stored row. An open row is unchanged. The deadline's history keeps the change.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "deadline_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored deadline", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The status cannot move", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such deadline, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/deadlines/{deadline_id}/undo": {
          "post": {
            "summary": "Undo a deadline check-off",
            "description": "Reopen a deadline completed in the last five minutes and return the same stored row. After five minutes a complete row is refused here; POST to the row's /reopen endpoint instead. An open row is unchanged.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "deadline_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored deadline", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The check-off is too old to undo", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such deadline, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/deadlines/task-dispositions": {
          "get": {
            "summary": "Preview legacy internal Deadlines and matching Tasks",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "only_one_minute", "in": "query", "schema": { "type": "boolean" } }
            ],
            "responses": {
              "200": { "description": "Candidates with original evidence, civil due dates and Task matches" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "No accessible Project" }
            }
          }
        },
        "/app/api/projects/{id}/deadlines/{deadline_id}/task-disposition": {
          "post": {
            "summary": "Apply a reviewed internal Deadline disposition",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "deadline_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["action", "reviewed_updated_at"], "additionalProperties": false,
              "properties": {
                "action": { "type": "string", "enum": ["convert", "retire_completed", "retire_superseded"] },
                "reviewed_updated_at": { "type": "string", "format": "date-time" },
                "existing_task_id": { "type": "string", "format": "uuid", "nullable": true }
              }
            } } } },
            "responses": {
              "200": { "description": "Saved disposition receipt" },
              "400": { "description": "The Deadline or selected Task is ineligible" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "No accessible Deadline" },
              "409": { "description": "The review revision or disposition conflicts with the saved record" }
            }
          }
        },
        "/app/api/projects/{id}/deadlines/{deadline_id}/triage": {
          "post": {
            "summary": "Complete, cancel, or defer an overdue Deadline",
            "description": "Verifies one overdue row before applying a triage action. Deferral uses the expected due time and new civil date. A changed court date requires Court date review.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "deadline_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["action"], "additionalProperties": false,
              "properties": {
                "action": { "type": "string", "enum": ["complete", "cancel", "defer"] },
                "confirmed": { "type": "boolean", "default": false },
                "expected_due_at": { "type": "string", "format": "date-time" },
                "target_due_on": { "type": "string", "format": "date" },
                "relative_days": { "type": "integer", "minimum": 1, "description": "Days from today in the Deadline's zone, for preview" },
                "preview": { "type": "boolean", "default": false }
              }
            } } } },
            "responses": {
              "200": { "description": "The stored Deadline", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The Deadline is ineligible for the requested transition", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Deadline, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The Deadline changed during the attempted transition", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/docket": {
          "get": {
            "summary": "Read a Project's docket",
            "x-mcp-tool": "list_docket_entries",
            "description": "Every Docket Entry on every case of a Project the caller participates in, case by case in insertion order, with the cases themselves. Authorization: lawyer tier and a participation row; otherwise 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The cases and their docket entries", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "Record a docket entry",
            "x-mcp-tool": "record_docket_entry",
            "description": "Record one Docket Entry and return the written row. The entry joins the case named by docket_number; a Project with no case opens one from that number on the first write. A hearing or trial requires scheduled_on; every other kind refuses it. An entry number already on the case returns the existing row. The filed document is named by document_id or by its slug.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The entry number was already recorded; the existing row", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/LinkedDocketEntry" } } } },
              "201": { "description": "The stored docket entry", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/LinkedDocketEntry" } } } },
              "400": { "description": "The entry is not valid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/docket/{entry_id}/service-list": {
          "post": {
            "summary": "Queue a numbered Docket Entry's court service contacts",
            "description": "Submit the complete Service List for this entry. One durable job writes the Person and all their Relationship Log observations. Known mailbox aliases share the Person’s job. Replaying the same entry and Person returns the existing work. The observations grant no Project access.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "entry_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["case_number", "contacts"], "additionalProperties": false,
              "properties": {
                "case_number": { "type": "string", "maxLength": 160 },
                "contacts": { "type": "array", "items": {
                  "type": "object", "required": ["name", "email"], "additionalProperties": false,
                  "properties": {
                    "name": { "type": "string", "maxLength": 300 },
                    "email": { "type": "string", "format": "email", "maxLength": 254 },
                    "represented_party": { "type": ["string", "null"], "maxLength": 600 }
                  }
                } }
              }
            } } } },
            "responses": {
              "200": { "description": "New and existing jobs", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "Invalid service list or unnumbered entry" },
              "401": { "description": "No authenticated session" },
              "404": { "description": "No in-scope Docket Entry" },
              "409": { "description": "A Person's existing job did not accept the newly submitted observations" }
            }
          }
        },
        "/app/api/projects/{id}/docket/service-list": {
          "get": {
            "summary": "Count a Project's docket service-list jobs",
            "description": "Return written, pending, and failed counts for the participating lawyer's Project, without exposing contact data.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The job counts", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session" },
              "404": { "description": "No in-scope Project" }
            }
          }
        },
        "/app/api/projects/{id}/docket/{entry_id}": {
          "patch": {
            "summary": "Retitle a docket entry",
            "description": "Change a numbered Docket Entry's title and return the written row. The entry number, document, and dates stay as they are. An entry whose number is pending is refused. Authorization: lawyer tier and a participation row.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "entry_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["title"], "additionalProperties": false,
              "properties": { "title": { "type": "string" } }
            } } } },
            "responses": {
              "200": { "description": "The stored docket entry", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The title is blank or the entry number is pending", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "The session is not lawyer tier", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such entry, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/docket/{entry_id}/link-document": {
          "post": {
            "summary": "Link a filed document to a docket entry",
            "description": "Name the document on file for an entry, ending its source-pending state, and return the written row. The document is named by document_id or by its slug and must belong to the same Project.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "entry_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored docket entry", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/LinkedDocketEntry" } } } },
              "400": { "description": "The document is not valid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such entry, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/docket/{entry_id}/supersede": {
          "post": {
            "summary": "Continue a hearing or trial",
            "description": "Record a continuance: a new entry of the same kind carrying entry_number and the new scheduled_on, with a supersedes link to the prior entry, so the earlier date stays on the record. Returns the new row. Only a hearing or trial can be superseded.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "entry_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "201": { "description": "The new docket entry", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/LinkedDocketEntry" } } } },
              "400": { "description": "The continuance is not valid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such entry, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/service": {
          "get": {
            "summary": "List a Project's service records",
            "description": "Every Service on a Project the caller participates in, earliest served first. Each row names its served document by docket entry where one links it, else by slug. Authorization: lawyer tier and a participation row; otherwise 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored service records", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "Record service of a document",
            "description": "Store one Service — one served document × one recipient × one method × one date — and return the written row. The document is named by document_id or its slug and must be this Project's. served_on is YYYY-MM-DD and is stored as given; no response deadline is computed. The recipient may link a Person or an Entity, not both.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "201": { "description": "The stored service record", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The record is not valid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/service/{service_id}": {
          "get": {
            "summary": "Read one service record",
            "description": "One Service on a Project the caller participates in. Authorization: lawyer tier and a participation row; otherwise 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "service_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored service record", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such record, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/pages": {
          "put": {
            "summary": "Store a Project's Matter Pages",
            "description": "Replace a Project's stored Matter Pages with the repository's navigator.yaml `pages:` block, in order. navigator project sync calls this so the matter page never reads git at request time. The set is checked by the gate's own rules (Y021 and D001-D005) before anything is written; a refused set stores nothing. Authorization: lawyer tier and a participation row; otherwise 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": { "schema": { "type": "object", "required": ["pages"], "properties": { "pages": { "type": "array", "items": { "type": "object" } } } } } }
            },
            "responses": {
              "200": { "description": "The stored pages and when they were synced", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The gate refuses the set", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/fiduciary-roles": {
          "get": {
            "summary": "List a Project's Fiduciary Roles",
            "description": "Every Fiduciary Role the Project's estate plan names, in roster order: role (trustee, successor_trustee, executor, alternate_executor, agent_poa, health_care_agent, guardian), then successor order. Each row links one Person or one Entity and, optionally, the instrument Notation. Rows are written by seed import. Authorization: a firm-side participant reads every row; a client-side participant reads them while the estate Module is enabled and an empty list otherwise; anyone else, a Clerk included, gets 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored Fiduciary Roles", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/estate-assets": {
          "get": {
            "summary": "List a Project's estate asset schedule",
            "description": "Every Estate Asset on the Project, by category then description: how each passes (trust, beneficiary_designation, will, joint, other) and its funding state (funded, in_progress, not_funded, consent_needed). Rows are written by seed import. Authorization: a firm-side participant reads every row; a client-side participant reads them while the estate Module is enabled and an empty list otherwise; anyone else, a Clerk included, gets 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored Estate Assets", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/cap-table-holdings": {
          "get": {
            "summary": "List a Project's Cap Table Holdings",
            "description": "Every Cap Table Holding on the Project, by share class and largest holding first. Each row links one Person or one Entity and carries a whole number of shares. Rows are written by seed import. Authorization: a firm-side participant reads every row; a client-side participant reads them while the cap_table Module is enabled and an empty list otherwise; anyone else, a Clerk included, gets 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored Cap Table Holdings", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/jurisdiction": {
          "put": {
            "summary": "Sync the Project's governing jurisdiction",
            "description": "Project the repository's navigator.yaml project.jurisdiction code into Navigator. Requires firm-side Project participation.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": { "schema": { "type": "object", "required": ["code"], "properties": { "code": { "type": "string" } } } } }
            },
            "responses": {
              "204": { "description": "Jurisdiction synced" },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project or firm-side participation" }
            }
          }
        },
        "/app/api/projects/{id}/matter": {
          "put": {
            "summary": "Store a Project's Matter Caption",
            "description": "Replace a Project's stored Matter Caption with the repository's navigator.yaml `matter:` block (court, case_number, judicial_officer, department, filed_on, trial_on, parties, counsel). navigator project sync calls this so the matter page's caption and party roster never read git at request time. `null` or an empty block removes the stored caption. Authorization: lawyer tier and a participation row; otherwise 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": { "schema": { "type": "object", "required": ["matter"], "properties": { "matter": { "type": "object", "nullable": true } } } } }
            },
            "responses": {
              "200": { "description": "The stored block, or null when none is stored, and when it was synced", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/working-log": {
          "get": {
            "summary": "Read a Project's Working Log",
            "description": "Read the append-only, privileged, firm-internal Working Log for a Project, newest entry first. Pass ?last=N to return only the newest N entries. Authorization: lawyer tier and firm-side Project participation; clients are forbidden (403) and non-participants receive 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "last", "in": "query", "required": false, "schema": { "type": "integer", "minimum": 1 } }
            ],
            "responses": {
              "200": { "description": "Working Log entries, newest first", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "400": { "description": "Invalid limit parameter", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Lawyer session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate firm-side", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "Prepend a Working Log entry",
            "description": "Append an immutable, privileged, firm-internal entry to a Project's Working Log. There is no edit or delete path; corrections are recorded as new entries.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": {
                "application/json": {
                  "schema": {
                    "type": "object",
                    "required": ["body"],
                    "properties": {
                      "body": { "type": "string" }
                    }
                  }
                }
              }
            },
            "responses": {
              "201": { "description": "The stored Working Log entry", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The entry body is empty", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Lawyer session required", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate firm-side", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/communications": {
          "get": {
            "summary": "List a Project's communications",
            "description": "The firm view of a Project's conversation log, oldest first, internal notes and logged calls included. Authorization: lawyer tier and a participation row; otherwise 404. A client reads the conversation through GET .../conversation, which excludes internal notes.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored communications", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "Log a communication",
            "x-mcp-tool": "add_matter_note",
            "description": "Log a call (channel call) as an internal-note Communication with its direction, counterparty and role, start time, duration, recording consent, meet-and-confer issue, and agreements, each unconfirmed until an email confirms it; or log an email (channel email_inbound or email_outbound) that confirms a call's agreements by naming the call in confirms. Email requests may include optional source_ref (1–512 bytes), an opaque client-supplied idempotency key, not proof of provider identity. A duplicate key returns the existing row only within the same Project; reuse from another Project is rejected with 400. A call with opposing counsel is always internal. Use channel sms with direction inbound or outbound to log an existing text as a firm-internal Communication. An optional asset_id references a filed document in the same Project. SMS may use a source_ref to avoid duplicate logging. Returns the stored row.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "201": { "description": "The stored communication", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The communication is not valid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project or call, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/communications/slack-note": {
          "post": {
            "summary": "Post and read back a private Project Slack note",
            "description": "Requires a participating lawyer with current membership in the owning Firm. Retry with the same request ID and text.",
            "parameters": [{"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}],
            "requestBody": {"required":true,"content":{"application/json":{"schema":{"type":"object",
              "required":["request_id","body"],"properties":{"request_id":{"type":"string","format":"uuid"},
              "body":{"type":"string"}}}}}},
            "responses": {
              "200":{"description":"Verified Slack message timestamp and permalink"},
              "400":{"description":"The input, Slack integration, or recorded private channel cannot be verified"},
              "401":{"description":"No authenticated session"},
              "403":{"description":"Lawyer session required"},
              "404":{"description":"The Project is outside the caller's scope"}
            }
          }
        },
        "/app/api/projects/{id}/communications/outbound-call": {
          "post": {
            "summary": "Ring a participating lawyer before dialing the reviewed destination",
            "parameters": [{"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}],
            "requestBody": {"required":true,"content":{"application/json":{"schema":{"type":"object",
              "required":["request_id","preview"],"properties":{"request_id":{"type":"string","format":"uuid"},
              "subject":{"type":["string","null"]},"preview":{"type":"object","properties":{
                "to":{"type":["string","null"]},"person_email":{"type":["string","null"]},
                "record":{"type":"boolean"},"confirm_consent":{"type":"boolean"}
              }}}}}}},
            "responses": {
              "200":{"description":"The Project Communication and any verified provider call SID"},
              "400":{"description":"The call coordinates, configuration, or outcome could not be verified"},
              "401":{"description":"No authenticated session"},
              "403":{"description":"Participating lawyer required"},
              "404":{"description":"The Project or Person is outside the caller's scope"}
            }
          }
        },
        "/app/api/projects/{id}/communications/call-preview": {
          "post": {
            "summary": "Preview a lawyer's outbound call",
            "description": "Confirm the calling lawyer, destination and recording choice without placing a call.",
            "parameters": [
              {"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}
            ],
            "requestBody": {
              "required": true,
              "content": {"application/json":{"schema":{"type":"object","properties":{
                "to":{"type":"string"}, "person_email":{"type":"string"}, "record":{"type":"boolean"},
                "confirm_consent":{"type":"boolean"}
              }}}}
            },
            "responses": {
              "200":{"description":"The verified outbound call preview"},
              "400":{"description":"The destination or recording consent is invalid"},
              "401":{"description":"No authenticated session"},
              "403":{"description":"Participating lawyer required"},
              "404":{"description":"The requested Project or Person is outside the caller's scope"}
            }
          }
        },
        "/app/api/projects/{id}/communications/{communication_id}/mailing-proof": {
          "post": {
            "summary": "Record proof of mailing or a return against a sent packet",
            "parameters": [
              {"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}},
              {"name":"communication_id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}
            ],
            "requestBody": {
              "required": true,
              "content": {"application/json":{"schema":{"type":"object",
                "required":["receipt_message","document","article_number","mailed_on","kind"],
                "properties":{
                  "receipt_message":{"type":"string","format":"uuid"}, "document":{"type":"string","format":"uuid"},
                  "article_number":{"type":"string"}, "mailed_on":{"type":"string","format":"date"},
                  "kind":{"enum":["mailing_receipt","return_receipt","unclaimed"]},
                  "check_on":{"type":"string","format":"date","nullable":true}
                }
              }}}
            },
            "responses": {
              "200":{"description":"The proof Communication and optional delivery check Task"},
              "400":{"description":"The proof does not match the filed vendor reply or sent packet"},
              "401":{"description":"No authenticated session"},
              "403":{"description":"Participating lawyer required"},
              "404":{"description":"The Project is outside the caller's scope"}
            }
          }
        },
        "/app/api/projects/{id}/communications/{communication_id}/retire": {
          "post": {
            "summary": "Retire a mistaken Communication",
            "description": "Hide the record from current Project conversation views while preserving its content and the actor, time, and reason. Requires a firm-side Lawyer who can access the Project.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "communication_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": {
                "application/json": {
                  "schema": { "type": "object", "required": ["reason"], "properties": { "reason": { "type": "string" } } }
                }
              }
            },
            "responses": {
              "200": { "description": "The retained retirement receipt" },
              "400": { "description": "The retirement reason is invalid" },
              "401": { "description": "No authenticated session" },
              "404": { "description": "The Project or Communication is outside the caller's scope" }
            }
          }
        },
        "/app/api/projects/{id}/communications/{communication_id}/correct": {
          "post": {
            "summary": "Correct a filed email's direction",
            "description": "Set an email Communication's direction, and with it its channel and optionally its counterparty. The earlier values, the actor, the time, and the reason stay in the Communication's correction history. Requires a firm-side Lawyer who can access the Project.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "communication_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": {
                "application/json": {
                  "schema": {
                    "type": "object",
                    "required": ["direction", "reason"],
                    "properties": {
                      "direction": { "type": "string", "enum": ["inbound", "outbound"] },
                      "counterparty": { "type": "string" },
                      "reason": { "type": "string" }
                    }
                  }
                }
              }
            },
            "responses": {
              "200": { "description": "The retained correction, with the values before and after" },
              "400": { "description": "The direction, reason, or Communication cannot be corrected" },
              "401": { "description": "No authenticated session" },
              "404": { "description": "The Project or Communication is outside the caller's scope" }
            }
          }
        },
        "/app/api/projects/{id}/communications/import-meetings": {
          "post": {
            "summary": "Import private Notion meetings for this Project",
            "parameters": [{"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}],
            "responses": {
              "200":{"description":"Number of matching meetings imported or refreshed"},
              "303":{"description":"Return the browser to Communications"},
              "400":{"description":"Invalid provider configuration or conflicting Project assignment"},
              "401":{"description":"No authenticated session"},
              "404":{"description":"Project outside firm-side participation"}
            }
          }
        },
        "/app/api/projects/{id}/communications/share-summary": {
          "post": {
            "summary": "Share a lawyer-reviewed summary of an imported meeting with the client",
            "parameters": [{"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}],
            "requestBody":{"required":true,"content":{"application/json":{"schema":{"type":"object","required":["meeting","summary"],"properties":{
              "meeting":{"type":"string","format":"uuid","description":"Navigator Communication ID"},
              "summary":{"type":"string","description":"Reviewed client text"}
            }}}}},
            "responses": {
              "200":{"description":"Meeting summary shared"},
              "303":{"description":"Return the browser to Communications"},
              "400":{"description":"Invalid summary"},
              "401":{"description":"No authenticated session"},
              "404":{"description":"No imported meeting in the participating Project"}
            }
          }
        },
        "/app/api/projects/{id}/efilings": {
          "get": {
            "summary": "List a Project's e-filing transactions",
            "description": "E-Filing Transactions recorded on a Project the caller participates in, most recently changed first. Fee observations are visible only to firm-side participants. Authorization: lawyer tier and a participation row; otherwise 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored transactions", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "Record an e-filing transaction status",
            "description": "Record one EFSP status report, keyed by transaction_id, and return the stored row. status is submitted, accepted, rejected, or unknown. filed_on, accepted_on, and conformed_document_id are refused unless the status is accepted, and a report without a decision never replaces a recorded accepted or rejected status. party_service is an array of {party, served}: per party, whether the provider's portal electronically served the filing; a named party's answer replaces its stored one, and any party served marks the row served. A firm-side participant may supply fee_receipt_document_id for the accepted envelope’s internal Receipt Document.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The stored transaction", "content": { "application/json": { "schema": { "type": "object" } } } },
              "400": { "description": "The report is not valid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or the caller does not participate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/efilings/settle-fee": {
          "post": {
            "summary": "Post a confirmed filing-fee Project Cost",
            "description": "Confirm a reviewed match between a private accepted-envelope receipt and one exact, posted, settled Mercury card charge. An identical replay returns the existing cost. Authorization: firm-side Project participation and ManageJournal on the owning Firm.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["envelope", "account_id", "transaction_id", "confirm"],
              "properties": {
                "envelope": { "type": "string" },
                "account_id": { "type": "string", "format": "uuid" },
                "transaction_id": { "type": "string", "format": "uuid" },
                "confirm": { "type": "boolean", "enum": [true] }
              }
            } } } },
            "responses": {
              "200": { "description": "The confirmed Project Cost", "content": { "application/json": { "schema": {
                "type": "object", "required": ["project_cost_id"],
                "properties": { "project_cost_id": { "type": "string", "format": "uuid" } }
              } } } },
              "400": { "description": "Confirmation, receipt, or settled charge did not match" },
              "401": { "description": "No authenticated session" },
              "404": { "description": "Project or Firm outside the caller's scope" },
              "502": { "description": "Bank evidence could not be read" }
            }
          }
        },
        "/app/api/private-term-screening": {
          "post": {
            "summary": "Evaluate blinded Pre-Filing PII Check candidates",
            "description": "Evaluates RFC 9497 VOPRF candidates and returns keyed Project term outputs. Requires a Navigator CLI session with a firm role. Resolves only Projects visible to the caller.",
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["projects", "candidates"],
              "properties": {
                "projects": { "type": "array", "items": { "type": "string" } },
                "candidates": { "type": "array", "items": { "type": "string", "contentEncoding": "base64" } }
              }
            } } } },
            "responses": {
              "200": { "description": "Evaluations, proof, keyed term outputs, and unresolved Project count" },
              "400": { "description": "Invalid blinded elements or batch size" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Not a firm-role Navigator CLI session" },
              "404": { "description": "Requested Project unavailable or ambiguous" },
              "429": { "description": "Screening budget exhausted" },
              "503": { "description": "Evaluation unavailable" }
            }
          }
        },
        "/app/api/projects/{id}/private-terms": {
          "get": {
            "summary": "Read the identifiers a pre-filing PII check refuses",
            "description":
              "The Project's code and matter name, participating and referenced Person identities, \
               and its client and referenced Entity identifiers. Project Skill workflows scan \
               their draft text against these identifiers. Missing attached rows refuse \
               the read. Authorization: a firm-side participant on the Project; a client-side participant, a Clerk, or a caller with no \
               participation → 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The Project's private terms", "content": { "application/json": { "schema": {
                "type": "object",
                "required": ["code", "name", "participants", "identifiers"],
                "properties": {
                  "code": { "type": "string" },
                  "name": { "type": "string" },
                  "identifiers": { "type": "array", "items": { "type": "string" } },
                  "participants": { "type": "array", "items": {
                    "type": "object",
                    "required": ["name", "email"],
                    "properties": {
                      "name": { "type": "string" },
                      "email": { "type": "string" },
                      "phone": { "type": ["string", "null"] }
                    }
                  } }
                }
              } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or the caller is not a firm-side participant", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "A linked Person or Entity record is missing", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "422": { "description": "Stored Entity identifier data is invalid", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/participants": {
          "get": {
            "summary": "List a matter's participation ledger",
            "description":
              "The participation rows on a matter the caller may see. Authorization: any \
               authenticated session; out-of-scope matter → 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The participation ledger", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "Add a person to a matter's participation ledger",
            "x-mcp-tool": "link_person_project",
            "description":
              "Adds a person to a matter as a participant. The matter and the person must \
               pre-exist, and a person appears on a matter at most once. The body names only the \
               person: their matter-side participation is derived from `persons.role`, so a \
               `client` lands on the client side and a firm tier lands firm-side. This is the same \
               command the lawyer participation form funnels through. Designating the accountable \
               DRI is a separate concern. Authorization: the caller's `persons.role` must be \
               `lawyer` or `admin`; anonymous, `client`, and non-lawyer `clerk` callers are \
               rejected.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/AddParticipantRequest" }
              } }
            },
            "responses": {
              "201": { "description": "The created participation row", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Participation" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No matter or no person with that id", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "That person is already assigned to this matter", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The participation row could not be persisted (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/projects/{id}/relationships/adverse": {
          "post": {
            "summary": "Record that a matter's client is adverse to a referenced party",
            "description":
              "Lands a `manual` `adverse_to` edge at full confidence in the Conflict-Check \
               Graph, from the matter's client (its Entity by default, or its client DRI with \
               `subject: client_dri`) to a party the matter already references through \
               `project_reference` (the `project_reference` seed model, or `navigator project \
               reference add`). The edge is sourced to the Relationship Log row this write \
               appends on the Project, so its provenance names the matter that lived the \
               adversity, and `check_new_matter` raises it on the next open that reaches either \
               end. Name the party by id or by the natural key the seeds use. Authorization: \
               the caller's `persons.role` must be `lawyer` or `admin`, and a lawyer must \
               participate in the matter (Owner/Admin bypass); an out-of-scope matter is `404`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/RecordAdversityRequest" }
              } }
            },
            "responses": {
              "201": { "description": "The recorded relationship edge", "content": { "application/json": {
                "schema": { "type": "object" }
              } } },
              "400": { "description": "The body names no party, or more than one", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "422": { "description": "The matter does not reference that party (including one no row matches), or has no client DRI to start the edge from", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The edge could not be written (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/projects/{id}/participants/{role_id}": {
          "patch": {
            "summary": "Edit a matter participation row",
            "description":
              "Re-points a participation row at a different person; the participation is re-derived \
               from that person's `persons.role`. The row must belong to the matter, the person \
               must exist, no other row may already place them on the matter, and the edit must \
               not strand the matter's lawyer DRI (the accountability marker rides this row, so \
               moving it to another person or to a client-tier one is refused — reassign the DRI \
               first). Same command the lawyer form uses. Authorization: the caller's \
               `persons.role` must be `lawyer` or `admin`; anonymous, `client`, and \
               non-lawyer `clerk` callers are rejected.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } },
              { "name": "role_id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/UpdateParticipantRequest" }
              } }
            },
            "responses": {
              "200": { "description": "The updated participation row", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Participation" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such participation row on that matter, or no such person", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The person is already on the matter, or the edit would strand the lawyer DRI", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The participation row could not be updated (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          },
          "delete": {
            "summary": "Remove a matter participant",
            "description":
              "Removes a participation row from a matter. The row must belong to the matter and must \
               not be the matter's lawyer DRI — removing it would strand the accountable lawyer, so \
               reassign the DRI first. `204 No Content` on success. Authorization: the caller's \
               `persons.role` must be `lawyer` or `admin`; anonymous, `client`, and non-lawyer \
               `clerk` callers are rejected.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } },
              { "name": "role_id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "204": { "description": "The participant was removed" },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such participation row on that matter", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "That row is the matter's lawyer DRI and cannot be removed", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The participation row could not be removed (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/projects/{id}/participants/{role_id}/dri": {
          "put": {
            "summary": "Designate a matter participant as a DRI",
            "description":
              "Marks the participation row named by `role_id` as one of the matter's directly \
               responsible individuals. The side — lawyer DRI or client DRI — follows from that \
               person's tier and is not a field the caller names, so this door takes no body. \
               `204 No Content` on success. Authorization: the caller's `persons.role` must be \
               `lawyer` or `admin`; the shared command additionally gates the change on the caller \
               already holding the marker for that side (a matter's lawyer DRIs govern their own \
               set), so a lawyer who is not a current holder is refused `403`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } },
              { "name": "role_id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "204": { "description": "The participant now carries the DRI marker" },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin, or does not hold the marker for that side", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such participation row on that matter", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "422": { "description": "That person cannot hold the DRI marker on that side", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The designation could not be written (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          },
          "delete": {
            "summary": "Clear a matter participant's DRI marker",
            "description":
              "Removes the DRI marker from the participation row named by `role_id`. `204 No \
               Content` on success; clearing a marker that is not set is an accepted no-op. \
               Authorization: the caller's `persons.role` must be `lawyer` or `admin` and, like \
               designation, the caller must already hold the marker for that side (`403` \
               otherwise). The command refuses to remove the matter's last lawyer DRI — that would \
               strand its accountable lawyer — answering `409`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } },
              { "name": "role_id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "204": { "description": "The participant no longer carries the DRI marker" },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin, or does not hold the marker for that side", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such participation row on that matter", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "422": { "description": "That row is the matter's last lawyer DRI; a matter always keeps one", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The marker could not be cleared (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/firms/{id}/docusign/health": {
          "get": {
            "operationId": "readFirmDocuSignConnectHealth",
            "summary": "Read Connect delivery health for a Firm",
            "description": "A Firm administrator can read the expected Firm callback URL, the configured subscription's active state, acknowledgement and logging settings, its 24-hour failure count, and the time of the last acknowledged callback for the account.",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "responses": {
              "200": { "description": "Connect health report", "content": { "application/json": { "schema": {
                "type": "object",
                "required": ["checked_at", "expected_endpoint_url", "active", "require_acknowledgement", "logging_enabled", "recent_failures", "last_received_at"],
                "properties": {
                  "checked_at": { "type": "string", "format": "date-time" },
                  "expected_endpoint_url": { "type": ["string", "null"], "format": "uri" },
                  "active": { "type": ["boolean", "null"] },
                  "require_acknowledgement": { "type": "boolean" },
                  "logging_enabled": { "type": "boolean" },
                  "recent_failures": { "type": "integer", "minimum": 0 },
                  "last_received_at": { "type": ["string", "null"], "format": "date-time" }
                }
              } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Interactive administrator session required" },
              "404": { "description": "Firm unavailable to this caller" },
              "503": { "description": "DocuSign connection or health data unavailable" }
            }
          }
        },
        "/app/api/firms/{id}/docusign/reconcile": {
          "post": {
            "operationId": "reconcileFirmDocuSignCompletions",
            "summary": "Queue missed envelope completions for a Firm",
            "description": "A Firm administrator supplies an ordered UTC window of at most 31 days, ending no later than now. Existing journal receipts are reused.",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["from", "through"],
              "properties": {
                "from": { "type": "string", "format": "date-time" },
                "through": { "type": "string", "format": "date-time" }
              }
            } } } },
            "responses": {
              "202": { "description": "Recovery journal accepted the window", "content": { "application/json": { "schema": {
                "type": "object", "required": ["listed", "queued"],
                "properties": {
                  "listed": { "type": "integer", "minimum": 0 },
                  "queued": { "type": "integer", "minimum": 0 }
                }
              } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Interactive administrator session required" },
              "404": { "description": "Firm unavailable to this caller" },
              "409": { "description": "The DocuSign account is shared by multiple Firms" },
              "422": { "description": "Invalid date window" },
              "503": { "description": "DocuSign connection or completion list unavailable" }
            }
          }
        },
        "/app/api/firms/{id}/docusign/contacts": {
          "post": {
            "operationId": "syncFirmDocuSignContacts",
            "summary": "Sync a Firm's open-Project Persons into its DocuSign address book",
            "description": "One-way reconciliation from Navigator to the Firm's DocuSign Contacts API. Sets the Person's primary email first as preferred and appends person_mailbox aliases. When dry_run is true, returns the planned changes without writing.",
            "tags": ["Firms"],
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object",
              "properties": {
                "dry_run": { "type": "boolean", "default": false }
              }
            } } } },
            "responses": {
              "200": { "description": "Sync report with counts and per-Person changes" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Interactive administrator session required" },
              "404": { "description": "Firm unavailable to this caller" },
              "409": { "description": "The DocuSign account is shared by multiple Firms" },
              "503": { "description": "DocuSign connection or Contacts API unavailable" }
            }
          }
        },
        "/app/api/envelopes/{envelope_id}": {
          "get": {
            "summary": "Read an envelope from the caller's Firm DocuSign account by ID",
            "description": "Read only: nothing is registered, filed, or advanced. Works for an envelope no Project records, such as one sent from the DocuSign web app. The `navigator` block names the Project that records or matches the envelope (only when the caller has firm-side access to it), or a `reason`: no_project_match, ambiguous_project_match, ambiguous_project_hint, client_not_signer, or project_not_visible. Authorization: lawyer tier, plus firm_envelopes on the owning Firm.",
            "parameters": [
              { "name": "envelope_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "Provider status, timestamps, ordered signers, and the navigator match block" },
              "404": { "description": "envelope_not_found: no readable Firm account returned the envelope; the message carries DocuSign's answer" },
              "503": { "description": "docusign_not_configured: no Firm the caller can read has DocuSign configured" }
            }
          }
        },
        "/app/api/envelopes/{envelope_id}/void": {
          "post": {
            "summary": "Void an envelope in the caller's Firm DocuSign account",
            "description": "Voids a sent or delivered envelope with the given reason, which DocuSign shows its recipients. A held draft (`created`) is never sent, so it moves to DocuSign's recycle bin instead. Works for an envelope sent from the DocuSign web app. Authorization: lawyer tier, plus firm_envelopes on the owning Firm.",
            "parameters": [
              { "name": "envelope_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["reason"],
              "properties": { "reason": { "type": "string", "maxLength": 200 } }
            } } } },
            "responses": {
              "200": { "description": "`status` is `voided`, or `deleted` for a held draft" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "envelope_not_found" },
              "409": { "description": "envelope_closed: a completed, declined, or voided envelope cannot be voided" },
              "422": { "description": "void_reason: the reason is empty or longer than 200 characters" },
              "503": { "description": "docusign_not_configured" }
            }
          }
        },
        "/app/api/envelopes/{envelope_id}/supersede": {
          "post": {
            "summary": "Supersede the onboarding notation behind a recorded envelope",
            "description": "Marks the onboarding notation superseded so the matter can open a new one. A voided envelope qualifies, and so does a completed envelope whose Draft never collected the client's signature. The notation and envelope stay readable, and a superseded notation never counts toward Official. DocuSign is not called. Authorization: lawyer tier, plus firm-side participation in the notation's Project.",
            "parameters": [
              { "name": "envelope_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "`envelopeId`, `notation_id`, and `superseded_at`, the first instant it was superseded" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "envelope_not_recorded, or the Project is outside the caller's matters" },
              "409": { "description": "not_onboarding, envelope_open (void it first), or client_signed" }
            }
          }
        },
        "/app/api/projects/{id}/envelopes/{envelope_id}": {
          "get": {
            "summary": "Read a linked or uniquely matched envelope from the Firm account",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "envelope_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "Current provider status, timestamps and ordered signers, or saved service proof status and review evidence" },
              "404": { "description": "Envelope unavailable or outside this Project" }
            }
          }
        },
        "/app/api/projects/{id}/envelopes/{envelope_id}/approve-service-proof": {
          "post": {
            "summary": "Approve the reviewed service proof and release it through DBOS",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "envelope_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["review_digest"],
              "properties": { "review_digest": { "type": "string" } },
              "additionalProperties": false
            } } } },
            "responses": {
              "200": { "description": "Saved service proof status and approval evidence" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Interactive Lawyer tier required" },
              "404": { "description": "Service proof unavailable to the caller" },
              "409": { "description": "The PDF, signer, fields or review digest changed" },
              "503": { "description": "Check the saved envelope and reconcile its dispatch before retrying" }
            }
          }
        },
        "/app/api/projects/{id}/envelopes/refresh": {
          "post": {
            "summary": "Refresh the Project's known DocuSign envelopes",
            "description": "Requires firm-side Project participation. Reads the Firm account, records provider timestamps and signers, and files completed documents. Never sends an envelope.",
            "parameters": [{ "name": "id", "in": "path", "required": true,
              "schema": { "type": "string", "format": "uuid" } }],
            "responses": {
              "200": { "description": "Refreshed envelope and signer evidence" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "Project outside the caller's participation" },
              "500": { "description": "Provider or persistence failed; retry to refresh remaining envelopes" }
            }
          }
        },
        "/app/api/projects/{id}/envelope-adoptions": {
          "post": {
            "summary": "Adopt an envelope sent from the Firm's DocuSign account",
            "description": "Requires firm-side Project participation and a Project client DRI who signed or is expected to sign. Files the executed PDF and Certificate of Completion once the envelope completes.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": {
              "schema": { "type": "object", "required": ["envelope_id", "template_code", "source", "commit_sha"], "properties": {
                "envelope_id": { "type": "string", "format": "uuid" },
                "template_code": { "type": "string" },
                "source": { "type": "string", "description": "Published Draft Markdown" },
                "commit_sha": { "type": "string" }
              } }
            } } },
            "responses": {
              "200": { "description": "Notation ID and the current DocuSign envelope and signer status" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "The caller is outside the lawyer tier" },
              "404": { "description": "The Project does not exist or is outside the caller's scope" },
              "422": { "description": "The Draft or envelope is ineligible for adoption" },
              "500": { "description": "The adoption could not be saved or DocuSign could not be reached" }
            }
          }
        },
        "/app/api/projects/{id}/notations": {
          "get": {
            "summary": "List a matter's notations",
            "description":
              "The notations opened on a matter the caller may see. Authorization: any \
               authenticated session; out-of-scope matter → 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The matter's notations", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "Open a notation on a matter",
            "x-mcp-tool": "create_notation",
            "description":
              "Opens a notation on an existing matter from a template. Send exactly one of \
               `template_code` or `draft_code`; both keys are rejected even when the values match. \
               The template is read from the \
               matter's own git repo, auto-saved as an immutable version, and the notation opens \
               pinned to it; a code absent from the repo falls back to the bundled firm catalog. \
               The client is resolved by email (a `client`-role Person is created on first sight \
               and attached to the matter). The first notation on a matter must be the engagement \
               that opens it (a retainer or an onboarding). This is the same command the lawyer \
               notation form funnels through. Authorization: the caller's `persons.role` must be \
               `lawyer` or `admin` (anonymous, `client`, and non-lawyer `clerk` callers are \
               rejected), and the caller must additionally participate in the matter — an \
               out-of-scope matter returns 404, never disclosing its existence (`admin` bypasses \
               the scope check).",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/CreateNotationRequest" }
              } }
            },
            "responses": {
              "200": { "description": "The unfinished Notation's id; no changes applied", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/CreateNotationResponse" }
              } } },
              "201": { "description": "The opened notation's id", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/CreateNotationResponse" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "400": { "description": "Validation failed — the body is not exactly one of template_code or draft_code, that code or client_email is blank, or delivery is invalid", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such matter (or it is outside the caller's scope), or no such template", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The client email already belongs to another person", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "422": { "description": "The template is not the required engagement, or it fails a blocking authoring rule", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The notation could not be opened (repo unconfigured or database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/projects/{id}/notation-inventory": {
          "get": {
            "summary": "List a matter's private notation inventory",
            "description":
              "Lists each notation's template code, workflow state, and respondent for a participating lawyer. Authorization: lawyer tier (lawyer, admin, or owner), and the caller must hold a firm-side participation row on the matter. Participation is required of every tier: owner and admin bypass project-scoping at route admission but not on matter content, so an unassigned owner or admin gets 404 like any other non-participant. A clerk is not lawyer tier and gets 403.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The private notation inventory", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not lawyer tier (a clerk or a client)", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or the caller holds no firm-side participation row on it", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/notation-answers": {
          "get": {
            "summary": "Read a Project's Notation Answers",
            "description": "Lists the latest Answer for each Notation and question, along with unanswered questions on the recorded questionnaire route. The caller must be lawyer tier and participate in the Project on the Firm side, including Owners and Admins.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "notation", "in": "query", "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "Notation Answer rows and the ids of Notations whose questionnaire route could not be verified", "content": { "application/json": { "schema": { "type": "object", "properties": {
                "rows": { "type": "array", "items": { "type": "object" } },
                "question_routes_unavailable": { "type": "array", "items": { "type": "string", "format": "uuid" } }
              } } } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "The caller is outside the lawyer tier" },
              "404": { "description": "The Project or selected Notation is unavailable to the caller" }
            }
          }
        },
        "/app/api/projects/{id}/finance": {
          "get": {
            "summary": "Read a Project's latest finance aggregate",
            "description":
              "The newest FinanceAggregate workflow result for the Project: `source` is `workflow`, every amount is whole cents, and `totals` plus `by_month`, `by_state`, `by_vertical` and `by_attorney` follow the fee waterfall (overhead off collected, attorney share of net, Lead and Rain Maker split of the firm share). Authorization: any authenticated session that can see the Project. A Project the caller cannot see, or one no run has stored a result for, returns a non-disclosing 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The latest finance aggregate", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, out of scope, or no run has stored a result", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/finance/run": {
          "post": {
            "summary": "Start a finance aggregate run",
            "description":
              "Starts one FinanceAggregate workflow run for the Project. The run reads `finance/<project code>/input.json` from object storage and stores the result for the finance read above. Authorization: lawyer tier, and the caller must participate in the matter (admin bypasses); an out-of-scope Project returns 404. `202 Accepted` carries the new run id.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "202": { "description": "The run was queued", "content": { "application/json": { "schema": {
                "type": "object",
                "required": ["run_id"],
                "properties": { "run_id": { "type": "string" } }
              } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not lawyer tier", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The run could not be queued", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "503": { "description": "No DBOS ingress is configured", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/drive-export": {
          "post": {
            "summary": "Start or follow this CD run's Drive Export",
            "description": "The CD run on a Project repository's `main` starts the Project's Drive Export and calls again until `status` is no longer `running`. Navigator copies the documents; the runner receives no document and no Drive credential. The Project, commit, and run come from the session, so the request has no body. Authorization: the Drive Export session that `POST /auth/ci/forgejo/drive-export-token` mints; any other session returns 403.",
            "responses": {
              "200": { "description": "Where the run stands", "content": { "application/json": { "schema": { "type": "object", "required": ["commit_sha", "status", "report"], "properties": {
                  "commit_sha": { "type": "string" },
                  "status": { "type": "string", "enum": ["running", "exported", "failed", "refused", "no_destination"] },
                  "report": { "type": "object", "properties": {
                    "copied": { "type": "integer" },
                    "unchanged": { "type": "integer" },
                    "purged": { "type": "integer", "description": "Purged documents deleted from Drive." },
                    "removed": { "type": "array", "items": { "type": "string" }, "description": "Documents still in Drive that the Project no longer lists." },
                    "failed": { "type": "array", "items": { "type": "string" }, "description": "Documents that did not reach Drive, each with its reason." },
                    "reason": { "type": "string", "description": "Why the run as a whole stopped." }
                  } }
                } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Not a Drive Export session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "The Project no longer exists", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/drive-export": {
          "get": {
            "summary": "Read a merge commit's Drive Export",
            "description": "The latest Drive Export recorded for one merge commit. Authorization: lawyer tier with firm-side access to the Project. Out of scope is `404`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "commit", "in": "query", "required": true, "schema": { "type": "string" }, "description": "The full merge commit id." }
            ],
            "responses": {
              "200": { "description": "The latest run for the commit", "content": { "application/json": { "schema": { "type": "object", "required": ["commit_sha", "status", "report"], "properties": {
                  "commit_sha": { "type": "string" },
                  "status": { "type": "string", "enum": ["running", "exported", "failed", "refused", "no_destination"] },
                  "report": { "type": "object", "properties": {
                    "copied": { "type": "integer" },
                    "unchanged": { "type": "integer" },
                    "purged": { "type": "integer", "description": "Purged documents deleted from Drive." },
                    "removed": { "type": "array", "items": { "type": "string" }, "description": "Documents still in Drive that the Project no longer lists." },
                    "failed": { "type": "array", "items": { "type": "string" }, "description": "Documents that did not reach Drive, each with its reason." },
                    "reason": { "type": "string", "description": "Why the run as a whole stopped." }
                  } }
                } } } } },
              "400": { "description": "`commit` is not a full commit id", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Not lawyer tier", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No visible Project, or no export recorded for the commit", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/events/main-push": {
          "post": {
            "summary": "Report a push to a Project repository's main",
            "description":
              "A Project repository's CI reports one push to `main`. Authorization: the document-scoped CI session that `project-gate.yml` (GitHub) or `.forgejo/workflows/cd.yml` (Forgejo) mints for exactly this Project; any other session, including a CI session for another Project, returns 403. The event is handed to the per-Project `project-slack` workflow object, which resolves the Project's private channel from its own row and posts one notice per `(short_sha, run_attempt)` with the owning Firm's Slack bot; a repeat of the same pair posts nothing new. A Firm that has not connected Slack is refused with 409 before anything is queued, so a dropped notice never reads as delivered. The body carries the run's mechanism fields and, optionally, the commit's one-line subject, which the notice shows as escaped plain text.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object",
              "required": ["short_sha", "run_url", "author_login", "gate", "run_attempt"],
              "additionalProperties": false,
              "properties": {
                "short_sha": { "type": "string", "description": "7 to 40 lowercase hex characters" },
                "run_url": { "type": "string", "format": "uri", "description": "The GitHub or Forgejo Actions run, https" },
                "author_login": { "type": "string", "description": "The pusher's GitHub or Forgejo login" },
                "gate": { "type": "string", "enum": ["pass", "fail"] },
                "publish": { "type": "string", "enum": ["pass", "fail", "skipped"], "description": "Absent when the gate reports before the publish half has run" },
                "run_attempt": { "type": "integer", "minimum": 1 },
                "subject": { "type": "string", "maxLength": 512, "description": "The commit's subject line, one line; rendered as escaped plain text and truncated to about 120 characters" }
              }
            } } } },
            "responses": {
              "202": { "description": "The notice was queued", "content": { "application/json": { "schema": {
                "type": "object",
                "required": ["queued"],
                "properties": { "queued": { "type": "boolean" } }
              } } } },
              "400": { "description": "A field is malformed", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Not the document-scoped CI session for this Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The Project's Firm has not connected Slack, or this deployment cannot unseal Firm credentials; `outcome` carries the integration slug and nothing was queued", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The notice could not be queued", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "503": { "description": "No DBOS ingress is configured", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/events/pull-request": {
          "post": {
            "summary": "Report a pull request in a Project repository",
            "description":
              "A Project repository's CI reports one pull-request run. Authorization: the document-scoped CI session minted for exactly this Project; any other session returns 403. The first report of a pull request posts one message to the Project's recorded private channel with the owning Firm's Slack bot; every later report of the same `number` edits that message in place. Each Pointer the pull request makes `visibility: client` is called out on its own line as a client release. The door never creates the channel: a Project without one, or whose Firm has not connected Slack, is refused with 409.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object",
              "required": ["number", "title", "url", "author_login", "stage"],
              "additionalProperties": false,
              "properties": {
                "number": { "type": "integer", "minimum": 1 },
                "title": { "type": "string", "maxLength": 512, "description": "One line; rendered as escaped plain text" },
                "url": { "type": "string", "format": "uri", "description": "The pull request, https" },
                "author_login": { "type": "string", "description": "The author's GitHub or Forgejo login" },
                "stage": { "type": "string", "enum": ["checks_passed", "checks_failed", "merged", "closed"] },
                "pointers": { "type": "array", "maxItems": 50, "items": {
                  "type": "object",
                  "required": ["slug", "visibility"],
                  "additionalProperties": false,
                  "properties": {
                    "slug": { "type": "string", "description": "The Pointer's path below blobs/, without .yaml" },
                    "visibility": { "type": "string", "enum": ["internal", "client"] },
                    "client_release": { "type": "boolean", "description": "The pull request makes this Pointer visibility client" }
                  }
                } }
              }
            } } } },
            "responses": {
              "200": { "description": "The notice was posted or edited", "content": { "application/json": { "schema": {
                "type": "object",
                "required": ["outcome"],
                "properties": { "outcome": { "type": "string", "enum": ["posted", "updated"] } }
              } } } },
              "400": { "description": "A field is malformed", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Not the document-scoped CI session for this Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such Project", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The Project has no private channel, or its Firm has not connected Slack; nothing was sent", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The notice record could not be read or written", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "502": { "description": "Slack did not accept the notice", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/notations/{id}": {
          "get": {
            "summary": "Get one notation",
            "description":
              "One notation, scoped by its matter. Authorization: any authenticated session; a \
               notation whose matter the caller does not participate in returns a non-disclosing \
               404 (Owner/Admin see all).",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The notation", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such notation, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/notations/{id}/review-documents": {
          "get": {
            "summary": "List a notation's review drafts",
            "description":
              "The review drafts rendered on a notation (firm work product). Authorization: lawyer \
               or admin, and the caller must participate in the notation's matter (out-of-scope → \
               404).",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The review drafts", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such notation, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/notations/{id}/answers": {
          "get": {
            "summary": "Read a notation's filed answers",
            "description":
              "Returns the filed answer values and source provenance, which are firm work product. Authorization: lawyer tier (lawyer, admin, or owner), and the caller must hold a firm-side participation row on the notation's matter. Participation is required of every tier: owner and admin bypass project-scoping at route admission but not on matter content, so an unassigned owner or admin gets 404, as does an unknown notation. A clerk is not lawyer tier and gets 403.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The notation's filed answers", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not lawyer tier (a clerk or a client)", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such notation, or the caller holds no firm-side participation row on its matter", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "Answer a notation's current questionnaire step",
            "x-mcp-tool": "answer_notation",
            "description":
              "Records an answer to the step the notation's questionnaire is currently asking, \
               attributed to the acting lawyer (the notation's bound Person stays the respondent). \
               The questionnaire advances one step at a time: `question_code` must match the step \
               being asked — an out-of-order answer is rejected with `409 question_mismatch` \
               carrying the expected code. Returns where the questionnaire is next: another \
               question to collect, or `complete`. This is the machine/lawyer surface; the \
               client-facing self-serve intake (the magic-link walk) is a separate flow, not this \
               REST path. Authorization: the caller's `persons.role` must be `lawyer` or \
               `admin` (anonymous, `client`, and non-lawyer `clerk` callers are rejected), and the \
               caller must additionally participate in the notation's matter — an out-of-scope or \
               unknown notation returns 404, never disclosing it (`admin` bypasses the scope check).",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/AnswerStepRequest" }
              } }
            },
            "responses": {
              "200": { "description": "The questionnaire's next step (a question, or complete)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/NotationStep" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such notation, or it is outside the caller's scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The answer names a different step than the one being asked, or the questionnaire is already complete", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "422": { "description": "The question is not answerable through this door (not client-facing, or not flagged for re-collection)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The answer could not be recorded (runtime or database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/notations/{id}/request-changes": {
          "post": {
            "summary": "Send a notation back to its client for changes",
            "description":
              "Sends a notation parked at `lawyer_review` back to its client for changes: records the \
               flagged answer codes (and an optional note) and fires the `changes_requested` \
               transition — the REST mirror of the lawyer request-changes control, converging on the \
               same command. `204 No Content` on success. Authorization: the caller's `persons.role` \
               must be `lawyer` or `admin`, and the caller must participate in the notation's matter \
               — an out-of-scope or unknown notation returns 404 (`admin` bypasses the scope check).",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["flagged"],
                  "properties": {
                    "flagged": {
                      "type": "array",
                      "items": { "type": "string" },
                      "description": "The question codes to send back for re-collection"
                    },
                    "note": { "type": "string", "description": "An optional note to the client" }
                  }
                }
              } }
            },
            "responses": {
              "204": { "description": "The notation was sent back for changes" },
              "400": { "description": "No answer was flagged, a flagged question is off-route, or completed questionnaire authority is unavailable", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such notation, or the caller does not participate in its matter", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The notation is not awaiting review", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The change request could not be recorded", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/notations/{id}/reask": {
          "post": {
            "summary": "Resubmit a re-collected notation for review",
            "description":
              "Resubmits a notation parked at re-collection: every flagged question must carry a \
               non-empty re-collected value in `answers` (keyed by bare question code), each is \
               written and the `intake_resubmitted` transition fires — the REST mirror of the lawyer \
               reask control, converging on the same command. `204 No Content` on success. \
               Authorization: the caller's `persons.role` must be `lawyer` or `admin`, and the \
               caller must participate in the notation's matter — an out-of-scope or unknown \
               notation returns 404 (`admin` bypasses the scope check).",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["answers"],
                  "properties": {
                    "answers": {
                      "type": "object",
                      "additionalProperties": { "type": "string" },
                      "description": "Re-collected values keyed by bare question code"
                    }
                  }
                }
              } }
            },
            "responses": {
              "204": { "description": "The notation was resubmitted for review" },
              "400": { "description": "A flagged answer is blank or off-route, a correction changes the question chain, or completed questionnaire authority is unavailable; a fresh intake may be required", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such notation, or the caller does not participate in its matter", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The notation is not awaiting re-collection", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The re-collection could not be resubmitted", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/notations/{id}/intake": {
          "post": {
            "summary": "Email a notation's client their self-serve intake link",
            "description":
              "Sends the notation's bound client the secure magic link that backs their self-serve \
               intake walk, ensuring the client participates in the matter first. Email delivery is \
               best-effort — a send failure is logged, not surfaced, since the link is idempotent \
               and can be re-sent — so `200` reports the link was dispatched to the returned \
               recipient. Same command the lawyer form drives. Authorization: the caller's \
               `persons.role` must be `lawyer` or `admin` (anonymous, `client`, and non-lawyer \
               `clerk` callers are rejected), and the caller must additionally participate in the \
               notation's matter — an out-of-scope or unknown notation returns 404, never \
               disclosing it (`admin` bypasses the scope check).",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The intake link was dispatched", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/SendIntakeResponse" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such notation, or it is outside the caller's scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The notation has no client to send an intake link to", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The intake could not be dispatched (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/notations/{id}/retirement": {
          "post": {
            "summary": "Retire an unrendered Notation draft and preserve its history",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The retired Notation and its state", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/NotationLifecycleResponse" }
              } } },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "No such Notation or no firm-side Project participation" },
              "409": { "description": "The Notation is past intake, has a document or signature, or has an unfinished operation" }
            }
          }
        },
        "/app/api/notations/{id}/supersession": {
          "post": {
            "summary": "Supersede a Notation with no envelope out, keeping its history",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The superseded Notation and when it was superseded" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Lawyer tier required" },
              "404": { "description": "No such Notation or no firm-side Project participation" },
              "409": { "description": "An envelope is recorded on the Notation and must be voided first, or it was signed" }
            }
          }
        },
        "/app/api/notations/{id}/approval": {
          "post": {
            "summary": "Approve a notation parked at lawyer_review",
            "description":
              "The attorney approves a notation parked at `lawyer_review`: re-assembles the reviewed \
               document (template + custom clauses, or a filled government AcroForm) and fires the \
               `approved` transition so the worker renders and persists its PDF, parking at the \
               generate-PDF step. Signature dispatch is a separate action. DBOS returns 202 when the \
               approval for the current review revision is queued. A repeated approval reconciles a stale \
               Notation state with the workflow when the PDF is available. Same command the lawyer \
               review screen drives. Authorization: the caller's `persons.role` must be lawyer \
               `lawyer` or `admin` (anonymous, `client`, and non-lawyer `clerk` callers are \
               rejected), and the caller must additionally participate in the notation's matter — \
               an out-of-scope or unknown notation returns 404 (`admin` bypasses the scope check).",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The notation's workflow state after approval", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/NotationLifecycleResponse" }
              } } },
              "202": { "description": "The approval run is queued or rendering", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/NotationLifecycleResponse" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such notation, or it is outside the caller's scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The workflow is outside Lawyer Review or its approval run requires recovery", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "422": { "description": "A government form could not be prepared (missing blank, pin mismatch, or mis-mapped field)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The approval could not be recorded (runtime, storage, or database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/notations/{id}/signature": {
          "post": {
            "summary": "Dispatch a notation's document for signature",
            "description":
              "Requires an approved, rendered PDF. Pass `prepare: true` to record a provider draft. \
               Dispatch records the draft ID, fires `pdf_persisted`, and sends that envelope. \
               A dispatch retry reconciles the recorded envelope with its provider by ID. \
               Returns the workflow state and the provider's signature request id (which the \
               inbound completion webhook correlates back to this notation). Same command the \
               lawyer form drives. Authorization: the caller's `persons.role` must be `lawyer` \
               or `admin` (anonymous, `client`, and non-lawyer `clerk` callers are rejected), and \
               the caller must additionally participate in the notation's matter — an out-of-scope \
               or unknown notation returns 404 (`admin` bypasses the scope check).",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The envelope was dispatched (or already out)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/NotationSignatureResponse" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such notation, or it is outside the caller's scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The approved PDF is unavailable or the workflow requires recovery", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The envelope could not be dispatched (provider, storage, or database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          },
          "get": {
            "summary": "Read a notation's envelope status",
            "description":
              "Read-only status of the notation's signature envelope: the provider, the envelope-wide \
               lifecycle state, and each declared signer's own step. Reads the signature record stamped by \
               the inbound webhook and asks the provider to distinguish a draft, sent, or terminal envelope \
               while the record is requested. Same \
               authorization as the dispatch `POST` (lawyer/admin + matter scope; out-of-scope or unknown \
               is 404). A notation that has never been prepared or sent answers 200 with nulls and an empty \
               signer list. With placements=true, an existing Firm DocuSign draft includes a separate \
               read-only placement snapshot.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } },
              { "name": "placements", "in": "query", "schema": { "type": "boolean", "default": false } }
            ],
            "responses": {
              "200": { "description": "The envelope's status (or its absence)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/NotationSignatureStatusResponse" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such notation, or it is outside the caller's scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The status could not be read (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/review-documents/{id}/comments": {
          "post": {
            "summary": "Add an anchored comment to a review document",
            "description":
              "Adds one anchored comment to a review document (a ProseMirror range plus the text it \
               covered) and folds it into the matter's privileged conversation log. This is the \
               client-writable review surface, so — unlike every other write here — any \
               authenticated caller is admitted, and the door then enforces **client-lens** matter \
               scope: the caller must participate in the document's matter through the client side \
               (the same gate the read-only review surface uses), so a firm-side-only lawyer or a \
               non-participant receives 404, and a still-draft document is never disclosed. The \
               comment's `direction` in the conversation log is derived from the caller's role (a \
               client's comment is inbound, a lawyer/admin comment outbound); a Clerk has no \
               review-comment capability and is refused.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/AddReviewCommentRequest" }
              } }
            },
            "responses": {
              "201": { "description": "The created comment and its conversation-log spine row", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/AddReviewCommentResponse" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "400": { "description": "Validation failed — blank body or invalid anchor range", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such (client-visible, non-draft) review document, or the caller can't author here", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The comment could not be recorded (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/documents/{id}/deletion-requests": {
          "post": {
            "summary": "Request a document's deletion",
            "description":
              "A matter participant (typically the client) asks for a document to be deleted. This \
               only records a `pending` request — a lawyer/admin must later authorize the actual \
               expunge; nothing is deleted here. Client-writable like the review surface: any \
               authenticated caller is admitted, then the door enforces **client-lens** matter \
               scope (the caller must participate in the document's matter through the client \
               side), so a firm-side-only lawyer or a non-participant receives 404. Idempotent: a \
               second ask while one is already pending returns the existing request (`200`); a \
               fresh request is `201`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "201": { "description": "A fresh pending deletion request was recorded", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/DeletionRequestResponse" }
              } } },
              "200": { "description": "A pending deletion request already existed (idempotent)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/DeletionRequestResponse" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated, but the session has no linked person to attribute the request to", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such document, or it is outside the caller's scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The request could not be recorded (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/notations/{id}/clauses": {
          "post": {
            "summary": "Append a custom clause to a notation's document",
            "description":
              "Appends one firm-authored clause to a notation's document; the clause is spliced into \
               the assembled body at render time (after the template, in append order). Same store \
               command the lawyer clause form drives. Authorization: the caller's `persons.role` \
               must be `lawyer` or `admin` (anonymous, `client`, and non-lawyer `clerk` \
               callers are rejected), and the caller must additionally participate in the \
               notation's matter — an out-of-scope or unknown notation returns 404 (`admin` \
               bypasses the scope check).",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/AddClauseRequest" }
              } }
            },
            "responses": {
              "201": { "description": "The appended clause", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/AddClauseResponse" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "400": { "description": "Validation failed — the clause body is blank", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such notation, or it is outside the caller's scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The clause could not be appended (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/notations/{id}/clauses/{clause_id}": {
          "patch": {
            "summary": "Edit a notation clause",
            "description":
              "Replaces one clause's body. Lawyer-tier only and matter-scoped; the clause must belong \
               to the notation in the path (else 404), and a blank body is rejected (400). Same \
               store command the lawyer clause form drives.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } },
              { "name": "clause_id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/AddClauseRequest" }
              } }
            },
            "responses": {
              "200": { "description": "The edited clause", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/AddClauseResponse" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "400": { "description": "Validation failed — the clause body is blank", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such clause on that notation, or the notation is out of scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The clause could not be edited (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          },
          "delete": {
            "summary": "Remove a notation clause",
            "description":
              "Deletes one clause from a notation's document. Lawyer-tier only and matter-scoped; the \
               clause must belong to the notation in the path. `204 No Content` on success.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } },
              { "name": "clause_id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "204": { "description": "The clause was removed" },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such clause on that notation, or the notation is out of scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The clause could not be removed (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/notations/{id}/clauses/{clause_id}/move": {
          "post": {
            "summary": "Reorder a notation clause",
            "description":
              "Swaps a clause with its neighbour in render order (`direction: up|down`; a move at the \
               ends is an idempotent no-op). Lawyer-tier only and matter-scoped; the clause must \
               belong to the notation in the path. `204 No Content`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } },
              { "name": "clause_id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/MoveClauseRequest" }
              } }
            },
            "responses": {
              "204": { "description": "The clause order was updated (or unchanged at an end)" },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such clause on that notation, or the notation is out of scope", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The clause could not be reordered (database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/projects/{id}/contract-review": {
          "post": {
            "summary": "Upload a contract for playbook review",
            "description":
              "Uploads an inbound third-party contract for deviation review as `multipart/form-data`: \
               either a `file` part (the contract) or a `text` part (the pasted contract). Opens a \
               contract-review notation, files the contract, runs the deviation analysis \
               against the client company's playbook, and lands the matter at `lawyer_review`. Same \
               command the lawyer/portal upload form drives. Client-writable: a matter's client may \
               submit their own contract, or the firm may — so any authenticated caller is admitted, \
               and the door enforces matter scope through either lens (lawyer or client); a \
               non-participant receives 404. If the company has no playbook on file yet, returns \
               422.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "multipart/form-data": {
                "schema": {
                  "type": "object",
                  "properties": {
                    "file": { "type": "string", "format": "binary", "description": "The contract file (preferred over `contract_text`)." },
                    "contract_text": { "type": "string", "description": "The pasted contract text, used when no file is given." }
                  }
                }
              } }
            },
            "responses": {
              "201": { "description": "The created contract review", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ContractReviewResponse" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "The session has no linked person to attribute the contract to", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "400": { "description": "Malformed multipart, or neither a file nor non-empty text was provided", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such project, or the caller does not participate in it", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "422": { "description": "The client company has no contract-review playbook on file", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The review could not be run (runtime, reviewer, or database error)", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/contract-reviews/{id}": {
          "get": {
            "summary": "Get one inbound-contract review",
            "description":
              "One inbound-contract review, scoped to its matter. Authorization: lawyer or admin, \
               and the caller must participate in the review's matter (out-of-scope → 404).",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The contract review", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such review, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/contract-reviews/{id}/findings/{idx}": {
          "post": {
            "summary": "Save an attorney's decision on a review finding",
            "description":
              "Saves the attorney's edits and accept/reject decision on one finding of an inbound \
               contract review, recording the decision to the immutable audit trail — the REST \
               mirror of the review surface, converging on the same command. `204 No Content` on \
               success. Authorization: lawyer or admin, and the caller must participate in the \
               review's matter (out-of-scope → 404). A closed review is `409`; an out-of-range \
               finding index is `404`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "idx", "in": "path", "required": true, "schema": { "type": "integer", "minimum": 0 } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["accept"],
                  "properties": {
                    "accept": { "type": "boolean", "description": "Accept (true) or reject (false) the finding for delivery" },
                    "severity": { "type": "string", "enum": ["low", "medium", "high"] },
                    "suggested_redline": { "type": "string" },
                    "attorney_note": { "type": "string" }
                  }
                }
              } }
            },
            "responses": {
              "204": { "description": "The decision was recorded" },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such review/finding, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The review is closed", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The decision could not be saved", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/contract-reviews/{id}/summary": {
          "post": {
            "summary": "Edit a contract review's risk summary",
            "description":
              "Edits the risk summary of an inbound contract review — the REST mirror of the review \
               surface, converging on the same command. `204 No Content` on success. Authorization: \
               lawyer or admin, and the caller must participate in the review's matter (out-of-scope \
               → 404).",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["risk_summary"],
                  "properties": { "risk_summary": { "type": "string" } }
                }
              } }
            },
            "responses": {
              "204": { "description": "The summary was saved" },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such review, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The summary could not be saved", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/contract-reviews/{id}/approve": {
          "post": {
            "summary": "Approve a contract review and deliver the memo",
            "description":
              "Assembles the review memo from the signed-off findings and risk summary, files it \
               into the matter, and drives the workflow to completion — the REST mirror of the \
               review surface, converging on the same command. `204 No Content` on success. \
               Authorization: lawyer or admin, and the caller must participate in the matter. Not at \
               the review gate is `409`; approving before every finding has an accept/reject \
               decision is `422`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "204": { "description": "The memo was delivered and the review approved" },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such review, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The review is not at the approval gate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "422": { "description": "Not every finding has been acted on", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The memo could not be delivered", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/contract-reviews/{id}/reject": {
          "post": {
            "summary": "Reject a contract review without a memo",
            "description":
              "Rejects an inbound contract review without producing a memo — the REST mirror of the \
               review surface, converging on the same command. `204 No Content` on success. \
               Authorization: lawyer or admin, and the caller must participate in the matter. Not at \
               the review gate is `409`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "204": { "description": "The review was rejected" },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such review, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The review is not at the reject gate", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The review could not be rejected", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/document-index": {
          "get": {
            "summary": "Read a matter's document index",
            "description": "One row per live document and Communication: version, digest, kind, slug, visibility, document date, source roles, page count, a summary of at most 300 characters, and key fields. A client sees only client-visible rows, and no summary drawn from an internal transcript. Authorization: any authenticated session; out-of-scope matter → 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "kind", "in": "query", "required": false, "schema": { "type": "string" } },
              { "name": "since", "in": "query", "required": false, "schema": { "type": "string", "format": "date" } },
              { "name": "until", "in": "query", "required": false, "schema": { "type": "string", "format": "date" } }
            ],
            "responses": {
              "200": { "description": "The index, oldest document first", "content": { "application/json": { "schema": { "type": "object", "required": ["documents"], "properties": { "documents": { "type": "array", "items": { "type": "object" } } } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/document-index/refresh": {
          "post": {
            "summary": "Ask for a matter's documents to be read again",
            "description": "Requests a reading of every stale document, or of every document with `all`. The background job answers the request. `dry_run` names the documents and changes nothing. Authorization: lawyer tier with the Firm lens on the matter; otherwise 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "additionalProperties": false,
              "properties": { "all": { "type": "boolean", "default": false }, "dry_run": { "type": "boolean", "default": false } }
            } } } },
            "responses": {
              "200": { "description": "A dry run: the documents a refresh would read", "content": { "application/json": { "schema": { "type": "object" } } } },
              "202": { "description": "The documents the job will read", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Not a lawyer-tier session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/document-index/search": {
          "post": {
            "summary": "Search a matter's documents by meaning",
            "description": "Returns the passages closest to a question, with slug, version, page, character offsets, and a short excerpt. With `words` the search is hybrid: each passage scores 1/(60 + rank) in the ranking by meaning and in the ranking by words, and the two add. Only the embedding model the Firm has chosen reads the question. A client searches only client-visible text. Authorization: any authenticated session; out-of-scope matter → 404.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["question"], "additionalProperties": false,
              "properties": {
                "question": { "type": "string", "minLength": 1, "maxLength": 1000 },
                "words": { "type": ["string", "null"], "maxLength": 1000 },
                "limit": { "type": ["integer", "null"], "minimum": 1, "maximum": 25, "default": 10 }
              }
            } } } },
            "responses": {
              "200": { "description": "The passages, best first", "content": { "application/json": { "schema": { "type": "object", "required": ["hits"], "properties": { "hits": { "type": "array", "items": { "type": "object" } } } } } } },
              "400": { "description": "The question is empty or too long", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The Firm has chosen no embedding model", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "502": { "description": "The embedding model did not answer", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "503": { "description": "The deployment has no document models", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents": {
          "get": {
            "summary": "List a matter's documents",
            "description":
              "The documents filed on a matter. A client sees only client-visible documents \
               (internal work product is filtered out); the firm sees them all. A soft-deleted \
               document is left out unless a lawyer-lens caller sends `include_deleted=true`, which \
               adds `deleted_at`, `purge_after`, `deleted_by_person_id`, and `deleted_commit_sha` to \
               those rows; a client never sees one. Authorization: any \
               authenticated session; out-of-scope matter → 404. With `firm_inventory=true`, the caller \
               must have the Firm lens and the response wraps the complete active inventory in `documents`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "include_deleted", "in": "query", "required": false, "schema": { "type": "boolean" }, "description": "Include soft-deleted documents. Ignored for a client lens or Firm inventory." },
              { "name": "firm_inventory", "in": "query", "required": false, "schema": { "type": "boolean" }, "description": "Require Firm access and return only active document revisions." }
            ],
            "responses": {
              "200": { "description": "The matter's documents", "content": { "application/json": { "schema": { "oneOf": [
                { "type": "array", "items": { "type": "object" } },
                { "type": "object", "required": ["documents"], "properties": {
                  "documents": { "type": "array", "items": { "type": "object" } }
                } }
              ] } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "File a document into a matter",
            "description":
              "Files a document into a matter — the REST mirror of the lawyer upload control, \
               converging on the same command. The browser uploads via multipart; this door takes \
               the bytes base64-encoded. `201 Created` with a source-safe revision pointer, or \
               `200 OK` when an identical retry changes nothing. Authorization: \
               lawyer or admin, and the caller must participate in the matter (out-of-scope → 404). \
               A blank filename, a missing or blank `kind`, undecodable base64, or a `kind` \
               outside the accepted set is `400`. `kind` is required and must be one of the \
               documented enum values. Uploads over 25 MiB are refused with `400 \
               document_too_large`. A supplied `slug` must retain the filename extension or the \
               request is refused with `400 invalid_slug`. `visibility` defaults to internal work product; pass \
               `\"client\"` to make it client-visible.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["filename", "content_base64", "kind"],
                  "properties": {
                    "filename": { "type": "string" },
                    "content_base64": { "type": "string", "description": "Base64-encoded file bytes" },
                    "content_type": { "type": "string" },
                    "slug": { "type": "string", "description": "Stable document identity; defaults to filename" },
                    "kind": {
                      "type": "string",
                      "description": "Required asset-lane document classification (`rules::kind::Kind` values valid for `Lane::Asset`). A missing or blank value is refused with `400 kind_required`; a value outside this set is refused with `400 invalid_kind`. Both messages name the accepted values; nothing is silently coerced to `unclassified`.",
                      "enum": ["letter", "filing", "will", "trust", "directive", "agreement", "pleading", "declaration", "affidavit", "onboarding", "offboarding", "memo", "resume", "trial_prep", "transcript", "inbound_contract", "certificate_of_naturalization", "exhibit", "order", "closed_repository", "invoice", "receipt", "unclassified"]
                    },
                    "visibility": { "type": "string", "enum": ["client", "internal"] },
                    "description": { "type": "string" },
                    "folder": { "type": "string", "description": "The folder the document is filed in (LAW-241): a standard matter folder or one the Project laid out for itself, as a relative path below `documents/`. A name that cannot be a folder (empty or dot components, surrounding spaces, a backslash, a reserved top-level name) is refused with `400 invalid_folder` and writes nothing." },
                    "signing": { "$ref": "#/components/schemas/DocumentSigning" },
                    "envelope_id": { "type": "string", "format": "uuid",
                      "description": "Required for DocuSign-signed onboarding. Verified as completed in the Firm account." },
                    "notarization": { "type": "array", "items": { "$ref": "#/components/schemas/DocumentNotarization" } }
                  }
                }
              } }
            },
            "responses": {
              "200": { "description": "An identical retry returned the existing revision pointer", "content": { "application/json": {
                "schema": { "type": "object" }
              } } },
              "201": { "description": "The document revision was filed and its pointer returned", "content": { "application/json": {
                "schema": { "type": "object", "required": ["kind", "visibility", "current_version"], "properties": {
                  "kind": { "type": "string" },
                  "visibility": { "type": "string", "enum": ["client", "internal"] },
                  "current_version": { "type": "object", "required": ["version", "asset_id", "created_at", "sha256", "size_bytes"] },
                  "previous_version": { "type": "string", "format": "uuid" },
                  "signing": { "$ref": "#/components/schemas/DocumentSigning" },
                  "notarization": { "type": "array", "items": { "$ref": "#/components/schemas/DocumentNotarization" } }
                } }
              } } },
              "400": { "description": "Blank filename, missing or blank `kind` (error `kind_required`), undecodable base64, an unaccepted `kind` (error `invalid_kind`), or a document over 25 MiB (error `document_too_large`, with maximum and received byte counts). Both kind errors name the accepted values.", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The document could not be filed — a storage or database fault, never a rejected field", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents/upload-session": {
          "post": {
            "summary": "Open (or resume) a resumable streaming upload session",
            "description":
              "Opens a streaming upload for media beyond the buffered door's cap: the declared \
               size and SHA-256 of the whole file arrive up front, the bytes follow as base64 \
               chunks against the enforced chunk size. Re-declaring an identical file (same \
               project, filename, size, and digest) adopts the standing session instead of \
               starting a second one, so a dropped run resumes where it left off. The session id \
               the later chunk, status, and completion calls present in their bodies never rides \
               in a URL. Authorization: lawyer or admin participating in the matter \
               (out-of-scope → 404). A declared size above the streaming cap, a blank filename, \
               or an empty digest is 400.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["filename", "declared_size", "declared_sha256"],
                  "properties": {
                    "filename": { "type": "string" },
                    "slug": { "type": "string", "description": "Stable document identity; defaults to filename" },
                    "content_type": { "type": "string" },
                    "kind": { "type": "string", "description": "Asset-lane document classification (`rules::kind::Kind` values valid for `Lane::Asset`)" },
                    "visibility": { "type": "string", "enum": ["client", "internal"] },
                    "description": { "type": "string" },
                    "metadata": { "type": "object" },
                    "derived_from": { "type": "object", "description": "Exhibit provenance; raw uploads carry none" },
                    "transcript_quality": { "type": "string" },
                    "signing": { "$ref": "#/components/schemas/DocumentSigning" },
                    "envelope_id": { "type": "string", "format": "uuid",
                      "description": "Required for DocuSign-signed onboarding. Verified as completed in the Firm account." },
                    "notarization": { "type": "array", "items": { "$ref": "#/components/schemas/DocumentNotarization" } },
                    "folder": { "type": "string", "description": "The folder the document is filed in (LAW-241): a standard matter folder or one the Project laid out for itself, as a relative path below `documents/`. A name that cannot be a folder is refused with `400 invalid_folder` and opens no session." },
                    "declared_size": { "type": "integer", "description": "The byte size of the whole file, as the client counts it; at most the streaming cap" },
                    "declared_sha256": { "type": "string", "description": "Lowercase hex SHA-256 of the whole file, as the client hashed it" }
                  }
                }
              } }
            },
            "responses": {
              "200": { "description": "An identical re-declaration adopted the standing session", "content": { "application/json": { "schema": { "type": "object" } } } },
              "201": { "description": "The session stands open with its chunk contract", "content": { "application/json": { "schema": { "type": "object", "required": ["id", "chunk_size", "received_bytes", "declared_size", "complete", "expires_at"], "properties": {
                "id": { "type": "string", "format": "uuid" },
                "chunk_size": { "type": "integer" },
                "received_bytes": { "type": "integer" },
                "declared_size": { "type": "integer" },
                "complete": { "type": "boolean" },
                "expires_at": { "type": "string", "format": "date-time" }
              } } } } },
              "400": { "description": "Blank filename, empty digest, or a declared size above the streaming cap", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents/upload-session/chunk": {
          "post": {
            "summary": "Stage one chunk of a streaming upload",
            "description":
              "Stages one base64-encoded chunk at exactly the offset the session counts. The \
               session id arrives in the body, never the path. The route's request cap is one \
               chunk plus its JSON envelope — never the whole file. The response is the session \
               status, so the client resumes from the acknowledged count: 200 for an applied \
               chunk or an idempotent replay of the last one, 409 when the chunk is not the one \
               the offset names, 410 when the session expired, 404 for a foreign or finished \
               session. Authorization: lawyer or admin participating in the matter.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["session_id", "offset", "content_base64"],
                  "properties": {
                    "session_id": { "type": "string", "format": "uuid" },
                    "offset": { "type": "integer" },
                    "content_base64": { "type": "string", "description": "Base64-encoded chunk bytes" }
                  }
                }
              } }
            },
            "responses": {
              "200": { "description": "The chunk is applied (or replayed idempotently); the body is the session status", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, out of scope, or the session is foreign or finished", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The chunk is not the one the offset names; the body names the offset the session stands at", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "410": { "description": "The session expired between calls; open a new one", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "413": { "description": "The request body exceeds one chunk plus its JSON envelope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents/upload-session/status": {
          "post": {
            "summary": "Read a streaming upload session's resume point",
            "description":
              "The resume probe: a client that lost its connection reads the acknowledged byte \
               count from here instead of restarting a file it cannot re-fetch. The session id \
               rides in the body, never the path. 404 for a foreign, finished, or never-opened \
               session. Authorization: lawyer or admin participating in the matter.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["session_id"],
                  "properties": { "session_id": { "type": "string", "format": "uuid" } }
                }
              } }
            },
            "responses": {
              "200": { "description": "Where the upload stands: the chunk size and the acknowledged byte count", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, out of scope, or a foreign, finished, or never-opened session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents/upload-session/complete": {
          "post": {
            "summary": "File the completed streaming upload as a document revision",
            "description":
              "Verifies the staged bytes against the declared digest and files the document \
               through the ordinary revision ingest; the session id arrives in the body, never \
               the path. The response is the same source-safe pointer the buffered door returns: \
               201 for a new revision and 200 for an identical one. 409 until every byte has \
               arrived; 422 when the staged bytes hash to something other than the declared \
               digest (the session is removed, so a retry starts clean); 404 for a foreign, \
               finished, or never-opened session. Authorization: lawyer or admin participating \
               in the matter.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["session_id"],
                  "properties": { "session_id": { "type": "string", "format": "uuid" } }
                }
              } }
            },
            "responses": {
              "200": { "description": "An identical retry returned the existing revision pointer", "content": { "application/json": { "schema": { "type": "object" } } } },
              "201": { "description": "The document revision was filed and its pointer returned", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, out of scope, or a foreign, finished, or never-opened session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The session has not received every declared byte", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "410": { "description": "The session expired between calls", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "422": { "description": "The staged bytes do not hash to the declared digest; the session is removed so a retry starts clean", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/conflicts/check": {
          "post": {
            "summary": "Record a pre-intake Conflict Check",
            "description": "A signed-in lawyer searches the selected Firm's People, Entities, Project participations, References, and Relationship Log. The receipt records the actor, inputs, source coverage, and ranked matches.",
            "requestBody": {
              "required": true,
              "content": { "application/json": { "schema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                  "firm_id": { "type": "string", "format": "uuid" },
                  "query": {
                    "type": "object",
                    "required": ["names"],
                    "properties": {
                      "names": { "type": "array", "items": { "type": "string" } },
                      "aliases": { "type": "array", "items": { "type": "string" } },
                      "emails": { "type": "array", "items": { "type": "string" } }
                    }
                  }
                }
              } } }
            },
            "responses": {
              "200": { "description": "Recorded check, with any matches requiring lawyer review" },
              "400": { "description": "Query or Firm selection required" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller cannot screen the Firm" },
              "503": { "description": "The check could not complete" }
            }
          }
        },
        "/app/api/inbox/plan-first-contact/draft": {
          "post": {
            "summary": "Reserve or record an unsent Legal Plan booking reply",
            "description": "The reviewing lawyer reserves one Gmail draft attempt, then records that attempt and the draft ID. A recorded draft starts the consultation follow-up clock. No reply is sent.",
            "requestBody": {
              "required": true,
              "content": { "application/json": { "schema": {
                "type": "object",
                "required": ["id"],
                "properties": {
                  "id": { "type": "string", "format": "uuid" },
                  "attempt": { "type": "string", "format": "uuid" },
                  "gmail_draft_id": { "type": "string" }
                }
              } } }
            },
            "responses": {
              "200": { "description": "Draft attempt reservation or recorded receipt" },
              "400": { "description": "Invalid receipt" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is outside the signed-in lawyer scope" },
              "404": { "description": "No such first contact for this caller" }
            }
          }
        },
        "/app/api/inbox/plan-first-contact/reconcile": {
          "post": {
            "summary": "Reconcile Legal Plan consultation bookings and due follow-ups",
            "description": "Checks the signed-in lawyer's verified primary Calendar for confirmed consultation bookings with the member. Returns matched contact IDs, due follow-ups, and whether Calendar coverage was available.",
            "responses": {
              "200": { "description": "Booking and follow-up reconciliation report" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller is outside the signed-in lawyer scope" }
            }
          }
        },
        "/app/api/inbox/unprocessed": {
          "get": {
            "summary": "List the unprocessed inbox backlog",
            "description": "The unprocessed lawyer-mailbox messages the caller's firms can see, oldest first, each with the route the classifier assigns right now (`nef`, `claims_agent`, `chambers`, or `other`), the label a lawyer reads, and the exact marker the classifier matched. The message body never leaves the server. Authorization: the Owner sees every firm; lawyers, clerks, and admins their firms.",
            "responses": {
              "200": { "description": "The unprocessed backlog", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not lawyer tier", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "A database fault, never a rejected field", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/inbox/process": {
          "post": {
            "summary": "Show one message's plan, or record the classified route",
            "description":
              "One constant-path door for `inbox process` — the parsed message id is body data, \\
               never URL material. With `apply` false the body only names the message: the response \\
               is its classification — the route a fresh run assigns now, its label, the marker it \\
               matched — plus what a previous process run recorded (`recorded_route`, `recorded_at`); \\
               nothing is written. With `apply` true the message is classified server-side from the \\
               same transport facts the SendGrid webhook sees — a client never posts a route — and \\
               the route and processing time are recorded; the response adds the best-effort Slack \\
               notice outcome (`notified`, `no_project`, `no_channel`, `provider_unavailable`), and \\
               a notice failure never fails the recording. Idempotent: a re-run overwrites with the \\
               same truth and sets `already_recorded`. A missing message and a firm outside the \\
               caller's membership are both 404 so the door never discloses a conversation. The \\
               message body never leaves the server. Nothing is sent and no Gmail label is changed \\
               here; the CLI archives the Gmail copy itself after applying.",
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["message"],
                  "properties": {
                    "message": { "type": "string", "format": "uuid",
                                 "description": "The inbox message to plan or record" },
                    "apply": { "type": "boolean", "default": false,
                               "description": "False serves the plan only; true records the classification" },
                    "kind": { "type": "string",
                              "description": "Asset-lane kind an attributed, non-NEF message's attachments file under as internal documents on apply. Absent files none; the response counts them as unfiled." }
                  }
                }
              } }
            },
            "responses": {
              "200": { "description": "The message's plan (apply false), or the recorded verdict (apply true)", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not lawyer tier", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such message, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "A database fault, never a rejected field", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/inbox/attachment": {
          "post": {
            "summary": "Download one of a message's attachments",
            "description":
              "One constant-path door for `inbox attachments` — the message and asset ids are body \\
               data, never URL material. The response is the attachment's bytes under its original \\
               filename, `Content-Disposition: attachment`, never cached. The asset must be one the \\
               message's plan lists in `attachments`; quarantined parts are never linked and so are \\
               never served. Authorization follows the process door — the Owner sees every firm; \\
               lawyers, clerks, and admins their firms — and a message attributed to a matter also \\
               requires the caller to see that matter firm-side. A missing message, an asset the \\
               message does not link, and an out-of-scope caller are all 404. Nothing is recorded.",
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["message", "asset"],
                  "properties": {
                    "message": { "type": "string", "format": "uuid",
                                 "description": "The inbox message that carries the attachment" },
                    "asset": { "type": "string", "format": "uuid",
                               "description": "The attachment's asset id, from the plan's `attachments`" }
                  }
                }
              } }
            },
            "responses": {
              "200": { "description": "The attachment's bytes", "content": { "application/octet-stream": { "schema": { "type": "string", "format": "binary" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not lawyer tier", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such message or linked attachment, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "A database or storage fault, never a rejected field", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/inbox-ingest": {
          "post": {
            "summary": "File a provider email message into the Firm Inbox",
            "description":
              "Files one raw RFC 5322 message the Firm inbox has not yet received — the lawyer's own \\
               mailbox export or a relay copy — attributed to this matter so it can be routed to a \\
               conversation. Redelivery is safe: the message dedupes on Firm, channel, provider \\
               account, and message id, falling back to a SHA-256 of the raw bytes when the message \\
               carries no Message-ID. A message whose `In-Reply-To`, `References`, or Gmail \\
               `X-GM-THRID` names one already filed in this matter joins that conversation; a \\
               thread filed in another matter is never joined. Attachments with clean payloads are ingested as \\
               content-addressed Assets and linked to the message in provider order; the first also \\
               becomes the conversation's primary asset. `201 Created` carries the conversation, the \\
               message, and a `deduped` flag that is `true` when this exact message was already \\
               filed. Authorization: lawyer or admin, and the caller must participate in the matter \\
               (out-of-scope → 404). A matter without an owning Firm (`project_has_no_firm`), \\
               undecodable base64 (`invalid_base64`), a message over the inbound size cap \\
               (`message_too_large`), or unparseable mail (`unparseable_message`) is `400`. \\
               Ingest-only: this door never sends anything.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["raw"],
                  "properties": {
                    "raw": { "type": "string", "description": "Base64-encoded raw RFC 5322 message bytes" },
                    "provider_account": { "type": "string", "description": "The account the message was read from. Ingress dedup keys on it, so a caller keeps one value per mailbox; defaults to `cli-ingest`" }
                  }
                }
              } }
            },
            "responses": {
              "201": { "description": "The message was filed into the Firm Inbox, attributed to the matter", "content": { "application/json": {
                "schema": { "type": "object", "required": ["conversation_id", "message_id", "deduped"], "properties": {
                  "conversation_id": { "type": "string", "format": "uuid" },
                  "message_id": { "type": "string", "format": "uuid" },
                  "deduped": { "type": "boolean", "description": "True when an identical message was already filed" }
                } }
              } } },
              "400": { "description": "The matter has no owning Firm (error `project_has_no_firm`), `raw` is not valid base64 (`invalid_base64`), the decoded message exceeds the inbound size cap (`message_too_large`), or the message is unparseable RFC 5322 mail (`unparseable_message`)", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The message could not be filed — a storage or database fault, never a rejected field", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents/{asset_id}": {
          "patch": {
            "summary": "Reconcile visibility, set a slug on a slugless row, replace a legacy kind, or move an unrepresentable slug",
            "description": "Send `visibility` to reconcile the visibility a committed Project pointer declares, or send `slug` (and optionally `kind`) to set those fields on a row whose slug is null. A row that already has a slug, or a slug that already names a revision chain on the matter, is `409`. `sha256`, `storage_key`, and byte size stay unchanged. Send `kind` alone to replace a kind the asset lane rejects (a legacy free-text classification) on the row and every revision of its slug chain; a row whose kind is already accepted, or a chain where any revision carries an accepted kind, is `409 kind_accepted`. Send `slug` with `reslug: true` to move the row's document identity to another slug valid for its filename, across the row's whole chain (revision order, `sha256`, storage keys, and kinds are unchanged); the response carries `previous_slug`. A target equal to the current slug (`slug_unchanged`) or one that already names a chain (`slug_taken`) is `409`. `dry_run` validates and reports the write without changing the row. Authorization: lawyer or admin, and both the matter and asset are scoped (out-of-scope → 404). The API audit records the actor and operation.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "asset_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "properties": {
                "visibility": { "type": "string", "enum": ["client", "internal"] },
                "slug": { "type": "string", "description": "Document identity. Must carry the stored filename's extension. Accepted while the row's slug is null, or (with `reslug: true`) as the target of moving the row's identity." },
                "kind": { "type": "string", "description": "Asset-lane kind. Applied together with `slug` on a slugless row, or alone to replace a legacy kind the asset lane rejects.", "enum": ["letter", "filing", "will", "trust", "directive", "agreement", "pleading", "declaration", "affidavit", "onboarding", "offboarding", "memo", "resume", "trial_prep", "transcript", "inbound_contract", "certificate_of_naturalization", "exhibit", "order", "closed_repository", "invoice", "receipt", "unclassified"] },
                "reslug": { "type": "boolean", "description": "With `slug`, move the row's identity to the given `slug` instead of assigning a slugless row. Refused when the target equals the current slug or already names a chain." },
                "dry_run": { "type": "boolean", "description": "When setting `slug`, `kind`, or moving a slug, validate and report without writing." }
              }
            } } } },
            "responses": {
              "200": { "description": "Visibility reconciled, the slug or kind was set, or the slug was moved (or would be, when `dry_run`)" },
              "400": { "description": "Invalid visibility, slug, or kind, `reslug` without `slug`, `reslug` combined with `visibility`/`kind`, or both `visibility` and `slug` were sent", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter or asset, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The row already has a slug (`slug_present`), the slug already names a chain (`slug_taken`), the kind is already accepted (`kind_accepted`), or the target equals the current slug (`slug_unchanged`)", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The document could not be updated", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents/{asset_id}/storage": {
          "post": {
            "summary": "Restore a missing storage object from a same-hash sibling",
            "description": "When the asset's storage object is missing and another asset in the same matter has the same sha256 and a readable object, copy those bytes onto the content-addressed key or re-point the row at that key, then verify the sha256. No sibling leaves the row unchanged and returns `409 no_sibling`. `dry_run` reports the key without writing. Authorization: admin, and the matter is scoped (out-of-scope → 404). The API audit records the actor and operation.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "asset_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "properties": { "dry_run": { "type": "boolean" } }
            } } } },
            "responses": {
              "200": { "description": "The object is present, or the repair was applied (or would be, when `dry_run`)", "content": { "application/json": { "schema": {
                "type": "object", "required": ["storage_key", "copied", "dry_run"], "properties": {
                  "storage_key": { "type": "string" },
                  "copied": { "type": "boolean" },
                  "dry_run": { "type": "boolean" }
                }
              } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter or asset, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "No sibling holds the bytes (`no_sibling`), the present object does not match (`object_corrupt`), or the copy failed verification (`digest_mismatch`)", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The object could not be repaired", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents/{asset_id}/reclassify": {
          "post": {
            "summary": "Change a document chain from one accepted kind to another",
            "description": "The correction for a document filed under the wrong valid kind. Writes `kind` on the row and every revision of its slug chain, because a revision cannot change its chain's kind. `sha256`, `storage_key`, byte size, and `slug` stay unchanged. A row whose kind is not accepted (a legacy free-text classification) is `409 kind_not_accepted`; replace it through `PATCH /app/api/projects/{id}/documents/{asset_id}` with `kind`. A target equal to the current kind is `409 kind_unchanged`. `dry_run` validates and reports the write without changing the row. Authorization: lawyer or admin, and both the matter and asset are scoped (out-of-scope → 404). The API audit records the actor and operation.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "asset_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["kind"], "properties": {
                "kind": { "type": "string", "description": "The accepted asset-lane kind the chain moves to.", "enum": ["letter", "filing", "will", "trust", "directive", "agreement", "pleading", "declaration", "affidavit", "onboarding", "offboarding", "memo", "resume", "trial_prep", "transcript", "inbound_contract", "certificate_of_naturalization", "exhibit", "order", "closed_repository", "invoice", "receipt", "unclassified"] },
                "dry_run": { "type": "boolean", "description": "Validate and report without writing." }
              }
            } } } },
            "responses": {
              "200": { "description": "The chain's kind was changed (or would be, when `dry_run`)", "content": { "application/json": { "schema": {
                "type": "object", "required": ["asset_id", "kind", "dry_run"], "properties": {
                  "asset_id": { "type": "string", "format": "uuid" },
                  "slug": { "type": ["string", "null"] },
                  "kind": { "type": "string" },
                  "dry_run": { "type": "boolean" }
                }
              } } } },
              "400": { "description": "`kind` is not an accepted document kind (`invalid_kind`)", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter or asset, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The row's kind is not accepted (`kind_not_accepted`), or the target is the current kind (`kind_unchanged`)", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The document could not be updated", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents/{asset_id}/reconcile-retainer": {
          "post": {
            "summary": "Verify previously filed DocuSign onboarding evidence",
            "description": "Verify the current Project revision, Project client, owning Firm account, complete signer records, and exact completed PDF. With apply, record the provider timestamp on the existing revision.",
            "parameters": [
              {"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}},
              {"name":"asset_id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}
            ],
            "requestBody":{"required":true,"content":{"application/json":{"schema":{
              "type":"object","required":["slug","sha256","envelope_id"],
              "properties":{
                "slug":{"type":"string"},"sha256":{"type":"string"},"envelope_id":{"type":"string","format":"uuid"},
                "apply":{"type":"boolean","default":false}
              }
            }}}},
            "responses":{
              "200":{"description":"Completion evidence verified"},
              "401":{"description":"No authenticated session"},
              "403":{"description":"Lawyer tier required"},
              "404":{"description":"Project unavailable or outside the caller's scope"},
              "422":{"description":"The signed retainer could not be verified"}
            }
          }
        },
        "/app/api/projects/{id}/documents/{asset_id}/verify-dropbox-sign": {
          "post": {
            "summary": "Record lawyer verification of an exported Dropbox Sign retainer",
            "description": "Checks the current Onboarding PDF, reviewed export hash, Project client, and uniqueness of the Dropbox Sign request. With apply, the lawyer attests to the Firm account and completion shown in the manually exported audit trail.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "asset_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["request_id", "sha256", "account_email", "client_email", "signed_on"],
              "properties": {
                "request_id": { "type": "string", "pattern": "^[0-9a-f]{40}$" },
                "sha256": { "type": "string", "pattern": "^[0-9a-f]{64}$" },
                "account_email": { "type": "string", "format": "email" },
                "client_email": { "type": "string", "format": "email" },
                "signed_on": { "type": "string", "format": "date" },
                "apply": { "type": "boolean", "default": false }
              }
            } } } },
            "responses": {
              "200": { "description": "Verification preview or recorded lawyer verification" },
              "400": { "description": "Invalid audit details" },
              "401": { "description": "No authenticated session" },
              "403": { "description": "Caller lacks the lawyer tier" },
              "404": { "description": "Project or document unavailable to the caller" },
              "409": { "description": "Document or Project changed, or verification conflicts with existing evidence" },
              "422": { "description": "The document, Firm, or signer is ineligible for verification" }
            }
          }
        },
        "/app/api/projects/{id}/documents/{asset_id}/delete": {
          "post": {
            "summary": "Soft-delete a document for 180 days",
            "description": "Stamps every revision of the document's slug chain with `deleted_at`, `purge_after` (`deleted_at` plus 180 days), and the deleting person. A pointer-removal `commit_sha` is recorded for repository sync; `manual: true` retires a mistaken chain without a repository commit and leaves `deleted_commit_sha` empty. The document drops out of the matter page and default lists; a lawyer can still read it (`GET .../documents?include_deleted=true`) and restore it, and its revision chain is kept. Deleting a chain that is already deleted changes nothing and reports the original stamps. A `closed_repository` archive is never deleted (`409 closed_repository_protected`). Authorization: lawyer or admin, and both the matter and asset are scoped (out-of-scope → 404). The API audit records the actor and request.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "asset_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "anyOf": [{ "required": ["commit_sha"] }, { "required": ["manual"] }], "properties": {
                "commit_sha": { "type": "string", "description": "The 7 to 64 hexadecimal digits of the commit that removed the document's pointer." },
                "manual": { "type": "boolean", "description": "Set true to retire a mistaken chain that has no pointer-removal commit. Do not combine with commit_sha." }
              }
            } } } },
            "responses": {
              "200": { "description": "The chain's soft-deletion stamps", "content": { "application/json": { "schema": {
                "type": "object", "required": ["revisions", "deleted_at", "purge_after", "changed"], "properties": {
                  "slug": { "type": ["string", "null"] },
                  "revisions": { "type": "integer" },
                  "deleted_at": { "type": "string", "format": "date-time" },
                  "purge_after": { "type": "string", "format": "date-time" },
                  "changed": { "type": "boolean" }
                }
              } } } },
              "400": { "description": "The delete source is invalid (`invalid_delete_source`)", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter or asset, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The document is a closed_repository archive (`closed_repository_protected`)", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents/{asset_id}/restore": {
          "post": {
            "summary": "Restore a soft-deleted document",
            "description": "Clears the soft-deletion stamps on every revision of the chain, returning the document and its full revision history to the default lists. A chain the retention purge already expunged is `409 purged`. Authorization: lawyer or admin, and both the matter and asset are scoped (out-of-scope → 404).",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "asset_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The chain was restored (or was not deleted: `changed` is false)", "content": { "application/json": { "schema": {
                "type": "object", "required": ["revisions", "changed"], "properties": {
                  "slug": { "type": ["string", "null"] },
                  "revisions": { "type": "integer" },
                  "changed": { "type": "boolean" }
                }
              } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter or asset, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "409": { "description": "The retention purge already expunged the document (`purged`)", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents/{asset_id}/hold": {
          "post": {
            "summary": "Place or release a Legal Hold on a document",
            "description": "Sets or clears `legal_hold_at` on every revision of the document's chain. A held chain is never purged, however long it has been soft-deleted. Authorization: lawyer or admin, and both the matter and asset are scoped (out-of-scope → 404).",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "asset_id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": { "required": true, "content": { "application/json": { "schema": {
              "type": "object", "required": ["held"], "properties": {
                "held": { "type": "boolean", "description": "`true` places the hold; `false` releases it." }
              }
            } } } },
            "responses": {
              "200": { "description": "The hold state and how many revisions carry it", "content": { "application/json": { "schema": {
                "type": "object", "required": ["held", "revisions"], "properties": {
                  "held": { "type": "boolean" },
                  "revisions": { "type": "integer" }
                }
              } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter or asset, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/documents/purge": {
          "post": {
            "summary": "Purge soft-deleted documents past their retention window",
            "description": "Runs the governed expunge (category `retention`) on every soft-deleted chain whose `purge_after` has passed, then marks its rows purged. A chain under a Legal Hold, and a chain on a Project that is closed but has no `closed_repository` archive yet, is skipped and reported. Idempotent: a purged chain is never touched again. Authorization: admin only; the calling admin is the expunge's authorizer.",
            "responses": {
              "200": { "description": "What the run did", "content": { "application/json": { "schema": {
                "type": "object", "required": ["purged", "held", "awaiting_archive", "failed"], "properties": {
                  "purged": { "type": "array", "items": { "type": "object" } },
                  "held": { "type": "integer" },
                  "awaiting_archive": { "type": "integer" },
                  "failed": { "type": "array", "items": { "type": "string" } }
                }
              } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/mail/file": {
          "post": {
            "summary": "File an inbound message's attachments into the matter",
            "description":
              "Files one inbound message's attachments into the matter, entirely server-side — the raw MIME is read \
               from object storage and parsed here, so the bytes never reach the caller. Each attachment's slug is \
               derived from the message id and its position, so re-filing the same message is a no-op. \
               Authorization: lawyer or admin, and the caller must participate in the matter (out-of-scope → 404). \
               A missing or blank `kind` is `400 kind_required`; a message with no archived raw MIME is \
               `400 no_raw_message`. A message with no attachments returns `200` with empty lists rather than an \
               error. `dry_run` lists what would be filed and writes nothing.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["message_id", "kind"],
                  "properties": {
                    "message_id": { "type": "string", "format": "uuid", "description": "The email_conversation_message row to file attachments from" },
                    "kind": {
                      "type": "string",
                      "description": "Required asset-lane document classification, applied to every attachment in this message.",
                      "enum": ["letter", "filing", "will", "trust", "directive", "agreement", "onboarding", "offboarding", "memo", "resume", "transcript", "inbound_contract", "certificate_of_naturalization", "exhibit", "order", "unclassified"]
                    },
                    "visibility": { "type": "string", "enum": ["client", "internal"] },
                    "dry_run": { "type": "boolean", "default": false }
                  }
                }
              } }
            },
            "responses": {
              "200": { "description": "Dry run, or a message with no attachments", "content": { "application/json": { "schema": {
                "type": "object", "required": ["message_id", "dry_run", "attachments", "filed"], "properties": {
                  "message_id": { "type": "string", "format": "uuid" },
                  "dry_run": { "type": "boolean" },
                  "attachments": { "type": "array", "items": { "type": "object", "required": ["filename", "content_type", "size_bytes"], "properties": {
                    "filename": { "type": "string" },
                    "content_type": { "type": "string" },
                    "size_bytes": { "type": "integer" }
                  } } },
                  "filed": { "type": "array", "items": { "type": "object" } }
                }
              } } } },
              "201": { "description": "Every attachment filed, with one pointer each", "content": { "application/json": { "schema": {
                "type": "object", "required": ["message_id", "dry_run", "attachments", "filed"], "properties": {
                  "message_id": { "type": "string", "format": "uuid" },
                  "dry_run": { "type": "boolean" },
                  "attachments": { "type": "array", "items": { "type": "object" } },
                  "filed": { "type": "array", "items": { "type": "object", "required": ["kind", "visibility", "current_version"] } }
                }
              } } } },
              "400": { "description": "Missing or blank `kind` (error `kind_required`), or the message has no archived raw MIME (error `no_raw_message`)", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter or message, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "An attachment could not be filed", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/mail/eml": {
          "post": {
            "summary": "File a raw .eml message as a matter Communication",
            "description":
              "Files one raw RFC 822 message the caller already holds (a saved copy, a downloaded export) as a matter \\\n               Communication, entirely server-side — no per-machine Gmail OAuth grant is involved. The message files \\\n               through the idempotent (channel, source_ref) ingest, so re-uploading the same message writes nothing \\\n               a second time. Each attachment files as a linked document under a deterministic slug \\\n               (mail/<message reference>/<index>), unless a live document on the matter already holds the same bytes, \\\n               which the response names under `skipped`. Authorization: lawyer or admin, and the caller must participate \\\n               in the matter (out-of-scope → 404). A missing or blank `kind` on a message with attachments is \\\n               `400 kind_required`; non-MIME bytes are `400 not_mime`; a message with no Date header, an \\\n               out-of-range one, or neither a text body nor an attachment is `400 no_date`, `400 bad_date`, or `400 no_body`. \\\n               `dry_run` lists the attachments and writes nothing.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["raw_base64"],
                  "properties": {
                    "raw_base64": { "type": "string", "description": "The raw .eml message, base64-encoded" },
                    "gmail_message_id": { "type": "string", "description": "Optional Gmail message ID. For reference filing, records the mailbox-scoped identifier alongside the RFC 822 source reference." },
                    "gmail_sent": { "type": "boolean", "description": "The Gmail SENT label. True marks the message as sent by the Firm whatever address it left from. False proves nothing: the sender's address decides, because a colleague's email carries no SENT label in this mailbox." },
                    "mailbox": { "type": "string", "description": "The firm mailbox filing the message. A From that is this mailbox, an address of a member of the Project's Firm, or an address on a domain of that Firm's Brands files as outbound, or as internal when every recipient is also the Firm's." },
                    "kind": {
                      "type": "string",
                      "description": "Required asset-lane document classification when the message carries attachments.",
                      "enum": ["letter", "filing", "will", "trust", "directive", "agreement", "onboarding", "offboarding", "memo", "resume", "transcript", "inbound_contract", "certificate_of_naturalization", "exhibit", "order", "unclassified"]
                    },
                    "visibility": { "type": "string", "enum": ["client", "internal"] },
                    "dry_run": { "type": "boolean", "default": false }
                  }
                }
              } }
            },
            "responses": {
              "200": { "description": "Dry run, or a replay of an already-filed message", "content": { "application/json": { "schema": {
                "type": "object", "required": ["source_ref", "direction", "deduped", "attachments", "filed"], "properties": {
                  "source_ref": { "type": "string" },
                  "direction": { "type": "string", "enum": ["inbound", "outbound", "internal"] },
                  "deduped": { "type": "boolean" },
                  "communication_id": { "type": "string", "format": "uuid" },
                  "attachments": { "type": "array", "items": { "type": "object", "required": ["filename", "content_type", "size_bytes"], "properties": {
                    "filename": { "type": "string" },
                    "content_type": { "type": "string" },
                    "size_bytes": { "type": "integer" }
                  } } },
                  "filed": { "type": "array", "items": { "type": "object", "required": ["kind", "visibility", "current_version"] } },
                  "skipped": { "type": "array", "items": { "type": "object" } }
                }
              } } } },
              "201": { "description": "The message filed as a Communication, with one pointer per filed attachment", "content": { "application/json": { "schema": {
                "type": "object", "required": ["source_ref", "direction", "deduped", "attachments", "filed"], "properties": {
                  "source_ref": { "type": "string" },
                  "direction": { "type": "string", "enum": ["inbound", "outbound", "internal"] },
                  "deduped": { "type": "boolean" },
                  "communication_id": { "type": "string", "format": "uuid" },
                  "attachments": { "type": "array", "items": { "type": "object" } },
                  "filed": { "type": "array", "items": { "type": "object", "required": ["kind", "visibility", "current_version"] } },
                  "skipped": { "type": "array", "description": "Attachments left unfiled: an `inline_image` the HTML body shows by cid: (a signature logo), or one `already_on_file`, which names the live document holding the same bytes.", "items": { "type": "object", "required": ["filename", "reason"], "properties": {
                    "filename": { "type": "string" },
                    "reason": { "type": "string", "enum": ["inline_image", "already_on_file"] },
                    "document_slug": { "type": "string" }
                  } } }
                }
              } } } },
              "400": { "description": "Unparseable base64 (`not_base64`), unparseable MIME (`not_mime`), a Date problem (`no_date`/`bad_date`), neither a text body nor an attachment (`no_body`), or a missing `kind` on a message with attachments (`kind_required`)", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "An attachment could not be filed", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents/revisions": {
          "get": {
            "summary": "A document's revision chain",
            "description":
              "The revision chain of one slugged document, newest first — what `navigator site document \
               log` and `navigator site document get --version` read. The slug travels as `?slug=`, never \
               a path segment, because a slug may itself contain `/`. Authorization: any authenticated \
               session, applied as the caller's lens — a client sees only published, client-visible \
               revisions, renumbered over that visible subset so a lawyer-only revision between two \
               visible ones never shows as a gap. Out-of-scope matter, or a slug with no visible \
               revision, is `404`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "slug", "in": "query", "required": true, "schema": { "type": "string" } }
            ],
            "responses": {
              "200": { "description": "The revision chain under the caller's lens", "content": { "application/json": { "schema": {
                "type": "object", "required": ["kind", "revisions"], "properties": {
                  "kind": { "type": "string" },
                  "revisions": { "type": "array", "items": { "type": "object", "required": ["version", "asset_id", "created_at", "sha256", "size_bytes", "filename", "visibility", "operative"], "properties": {
                    "version": { "type": "integer" },
                    "asset_id": { "type": "string", "format": "uuid" },
                    "created_at": { "type": "string" },
                    "sha256": { "type": "string" },
                    "size_bytes": { "type": "integer" },
                    "filename": { "type": "string" },
                    "visibility": { "type": "string" },
                    "operative": { "type": "boolean" },
                    "signing": { "$ref": "#/components/schemas/DocumentSigning" },
                    "notarization": { "type": "array", "items": { "$ref": "#/components/schemas/DocumentNotarization" } }
                  } } }
                }
              } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, out of scope, or no visible revision under this slug", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/projects/{id}/documents/integrity": {
          "get": {
            "summary": "Storage integrity for a Project's documents",
            "description":
              "Every asset row the caller's lens can see, with whether the object at its storage key \
               exists and that object's byte size. `recorded_size` is the size on the row. \
               `deep=true` reads each object and reports whether its sha256 matches the row. \
               Rows are ordered by slug then id; `offset` and `limit` (at most 100) return one \
               page, `total` counts every visible row, and `next_offset` names the next page and \
               is absent on the last. Without `limit` every row is returned in one response. \
               `integrations` is the server-side external-id check and is empty while a pointer \
               carries no external id. Authorization: lawyer tier, including the CI document scope. \
               Out of scope is `404`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } },
              { "name": "deep", "in": "query", "required": false, "schema": { "type": "boolean" } },
              { "name": "offset", "in": "query", "required": false, "schema": { "type": "integer", "minimum": 0 } },
              { "name": "limit", "in": "query", "required": false, "schema": { "type": "integer", "minimum": 1, "maximum": 100 } }
            ],
            "responses": {
              "200": { "description": "One row per asset the lens can see, one page at a time when `limit` is set", "content": { "application/json": { "schema": {
                "type": "object", "required": ["assets", "total", "integrations"], "properties": {
                  "total": { "type": "integer" },
                  "next_offset": { "type": "integer" },
                  "assets": { "type": "array", "items": { "type": "object", "required": ["asset_id", "exists", "recorded_size"], "properties": {
                    "asset_id": { "type": "string", "format": "uuid" },
                    "slug": { "type": "string", "nullable": true },
                    "exists": { "type": "boolean" },
                    "size_bytes": { "type": "integer" },
                    "recorded_size": { "type": "integer" },
                    "filename": { "type": "string", "description": "Stored filename, when present, in the Lawyer lens." },
                    "revision": { "type": "object", "description": "Revision summary in the same format as the revisions route, available in the Lawyer lens." },
                    "sha256_matches": { "type": "boolean" },
                    "matter_folder": { "type": "string", "description": "Effective live folder in the Lawyer lens: a standard matter folder or one of the Project's own." },
                    "docket_name_matches": { "type": "boolean", "description": "Whether exactly one linked Docket Entry gives a document in Docket Filings its current DKT filename. False while the link is unresolved or disagrees. Omitted for other folders." },
                    "docket_link": { "type": "string", "enum": ["unresolved", "verified", "disagrees"], "description": "Derived Docket Filings link state. unresolved keeps the filed document and invents no entry number. verified is one numbered entry whose DKT name matches. disagrees is a mismatched name or more than one link. Omitted for other folders." }
                  } } },
                  "integrations": { "type": "array", "items": { "type": "object", "required": ["asset_id", "integration", "outcome", "detail"], "properties": {
                    "asset_id": { "type": "string", "format": "uuid" },
                    "integration": { "type": "string" },
                    "outcome": { "type": "string" },
                    "detail": { "type": "string" }
                  } } }
                }
              } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Not lawyer tier, or a CI session scoped to another route", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such matter, or out of the caller's lens", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/notations/{id}/transcript": {
          "post": {
            "summary": "Run a transcript against a notation's questionnaire",
            "description":
              "Runs a batch transcript against the notation's bound questionnaire, recording every \
               likely-answered inquiry as a proposed default — the REST mirror of the lawyer/CLI \
               transcript control, converging on the same command. `200 OK` with `{template_code, \
               covered, uncovered}`. Authorization: lawyer or admin, and the caller must participate \
               in the matter (out-of-scope → 404). An empty transcript is `400`; a template with no \
               questionnaire is `422`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "type": "object", "required": ["transcript"], "properties": { "transcript": { "type": "string" } } }
              } }
            },
            "responses": {
              "200": { "description": "Coverage computed", "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "properties": {
                    "template_code": { "type": "string" },
                    "covered": { "type": "array", "items": { "type": "object" } },
                    "uncovered": { "type": "array", "items": { "type": "string" } }
                  }
                }
              } } },
              "400": { "description": "Empty transcript", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such notation, or out of scope", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "422": { "description": "The template has no questionnaire", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The coverage pass failed", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/playbooks": {
          "get": {
            "summary": "List contract-review playbooks",
            "description": "Every firm contract-review playbook. Authorization: lawyer or admin.",
            "responses": {
              "200": { "description": "The playbooks", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The playbooks could not be read", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "post": {
            "summary": "Create a contract-review playbook",
            "description":
              "Creates a client Company's negotiating-position playbook — the yardstick an inbound \
               contract review measures against. The REST mirror of the lawyer playbook form, \
               converging on the same command; unlike the form's pipe-delimited textarea, this door \
               takes structured positions. `201 Created` with the new id. Authorization: lawyer or \
               admin. A blank name or empty position set is `400`; a duplicate name on that Company \
               is `409`.",
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["entity_id", "name", "positions"],
                  "properties": {
                    "entity_id": { "type": "string", "format": "uuid" },
                    "name": { "type": "string" },
                    "positions": {
                      "type": "array",
                      "items": {
                        "type": "object",
                        "properties": {
                          "topic": { "type": "string" },
                          "preferred": { "type": "string" },
                          "fallback": { "type": "string" },
                          "walkaway": { "type": "string" },
                          "severity": { "type": "string", "enum": ["low", "medium", "high"] }
                        }
                      }
                    }
                  }
                }
              } }
            },
            "responses": {
              "201": { "description": "The playbook was created", "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["playbook_id"],
                  "properties": { "playbook_id": { "type": "string", "format": "uuid" } }
                }
              } } },
              "400": { "description": "Blank name or empty position set", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "That Company already has a playbook with that name", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The playbook could not be created", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/playbooks/{id}": {
          "get": {
            "summary": "Get one playbook",
            "description": "One firm contract-review playbook. Authorization: lawyer or admin.",
            "parameters": [
              { "name": "id", "in": "path", "required": true, "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "200": { "description": "The playbook", "content": { "application/json": { "schema": { "type": "object" } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "404": { "description": "No such playbook", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          },
          "put": {
            "summary": "Replace a playbook's positions",
            "description":
              "Replaces a playbook's whole position set — the REST mirror of the lawyer edit form, \
               converging on the same command. `204 No Content` on success. Authorization: lawyer or \
               admin. An unknown playbook is `404`; an empty position set is `400`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": {
                  "type": "object",
                  "required": ["positions"],
                  "properties": {
                    "positions": {
                      "type": "array",
                      "items": {
                        "type": "object",
                        "properties": {
                          "topic": { "type": "string" },
                          "preferred": { "type": "string" },
                          "fallback": { "type": "string" },
                          "walkaway": { "type": "string" },
                          "severity": { "type": "string", "enum": ["low", "medium", "high"] }
                        }
                      }
                    }
                  }
                }
              } }
            },
            "responses": {
              "204": { "description": "The positions were replaced" },
              "400": { "description": "Empty position set", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such playbook", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The positions could not be saved", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/expunge-requests": {
          "get": {
            "summary": "List the pending document-deletion queue",
            "description": "The pending client document-deletion requests awaiting firm review. Authorization: lawyer or admin.",
            "responses": {
              "200": { "description": "The pending requests", "content": { "application/json": { "schema": { "type": "array", "items": { "type": "object" } } } } },
              "401": { "description": "No authenticated session", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } },
              "500": { "description": "The queue could not be read", "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ApiError" } } } }
            }
          }
        },
        "/app/api/expunge-requests/{id}/authorize": {
          "post": {
            "summary": "Authorize a client document-deletion request (admin)",
            "description":
              "An admin authorizes a pending client expunge request: runs the governed expunge on \
               the requested document and marks the request authorized, linked to its audit record \
               — the REST mirror of the lawyer queue's authorize control, converging on the same \
               command. `204 No Content` on success. Authorization: admin-tier only \
               (`owner`/`admin`); `lawyer`, `clerk`, and `client` are rejected. A request already \
               resolved is `409`; an unknown request or a vanished document is `404`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "204": { "description": "The document was expunged and the request authorized" },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not admin-tier", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such request, or its document is gone", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "409": { "description": "The request has already been resolved", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The expunge could not be authorized", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/expunge-requests/{id}/deny": {
          "post": {
            "summary": "Deny a client document-deletion request",
            "description":
              "A lawyer or admin denies a pending client expunge request without deleting anything \
               — the REST mirror of the lawyer queue's deny control, converging on the same \
               command. `204 No Content` on success. Authorization: the caller's `persons.role` \
               must be `lawyer` or `admin`; `client` and non-lawyer `clerk` are rejected. An \
               unknown or already-resolved request is `404`.",
            "parameters": [
              { "name": "id", "in": "path", "required": true,
                "schema": { "type": "string", "format": "uuid" } }
            ],
            "responses": {
              "204": { "description": "The request was denied" },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "404": { "description": "No such pending request", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "500": { "description": "The request could not be denied", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        },
        "/app/api/templates/validate": {
          "post": {
            "summary": "Lint a Template markdown file without saving it",
            "x-mcp-tool": "validate_notation",
            "description":
              "Runs the Neon Law Navigator rule engine over the supplied markdown and returns the \
               violations. Stateless: no row is inserted and no Template is registered; nothing \
               is looked up or created, so this is the right call to lint a draft before it \
               exists anywhere. Mirrors `cli validate` rule-set selection: the default uses \
               `navigator_default_rules` (M-family markdown + N-family notation + S101 \
               line length); set `markdown_only: true` to drop the N-family and enable \
               `S102` line packing. Authorization: linting a Template is a lawyer authoring \
               activity, so the caller's `persons.role` must be `lawyer` or `admin`; anonymous \
               and `client` callers are rejected.",
            "requestBody": {
              "required": true,
              "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ValidateRequest" }
              } }
            },
            "responses": {
              "200": { "description": "Lint report", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ValidateResponse" }
              } } },
              "401": { "description": "No authenticated session", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } },
              "403": { "description": "Authenticated caller is not Lawyer/admin", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/ApiError" }
              } } }
            }
          }
        }
      },
      "components": {
        "securitySchemes": {
          "bearerAuth": {
            "type": "http",
            "scheme": "bearer",
            "bearerFormat": "JWT",
            "description":
              "OIDC bearer token. In production the token is validated against the \
               configured IdP (Google Identity); in KIND the workspace's Rauthy \
               instance signs RS256 JWTs. A browser-initiated alternative — the \
               `navigator_session` cookie set by `/auth/login` — is documented as the \
               `sessionCookie` scheme. Authorization is then delegated to the Open \
               Embedded Rego policy: the policy compiled into Navigator lets any \
               authenticated session call the `/app/api/*` GET listings, and restricts the \
               write commands (people create/update/delete and welcome, entity create/update/delete, \
               project open/update/delete) and \
               the stateless \
               `/app/api/templates/validate` linter to `lawyer` and `admin`."
          },
          "sessionCookie": {
            "type": "apiKey",
            "in": "cookie",
            "name": "navigator_session",
            "description":
              "Opaque session cookie set by the OAuth Authorization Code + PKCE flow \
               at `/auth/login`. The same cookie gates the `/app/*` surface."
          }
        },
        "schemas": {
          "LinkedDocketEntry": {
            "type": "object",
            "description": "The stored Docket Entry, with what linking its document did for the client.",
            "properties": {
              "client_sharing": {
                "type": "object",
                "description": "Whether the client can open the linked document. Omitted when the entry links none.",
                "required": ["outcome"],
                "properties": {
                  "outcome": { "type": "string", "enum": ["shared", "already_shared", "withheld"] },
                  "reason": { "type": "string", "enum": ["no_stamp_found", "stamp_mismatch", "ineligible_document", "already_linked"], "description": "Why the document stays internal. Present only when withheld." },
                  "detail": { "type": "string", "description": "The reason in a sentence. Present only when withheld." }
                }
              }
            }
          },
          "FiledFile": {
            "type": "object",
            "required": ["filename", "content_type", "content_base64"],
            "properties": { "filename": { "type": "string" }, "content_type": { "type": "string" }, "content_base64": { "type": "string" } }
          },
          "Person": {
            "type": "object",
            "required": ["id", "name", "email", "role",
                         "inserted_at", "updated_at"],
            "properties": {
              "id":                 { "type": "string", "format": "uuid" },
              "name":               { "type": "string" },
              "given_name":         { "type": ["string", "null"] },
              "family_name":        { "type": ["string", "null"] },
              "middle_name":        { "type": ["string", "null"] },
              "email":              { "type": "string", "format": "email" },
              "oidc_subject":       { "type": ["string", "null"],
                                      "description": "OIDC `sub` claim once the row is linked." },
              "role":               { "$ref": "#/components/schemas/PersonRole" },
              "title":              { "type": ["string", "null"] },
              "phone":              { "type": ["string", "null"] },
              "accounting_contact_id":    { "type": ["string", "null"] },
              "profile_image_url":  { "type": ["string", "null"] },
              "attorney_email":     { "type": ["string", "null"],
                                      "description": "The address a lawyer practices under, or null when the sign-in `email` serves." },
              "inserted_at":        { "type": "string" },
              "updated_at":         { "type": "string" }
            }
          },
          "PersonRole": {
            "type": "string",
            "enum": ["owner", "admin", "lawyer", "clerk", "client"],
              "description": "System-wide authorization tier stored in `persons.role`; Lawyer is a person licensed to practice law and authorized for Navigator legal work, while Owner/Admin are organization-level operators and Clerk is a supervised non-lawyer."
          },
          "Testimonial": {
            "type": "object",
            "required": ["id", "quote", "attribution", "consented_at", "published_at"],
            "properties": {
              "id": { "type": "string", "format": "uuid" },
              "quote": { "type": "string" },
              "attribution": { "type": ["string", "null"] },
              "consented_at": { "type": ["string", "null"] },
              "published_at": { "type": ["string", "null"] }
            }
          },
          "SeedRequest": {
            "type": "object",
            "required": ["model", "yaml"],
            "properties": {
              "model": { "type": "string", "description": "Supported singular glossary term, including `attorney_rate` for an effective-dated matter override." },
              "yaml": { "type": "string", "description": "Seed YAML with `lookup_fields` and `records`." },
              "overwrite": { "type": "boolean", "default": false },
              "dry_run": { "type": "boolean", "default": false, "description": "Return the reconciliation plan without writing." },
              "as_ci": { "type": "boolean", "default": false, "description": "Apply the scoped-session rules a CI-minted session carries, so the plan answers whether CI could perform the same write. Requires `dry_run` without `overwrite`, and `project`; anything else is refused as `403 scope_violation`." },
              "project": { "type": "string", "description": "The Project code for a Project-owned seed model; `attorney_rate` requires a Project scope and cannot set a firm-wide default. With `as_ci`, names the Project CI would be scoped to." }
            }
          },
          "SeedReport": {
            "type": "object",
            "required": ["model", "created", "updated", "unchanged", "records"],
            "properties": {
              "model": { "type": "string" },
              "created": { "type": "integer", "minimum": 0 },
              "updated": { "type": "integer", "minimum": 0 },
              "unchanged": { "type": "integer", "minimum": 0 },
              "records": {
                "type": "array",
                "items": {
                  "type": "object",
                  "required": ["key", "action"],
                  "properties": {
                    "key": { "type": "string" },
                    "action": { "type": "string", "enum": ["new", "unchanged", "changed"] },
                    "changed_fields": { "type": "array", "items": { "type": "string" } },
                    "warnings": { "type": "array", "items": { "type": "string" }, "description": "Plan-time cautions on a dry run, such as a new person whose name already belongs to another person." }
                  }
                }
              }
            }
          },
          "CreatePersonRequest": {
            "type": "object",
            "required": ["name", "email"],
            "properties": {
              "name":        { "type": "string" },
              "email":       { "type": "string", "format": "email" },
              "role":        { "allOf": [ { "$ref": "#/components/schemas/PersonRole" } ],
                               "description": "Defaults to `client` when omitted or blank; non-empty invalid values are rejected." },
              "given_name":  { "type": ["string", "null"] },
              "family_name": { "type": ["string", "null"] },
              "middle_name": { "type": ["string", "null"] },
              "notion_user_id": { "type": ["string", "null"],
                               "description": "Stable Notion workspace user ID. Stored as an external identity; never a token, credential, or permission." }
            },
            "example": {
              "name": "Libra Example",
              "email": "libra@example.com",
              "role": "client",
              "given_name": "Libra",
              "family_name": "Example"
            }
          },
          "UpdatePersonRequest": {
            "type": "object",
            "properties": {
              "name":        { "type": "string",
                               "description": "Omit to leave unchanged; present must not be blank." },
              "email":       { "type": "string", "format": "email",
                               "description": "Omit to leave unchanged; present must not be blank." },
              "role":        { "allOf": [ { "$ref": "#/components/schemas/PersonRole" } ],
                               "description": "Blank or absent preserves the current role. Owner and Admin may edit roles within their authority. Only an Owner may promote a Person to Admin. The bootstrap Owner is always `owner`." },
              "given_name":  { "type": ["string", "null"],
                               "description": "Omit to leave unchanged; send null or a blank string to clear." },
              "family_name": { "type": ["string", "null"],
                               "description": "Omit to leave unchanged; send null or a blank string to clear." },
              "middle_name": { "type": ["string", "null"],
                               "description": "Omit to leave unchanged; send null or a blank string to clear." },
              "notion_user_id": { "type": ["string", "null"],
                               "description": "Omit to leave unchanged; send null or a blank string to clear the stable Notion external identity." },
              "attorney_email": { "type": ["string", "null"],
                               "description": "A lawyer's attorney email. Omit to leave unchanged; send null or a blank string to clear. Below Admin, only the lawyer may change their own. Sign-in keeps `email`." }
            },
            "example": {
              "name": "Libra Example",
              "email": "libra@example.com",
              "role": "lawyer"
            }
          },
          "DocumentSigning": {
            "type": "object",
            "description": "How an executed document was signed. Optional on every document; a method outside the enum, a malformed date, or an unknown key is refused before any byte is stored.",
            "required": ["method", "signed_on"],
            "additionalProperties": false,
            "properties": {
              "method": { "type": "string", "enum": ["wet_ink", "docusign", "dropbox_sign"] },
              "signed_on": { "type": "string", "format": "date" }
            }
          },
          "DocumentNotarization": {
            "type": "object",
            "description": "One notarial acknowledgment on an executed document; a packet may carry several. Never the notary's name or commission number: an unknown key is refused, as is a state that is not a two-letter uppercase code, a blank county, or a commission that expires before the acknowledgment date (`400 invalid_notarization`). Refused before any byte is stored.",
            "required": ["method", "acknowledged_on", "state", "county", "commission_expires"],
            "additionalProperties": false,
            "properties": {
              "method": { "type": "string", "enum": ["in_person", "remote_online"] },
              "acknowledged_on": { "type": "string", "format": "date" },
              "state": { "type": "string", "pattern": "^[A-Z]{2}$" },
              "county": { "type": "string" },
              "commission_expires": { "type": "string", "format": "date" }
            }
          },
          "DirectoryPerson": {
            "type": "object", "required": ["id","name","email","role"],
            "properties": {"id":{"type":"string","format":"uuid"},"name":{"type":"string"},"email":{"type":"string"},"role":{"type":"string"}}
          },
          "DirectoryEntity": {
            "type": "object", "required": ["id","name","entity_type_id","jurisdiction_id"],
            "properties": {"id":{"type":"string","format":"uuid"},"name":{"type":"string"},"entity_type_id":{"type":"string","format":"uuid"},"jurisdiction_id":{"type":"string","format":"uuid"}}
          },
          "PersonPage": {
            "type": "object",
            "required": ["data", "links", "meta"],
            "properties": {
              "data": { "type": "array", "items": { "$ref": "#/components/schemas/DirectoryPerson" } },
              "links": {
                "type": "object",
                "required": ["self"],
                "properties": {
                  "self": { "type": "string" },
                  "next": { "type": "string" },
                  "prev": { "type": "string" }
                }
              },
              "meta": {
                "type": "object",
                "properties": {
                  "page": { "type": "object", "properties": {
                    "size": { "type": "integer" },
                    "offset": { "type": "integer" },
                    "total": { "type": "integer" }
                  } }
                }
              }
            }
          },
          "ApiError": {
            "type": "object",
            "required": ["error"],
            "properties": {
              "error":   { "type": "string" },
              "message": { "type": "string" }
            }
          },
          "FirmAssumption": {
            "type": "object",
            "required": ["id", "firm_id", "key", "value", "version", "set_by", "set_at"],
            "properties": {
              "id":       { "type": "string", "format": "uuid" },
              "firm_id":  { "type": "string", "format": "uuid" },
              "key":      { "type": "string", "description": "The assumption key from the `/app/api/assumptions` catalog." },
              "value":    { "description": "One JSON value of the key's declared type." },
              "version":  { "type": "integer", "description": "One-based, per Firm and key; versions are never rewritten or deleted." },
              "set_by":   { "type": "string", "format": "uuid", "description": "The Person who recorded the version." },
              "set_at":   { "type": "string", "description": "When the version was recorded." },
              "reason":   { "type": ["string", "null"], "description": "Why the value changed, if the setter gave one." }
            }
          },
          "Entity": {
            "type": "object",
            "required": ["id", "name", "entity_type_id", "jurisdiction_id",
                         "inserted_at", "updated_at"],
            "properties": {
              "id":              { "type": "string", "format": "uuid" },
              "name":            { "type": "string" },
              "entity_type_id":  { "type": "string", "format": "uuid" },
              "jurisdiction_id": { "type": "string", "format": "uuid" },
              "inserted_at":     { "type": "string" },
              "updated_at":      { "type": "string" }
            }
          },
          "Project": {
            "type": "object",
            "required": ["id", "code", "name", "status", "brand", "firm_id", "entity_id",
                         "inserted_at", "updated_at"],
            "properties": {
              "id":                 { "type": "string", "format": "uuid" },
              "code":               { "type": "string",
                                      "description": "Stable slug, e.g. `acme-llc-formation`." },
              "name":               { "type": "string" },
              "status":             { "type": "string",
                                      "description": "`open`, `closed`, or `archived`." },
              "brand":              { "type": "string",
                                      "description": "The house brand this Project belongs to; changed only with its owning Firm." },
              "firm_id":            { "type": ["string", "null"], "format": "uuid",
                                      "description": "The owning Firm, or null until the Project is assigned." },
              "entity_id":          { "type": "string", "format": "uuid" },
              "description":        { "type": ["string", "null"] },
              "drive_folder_id":    { "type": ["string", "null"],
                                      "description": "The Project's Drive ingest folder id, or `null` before it is provisioned." },
              "repository_url":     { "type": ["string", "null"],
                                      "description": "The Project's one source repository, as a whole URL on any forge, or `null` when none is recorded." },
              "git_initialized_at": { "type": ["string", "null"] },
              "forge_provisioned_at": { "type": ["string", "null"],
                                      "description": "Stamped only once `repository_url` was created or adopted; `null` means not done or unknown." },
              "closed_at":          { "type": ["string", "null"] },
              "calendar_id":        { "type": ["string", "null"],
                                      "description": "The Project's shared Google Calendar id, or `null` before it is created." },
              "calendar_timezone": { "type": ["string", "null"], "description": "Explicit IANA time zone for the Project." },
              "booking_url":        { "type": ["string", "null"],
                                      "description": "Where the client books time with the firm, or `null`. Cleared when the Project closes." },
              "onboarding_jurisdiction": { "type": ["string", "null"],
                                      "description": "The jurisdiction an onboarding Notation's Clauses bind to (the state whose law and arbitration seat an engagement letter names), or `null` before it is chosen." },
              "inserted_at":        { "type": "string" },
              "updated_at":         { "type": "string" }
            }
          },
          "ProjectSelector": {
            "type": "object",
            "description": "Exactly one of the two selects the work. Both together, or neither, is a 400 — `all` beside a code would leave it ambiguous whether the code narrowed the sweep or was ignored.",
            "properties": {
              "project_code": { "type": ["string", "null"],
                                "description": "One Project code. Omit when `all` is true." },
              "all": { "type": "boolean", "default": false,
                       "description": "Act on every Project visible to the caller — the same participation-scoped lens `GET /app/api/projects` uses, so an admin sweep can never reach a matter the read surface would hide." }
            }
          },
          "DeadlineMirrorRequest": {
            "type": "object",
            "description": "The ensure door's selector with a dry-run flag beside it: `project_code` and `all` follow the same exactly-one rule.",
            "properties": {
              "project_code": { "type": ["string", "null"],
                                "description": "One Project code. Omit when `all` is true." },
              "all": { "type": "boolean", "default": false,
                       "description": "Reconcile every Project visible to the caller — the same participation-scoped lens `GET /app/api/projects` uses." },
              "dry_run": { "type": "boolean", "default": false,
                           "description": "Plan the mirror without making writes — the door answers what it would insert, patch, and delete." }
            }
          },
          "SlackLifecycleRequest": {
            "type": "object",
            "description": "The ensure door's selector with a dry-run flag beside it: `project_code` and `all` follow the same exactly-one rule.",
            "properties": {
              "project_code": { "type": ["string", "null"],
                                "description": "One Project code. Omit when `all` is true." },
              "all": { "type": "boolean", "default": false,
                       "description": "Act on every Project visible to the caller." },
              "dry_run": { "type": "boolean", "default": false,
                           "description": "Report what would be archived or unarchived without changing any channel." },
              "archive_only": { "type": "boolean", "default": false,
                                "description": "Only archive a closed or archived Project's recorded channel. An active Project link refuses the operation." }
            }
          },
          "SlackIntegrationRequest": {
            "type": "object",
            "required": ["project_code"],
            "properties": {
              "project_code": { "type": "string" },
              "event": { "type": ["string", "null"],
                         "enum": ["project_opened", "project_closed", "project_reconciled", "integration_unavailable", null],
                         "description": "Required by `notify`, absent for `ensure`. A closed vocabulary: the notice text is derived from the kind, so no caller-supplied prose reaches a channel." }
            }
          },
          "IntegrationReport": {
            "type": "object",
            "required": ["results"],
            "properties": {
              "results": {
                "type": "array",
                "items": {
                  "type": "object",
                  "required": ["project_code", "outcome"],
                  "properties": {
                    "project_code": { "type": "string" },
                    "outcome": { "type": "string",
                                 "description": "A closed slug naming what happened. Never a provider URL, page id, or channel id — those stay on the firm side." },
                    "detail": { "type": "string",
                                "description": "Operator-facing detail, such as how many pages carry one code." },
                    "calendar_recorded": { "type": "boolean", "description": "Whether the Project has a stored Calendar ID, when known to the deadline mirror." },
                    "pending_changes": { "type": "integer", "minimum": 0, "description": "Event changes planned by a successful deadline mirror dry run." },
                    "provider_reason": { "type": "string", "description": "Sanitized class of a Calendar provider failure." },
                    "provider_action": { "type": "string", "description": "Calendar provider operation that failed, when known." }
                  }
                }
              }
            }
          },
          "OpenMatterRequest": {
            "type": "object",
            "required": ["name", "code", "client_id", "entity_id", "attestation"],
            "properties": {
              "firm_id": { "type": "string", "format": "uuid",
                           "description": "Optional explicit Firm. Supply together with brand. Owner or an Admin authorized to manage the target Firm may select it." },
              "brand": { "type": "string",
                         "description": "Optional brand key worn by firm_id. Omit both fields to use the request brand. A mismatched pair is refused before opening." },
              "name":         { "type": "string", "description": "The matter's display name." },
              "code":         { "type": "string",
                                "description": "The matter's code, stored exactly as given — lowercase letters, digits, and single hyphens, starting and ending with a letter or digit, at most 80 characters. Required. A code is unique within the Firm. A code already in use is refused with 409. Rename it later with POST /app/api/projects/{id}/code." },
              "client_id":    { "type": "string", "format": "uuid",
                                "description": "The client of record — a pre-existing `client`-role person, never a firm attorney." },
              "entity_id":    { "type": "string", "format": "uuid",
                                "description": "The pre-existing entity the matter opens against." },
              "jurisdiction_id": { "type": ["string", "null"], "format": "uuid",
                                    "description": "The matter's governing jurisdiction, when settled at open." },
              "onboarding_jurisdiction": { "type": ["string", "null"],
                                            "description": "Canonical code for the onboarding letter's governing law and arbitration seat. Defaults to the owning Firm's legal Entity jurisdiction when recorded." },
              "description":  { "type": ["string", "null"], "description": "The matter's scope narrative." },
              "attestation":  { "type": "boolean",
                                "description": "The opening attorney's conflict attestation. Must be true; a missing attestation is refused. Affirms the attorney has checked for conflicts, and that either none prevent opening this Project or this Project is not legal advice. The attester is the authenticated session's person — never taken from this body." },
              "status":       { "type": "string", "enum": ["closed"],
                                "description": "Open the matter already closed — an engagement that ended before anyone opened its row. Omit for the ordinary open. Requires closed_at; refused if closed_at is present without this." },
              "closed_at":    { "type": ["string", "null"], "format": "date-time",
                                "description": "Required exactly when status is \"closed\". Validated the same way POST /app/api/projects/{id}/lifecycle validates an effective time: may not precede the matter's own open or fall in the future." }
            },
            "example": {
              "name": "Acme LLC — Formation",
              "code": "acme-llc-formation",
              "client_id": "0199a1f0-0000-7000-8000-000000000001",
              "entity_id": "0199a1f0-0000-7000-8000-000000000002",
              "description": "Delaware LLC formation.",
              "attestation": true
            }
          },
          "UpdateProjectRequest": {
            "type": "object",
            "description": "A patch. Every field is optional: send only what you want to change. Absent — or an explicit \
                            JSON `null` — leaves a column exactly as it was; an empty string clears it. No column is ever \
                            blanked out because the body did not mention it, so a caller that knows about three fields \
                            cannot erase the other five. Any field not listed here — `status` and `closed_at` included — \
                            is rejected with `400` rather than silently ignored; move a matter's lifecycle through \
                            `POST /app/api/projects/{id}/lifecycle` instead.",
            "properties": {
              "name":        { "type": "string",
                               "description": "Omit to leave unchanged. The one field with no clear operation: a blank \
                                               name is rejected rather than applied, because a matter with no name is not \
                                               a state a patch may produce." },
              "entity_id":   { "type": "string", "format": "uuid",
                               "description": "Omit to leave the matter's entity unchanged; a value moves it. \
                                               `projects.entity_id` is NOT NULL, so there is no clear operation — a JSON `null` \
                                               is accepted but treated as omission (leaves the entity unchanged), never as a clear." },
              "firm_id":     { "type": "string", "format": "uuid",
                               "description": "Set only together with `brand`. Owner may target any Firm; Admin must hold `manage_membership` on the target Firm. The CLI resolves the Firm name from `GET /app/api/firms`." },
              "brand":       { "type": "string",
                               "description": "Set only together with `firm_id`, and only to a brand that Firm wears." },
              "description": { "type": "string",
                               "description": "A client-safe scope summary. Editing requires firm-side Project participation. \
                                               Send an empty string to clear it. Leave it out or send JSON `null` \
                                               to preserve the current value." },
              "repository_url": { "type": "string",
                               "description": "The matter's source repository, as its exact clone URL. Editing requires \
                                               firm-side Project participation. Omit to leave unchanged; a blank string clears it. \
                                               A value is an absolute https URL with no credentials, query, fragment, trailing \
                                               slash, or .git suffix. When the deployment configures NAVIGATOR_FORGEJO_ROOT_URL, \
                                               it is <forgejo-root>/<organization>/<project-code> on that Forgejo." },
              "internal_slack_channel_url": { "type": "string",
                               "description": "The lawyer-only Slack channel. Omit to leave unchanged; a blank string clears it." },
              "external_slack_channel_url": { "type": "string",
                               "description": "The Slack channel shared with the client. Omit to leave unchanged; a blank string clears it." },
              "private_notion_page_url": { "type": "string",
                               "description": "The firm-only Notion page. Omit to leave unchanged; a blank string clears it." },
              "shared_notion_page_url": { "type": "string",
                               "description": "The Notion page shared with the client. Omit to leave unchanged; a blank string clears it." },
              "calendar_id": { "type": "string",
                               "description": "The Project's shared Google Calendar id. Omit to leave unchanged; a blank string clears it." },
              "drive_folder_id": { "type": "string",
                               "description": "The Project's Drive ingest folder id, in the Firm's Projects shared drive. Omit to leave unchanged; a blank string clears it. Refused when another matter already records the folder, or when the deployment's Drive provider does not find it as a live folder in that drive. The response's navigator-drive-folder-check header is verified when Drive confirmed the folder and skipped when the deployment has no Drive provider." },
              "calendar_timezone": { "type": "string", "description": "IANA time zone. An empty string restores the jurisdiction-based default." },
              "booking_url": { "type": "string",
                               "description": "The client's booking page, an http(s) URL. Omit to leave unchanged; a blank string clears it." },
              "onboarding_jurisdiction": { "type": "string",
                               "description": "The jurisdiction an onboarding Notation's Clauses bind to (the state whose law and \
                                               arbitration seat an engagement letter names). Omit to leave unchanged; a blank string clears it." }
            },
            "additionalProperties": false,
            "example": {
              "repository_url": "https://forge.example/an-organization/acme"
            }
          },
          "ClosedPitchDeletion": {
            "type": "object",
            "additionalProperties": false,
            "required": ["code", "closed_at", "deadlines", "tasks"],
            "properties": {
              "code": { "type": "string" },
              "closed_at": { "type": "string", "format": "date-time" },
              "deadlines": { "type": "integer", "format": "int64", "minimum": 0 },
              "tasks": { "type": "integer", "format": "int64", "minimum": 0 }
            }
          },
          "TransitionProjectRequest": {
            "type": "object",
            "required": ["transition"],
            "additionalProperties": false,
            "description": "A lifecycle move and its optional effective time.",
            "properties": {
              "transition": {
                "type": "string",
                "enum": ["close", "reopen", "archive"],
                "description": "Which lifecycle move to make. `close` and `archive` stamp `closed_at` \
                                if it is not already stamped (preserving an existing stamp rather than \
                                restarting the retention window); `reopen` clears it. `archive` is \
                                terminal — every transition off it besides a repeated `archive` is \
                                refused."
              },
              "effective_at": {
                "type": ["string", "null"],
                "format": "date-time",
                "description": "When the transition took effect. Optional; rejected in the future or before \
                                matter-open. Reopen effective time requires PostgreSQL lifecycle authority. A supplied valid value \
                                replaces an existing close stamp so the retention start can be corrected."
              },
              "close_deadlines": {
                "type": "string",
                "enum": ["cancel", "complete"],
                "description": "Confirms the closeout of open Tasks and chooses how to resolve open Deadlines. Required on close when either is open. The same transaction marks remaining Tasks done with a no-action-needed resolution."
              },
              "reason": {
                "type": ["string", "null"],
                "enum": ["pitch_declined", "pitch_lapsed", "pitch_withdrawn", "pitch_superseded", "engagement_completed", "client_terminated", "firm_withdrew", "new_matter_event", null],
                "description": "Required for a first close and an attested reopen. Use new_matter_event for reopening. Pitch reasons apply only before onboarding; active-matter reasons apply only after onboarding. A pitch also requires an offboarding document."
              }
            },
            "example": {
              "transition": "close",
              "effective_at": "2026-01-15T00:00:00Z"
            }
          },
          "RecordAdversityRequest": {
            "type": "object",
            "additionalProperties": false,
            "description": "Exactly one of `person_id`, `entity_id`, `person_email`, or `entity_name` names the referenced party.",
            "properties": {
              "person_id":    { "type": "string", "format": "uuid" },
              "entity_id":    { "type": "string", "format": "uuid" },
              "person_email": { "type": "string", "format": "email" },
              "entity_name":  { "type": "string" },
              "subject":      { "type": "string", "enum": ["entity", "client_dri"], "default": "entity",
                                "description": "Which side of the client the edge starts from: the matter's Entity, or its client DRI." }
            },
            "example": {
              "entity_name": "Widget Works LLC",
              "subject": "entity"
            }
          },
          "AddParticipantRequest": {
            "type": "object",
            "additionalProperties": false,
            "description": "DRI fields are refused with 400; use PUT or DELETE on the participant's /dri endpoint for an authorized, audited marker change.",
            "required": ["person_id"],
            "properties": {
              "person_id":     { "type": "string", "format": "uuid",
                                 "description": "An existing person to add to the matter. Their participation is derived from `persons.role` and is not an input." }
            },
            "example": {
              "person_id": "0199a1f0-0000-7000-8000-000000000003"
            }
          },
          "UpdateParticipantRequest": {
            "type": "object",
            "additionalProperties": false,
            "description": "DRI fields are refused with 400; use PUT or DELETE on the participant's /dri endpoint for an authorized, audited marker change.",
            "required": ["person_id"],
            "properties": {
              "person_id":     { "type": "string", "format": "uuid",
                                 "description": "The person the row should name (may differ from the current one). The participation is re-derived from that person's `persons.role`." }
            },
            "example": {
              "person_id": "0199a1f0-0000-7000-8000-000000000003"
            }
          },
          "Participation": {
            "type": "object",
            "required": ["id", "person_id", "project_id", "participation",
                         "inserted_at", "updated_at"],
            "properties": {
              "id":            { "type": "string", "format": "uuid" },
              "person_id":     { "type": "string", "format": "uuid" },
              "project_id":    { "type": "string", "format": "uuid" },
              "participation": { "type": "string" },
              "inserted_at":   { "type": "string" },
              "updated_at":    { "type": "string" }
            }
          },
          "CreateNotationRequest": {
            "type": "object",
            "description": "Exactly one of template_code or draft_code, plus client_email. Both code keys are invalid even when the values match. The chosen code is trimmed and opened as the canonical template.",
            "required": ["client_email"],
            "properties": {
              "template_code": { "type": "string",
                                 "description": "Canonical template code. Read from the matter's git repo first, then the bundled firm catalog. Provide this or draft_code, not both. Trimmed; must not be blank." },
              "draft_code":    { "type": "string",
                                 "description": "The same template code under the lawyer's name for a Template (a Draft). Provide this or template_code, not both. Trimmed; must not be blank." },
              "client_email":  { "type": "string", "format": "email",
                                 "description": "The client the notation is bound to. Resolved by email; a `client`-role Person is created on first sight and attached to the matter. Trimmed; must not be blank." },
              "delivery":      { "type": "string", "enum": ["embedded", "emailed"], "default": "embedded",
                                 "description": "How the client receives the signing link after a lawyer sends the rendered document. With emailed delivery, the signature provider emails the client directly." }
            },
            "oneOf": [
              { "required": ["template_code"] },
              { "required": ["draft_code"] }
            ],
            "example": {
              "template_code": "retainer",
              "client_email": "client@example.com"
            }
          },
          "CreateNotationResponse": {
            "type": "object",
            "required": ["notation_id", "created"],
            "properties": {
              "notation_id": { "type": "string", "format": "uuid" },
              "created": { "type": "boolean", "description": "False when the unsigned run already exists and the requested email was not applied." }
            }
          },
          "AnswerStepRequest": {
            "type": "object",
            "required": ["question_code", "value"],
            "properties": {
              "question_code": { "type": "string",
                                 "description": "The step being answered. Must match the code the questionnaire is currently asking (trimmed); an out-of-order code is rejected with 409." },
              "value":         { "type": "string",
                                 "description": "The answer value, verbatim (not trimmed — a value may carry meaningful whitespace)." },
              "reference_id":  { "type": "string", "format": "uuid",
                                 "description": "For a record/reference question, the id of the picked row; `value` stays its display name. Omit for a free-typed answer." }
            },
            "example": {
              "question_code": "client_full_name",
              "value": "Aquarius Lumen"
            }
          },
          "NotationStep": {
            "oneOf": [
              {
                "type": "object",
                "required": ["status", "question"],
                "properties": {
                  "status":   { "type": "string", "enum": ["needs_answer"] },
                  "question": { "$ref": "#/components/schemas/NotationQuestion" }
                }
              },
              {
                "type": "object",
                "required": ["status"],
                "properties": {
                  "status": { "type": "string", "enum": ["complete"],
                              "description": "The questionnaire reached END; nothing more to answer." }
                }
              }
            ],
            "description": "Where the questionnaire is after recording the answer — discriminated by `status`."
          },
          "NotationQuestion": {
            "type": "object",
            "required": ["id", "code", "prompt", "answer_type", "choices"],
            "properties": {
              "id":          { "type": "string", "format": "uuid" },
              "code":        { "type": "string",
                               "description": "POST this back as `question_code` to answer this step." },
              "prompt":      { "type": "string" },
              "answer_type": { "type": "string",
                               "description": "How to collect the value (e.g. text, choice, record)." },
              "choices":     { "type": "array", "items": { "$ref": "#/components/schemas/QuestionChoice" },
                               "description": "The allowed answers for a choice question; empty otherwise." },
              "help_text":   { "type": "string",
                               "description": "Attorney-authored guidance for this question; omitted when it declares none." }
            }
          },
          "QuestionChoice": {
            "type": "object",
            "required": ["value", "label"],
            "properties": {
              "value": { "type": "string", "description": "Send this as `value` when picking the choice." },
              "label": { "type": "string", "description": "Human-readable label for the choice." }
            }
          },
          "SendIntakeResponse": {
            "type": "object",
            "required": ["notation_id", "recipient"],
            "properties": {
              "notation_id": { "type": "string", "format": "uuid" },
              "recipient":   { "type": "string", "format": "email",
                               "description": "The client address the intake link was dispatched to." }
            }
          },
          "NotationLifecycleResponse": {
            "type": "object",
            "required": ["notation_id", "state"],
            "properties": {
              "notation_id": { "type": "string", "format": "uuid" },
              "state":       { "type": "string",
                               "description": "The notation's workflow state after the transition (e.g. `generate_pdf__retainer_pdf`)." }
            }
          },
          "NotationSignatureResponse": {
            "type": "object",
            "required": ["notation_id", "state", "signature_request_id"],
            "properties": {
              "notation_id":          { "type": "string", "format": "uuid" },
              "state":                { "type": "string",
                                        "description": "The notation's workflow state after dispatch (e.g. `sent_for_signature__pending`)." },
              "signature_request_id": { "type": "string",
                                        "description": "The provider's request id; the inbound completion webhook correlates it back to this notation." }
            }
          },
          "NotationSignatureStatusResponse": {
            "type": "object",
            "required": ["notation_id", "signers"],
            "properties": {
              "notation_id":          { "type": "string", "format": "uuid" },
              "signature_request_id": { "type": "string", "nullable": true,
                                        "description": "The provider's envelope id, or null before the first prepare or send." },
              "provider":             { "type": "string", "nullable": true,
                                        "description": "The provider that executed the request (e.g. `docusign`)." },
              "state":                { "type": "string", "nullable": true,
                                        "description": "Envelope-wide lifecycle state: `draft`, `sent`, `requested`, `completed`, `declined`, `voided`, or `expired`." },
              "sender_view_href":     { "type": "string", "nullable": true,
                                        "description": "Portal route that mints the lawyer's sender-view window on this envelope — the one-click 'open in DocuSign' link; null before the first prepare or send." },
              "signers":              { "type": "array",
                                        "description": "Every declared signer in routing order, with their own step.",
                                        "items": { "type": "object",
                                                   "required": ["role", "signed"],
                                                   "properties": {
                                                     "role":   { "type": "string", "description": "The declared role (e.g. `client`, `firm`)." },
                                                     "signed": { "type": "boolean", "description": "The provider recorded this recipient's completion." }
                                                   } } },
              "provider_placements": { "type": "object", "required": ["envelope_id", "fields"],
                "description": "Present when the caller requests placement readback of a DocuSign draft.",
                "properties": {
                  "envelope_id": { "type": "string" },
                  "fields": { "type": "array", "items": { "type": "object",
                    "properties": {
                      "role": { "type": ["string", "null"] },
                      "field": { "type": "string" },
                      "anchor": { "type": ["string", "null"] },
                      "document_id": { "type": ["string", "null"] },
                      "page": { "type": ["integer", "null"] },
                      "x": { "type": ["integer", "null"] },
                      "y": { "type": ["integer", "null"] }
                    }
                  } }
                }
              },
              "updated_at":           { "type": "string", "nullable": true,
                                        "description": "RFC 3339 timestamp of the durable record's last movement." }
            }
          },
          "AddReviewCommentRequest": {
            "type": "object",
            "required": ["anchor_start", "anchor_end", "quoted_text", "body"],
            "properties": {
              "anchor_start": { "type": "integer",
                                "description": "ProseMirror start position of the covered range." },
              "anchor_end":   { "type": "integer",
                                "description": "ProseMirror end position; must be greater than anchor_start." },
              "quoted_text":  { "type": "string",
                                "description": "The document text the range covered (trimmed)." },
              "body":         { "type": "string",
                                "description": "The comment text. Required and non-blank (trimmed)." }
            },
            "example": {
              "anchor_start": 120,
              "anchor_end": 148,
              "quoted_text": "the indemnification clause",
              "body": "Can we cap this at fees paid?"
            }
          },
          "AddReviewCommentResponse": {
            "type": "object",
            "required": ["comment_id", "communication_id"],
            "properties": {
              "comment_id":       { "type": "string", "format": "uuid" },
              "communication_id": { "type": "string", "format": "uuid",
                                    "description": "The comment's row in the matter's unified conversation log." }
            }
          },
          "DeletionRequestResponse": {
            "type": "object",
            "required": ["request_id", "already_pending"],
            "properties": {
              "request_id":      { "type": "string", "format": "uuid",
                                   "description": "The pending expunge request." },
              "already_pending": { "type": "boolean",
                                   "description": "True when a pending request already existed (the ask was a no-op)." }
            }
          },
          "AddClauseRequest": {
            "type": "object",
            "required": ["body"],
            "properties": {
              "body": { "type": "string",
                        "description": "The clause markdown. Required and non-blank (trimmed)." }
            },
            "example": { "body": "The parties agree to binding arbitration in Clark County, Nevada." }
          },
          "AddClauseResponse": {
            "type": "object",
            "required": ["clause_id"],
            "properties": {
              "clause_id": { "type": "string", "format": "uuid" }
            }
          },
          "MoveClauseRequest": {
            "type": "object",
            "required": ["direction"],
            "properties": {
              "direction": { "type": "string", "enum": ["up", "down"],
                             "description": "`up` moves the clause earlier in render order; anything else moves it later." }
            },
            "example": { "direction": "up" }
          },
          "ContractReviewResponse": {
            "type": "object",
            "required": ["review_id"],
            "properties": {
              "review_id": { "type": "string", "format": "uuid",
                             "description": "The created contract review (deviation analysis attached; matter parked at lawyer_review)." }
            }
          },
          "UpdateBrandPresentationRequest": {
            "type": "object",
            "required": ["typeface", "primary_color"],
            "additionalProperties": false,
            "properties": {
              "typeface": { "type": "string",
                            "description": "A closed catalog id, or \"uploaded\" to use font_family with a font uploaded via the native multipart door.",
                            "enum": ["gorp-serif", "plus-jakarta-sans", "tinos", "system-serif", "system-sans", "uploaded"] },
              "primary_color": { "type": "string",
                            "description": "A #rrggbb hex, refused unless its on-primary text (white or black, whichever contrasts more) clears WCAG AA 4.5:1 and it clears 3:1 against the light page surface." },
              "font_family": { "type": "string",
                            "description": "The CSS font-family name for an uploaded font. Blank clears it." }
            },
            "example": { "typeface": "uploaded", "primary_color": "#007c91", "font_family": "Custom Sans" }
          },
          "Brand": {
            "type": "object",
            "required": ["id", "name", "key"],
            "properties": {
              "id": { "type": "string", "format": "uuid" },
              "name": { "type": "string" },
              "key": { "type": "string" },
              "typeface": { "type": "string" },
              "primary_color": { "type": "string" },
              "accent_color": { "type": "string" },
              "logo_object_key": { "type": "string" },
              "logo_content_type": { "type": "string" },
              "font_family": { "type": "string" },
              "font_object_key": { "type": "string" },
              "font_licence": { "type": "string" }
            }
          },
          "BrandLetterhead": {
            "type": "object",
            "required": ["brand_key", "wordmark", "mark"],
            "properties": {
              "brand_key": { "type": "string" },
              "wordmark": { "type": "string" },
              "mark": { "type": "string", "enum": ["wordmark", "logo"] },
              "logo_object_key": { "type": "string" },
              "firm_legal_name": { "type": "string" },
              "phone": { "type": "string" },
              "email": { "type": "string" },
              "web": { "type": "string" },
              "postal_address": { "type": "string" },
              "font_family": { "type": "string" },
              "font_object_key": { "type": "string" },
              "updated_at": { "type": "string",
                             "description": "RFC 3339 — the revision a render's provenance names." }
            }
          },
          "CreateEntityRequest": {
            "type": "object",
            "required": ["name", "entity_type_id", "jurisdiction_id"],
            "properties": {
              "name":            { "type": "string",
                                   "description": "Trimmed on the way in; must not be blank." },
              "entity_type_id":  { "type": "string", "format": "uuid",
                                   "description": "An existing `/app/api/entity-types` row." },
              "jurisdiction_id": { "type": "string", "format": "uuid",
                                   "description": "An existing `/app/api/jurisdictions` row." }
            },
            "example": {
              "name": "Example Holdings LLC",
              "entity_type_id": "0199a1f0-0000-7000-8000-000000000001",
              "jurisdiction_id": "0199a1f0-0000-7000-8000-000000000002"
            }
          },
          "UpdateEntityRequest": {
            "type": "object",
            "properties": {
              "name":            { "type": "string",
                                   "description": "Omit to leave unchanged; present must not be blank. Immutable for the firm anchor row." },
              "entity_type_id":  { "type": "string", "format": "uuid",
                                   "description": "Omit to leave unchanged. An existing `/app/api/entity-types` row." },
              "jurisdiction_id": { "type": "string", "format": "uuid",
                                   "description": "Omit to leave unchanged. An existing `/app/api/jurisdictions` row." }
            },
            "example": {
              "name": "Example Holdings LLC",
              "entity_type_id": "0199a1f0-0000-7000-8000-000000000001",
              "jurisdiction_id": "0199a1f0-0000-7000-8000-000000000002"
            }
          },
          "Jurisdiction": {
            "type": "object",
            "required": ["id", "name", "code", "jurisdiction_type", "inserted_at", "updated_at"],
            "properties": {
              "id":          { "type": "string", "format": "uuid" },
              "name":        { "type": "string" },
              "code":        { "type": "string",
                               "description": "Short code, e.g. `NV`, `CA`, `US`." },
              "jurisdiction_type": { "type": "string",
                                     "enum": ["state", "country"],
                                     "description": "`state` (US state or DC) or `country` (federal sovereign)." },
              "inserted_at": { "type": "string" },
              "updated_at":  { "type": "string" }
            }
          },
          "EntityType": {
            "type": "object",
            "required": ["id", "name", "inserted_at", "updated_at"],
            "properties": {
              "id":          { "type": "string", "format": "uuid" },
              "name":        { "type": "string" },
              "inserted_at": { "type": "string" },
              "updated_at":  { "type": "string" }
            }
          },
          "ValidateRequest": {
            "type": "object",
            "required": ["contents"],
            "properties": {
              "contents":      { "type": "string",
                                 "description": "Raw markdown body, including any YAML frontmatter." },
              "path":          { "type": "string",
                                 "description": "Pretend filename so rules that key off the path \
                                                 (e.g. N103 snake_case) have something to read. \
                                                 Defaults to `template.md`." },
              "markdown_only": { "type": "boolean",
                                 "description": "Lint with `navigator_markdown_only_rules` instead \
                                                 of the default Neon Law Navigator notation set." }
            },
            "example": {
              "contents":
                "---\nkind: trust\ntitle: Trust\nrespondent_type: entity\nconfidential: false\n\
                 questionnaire:\n  BEGIN:\n    _: END\n  END: {}\n\
                 workflow:\n  BEGIN:\n    next: lawyer_review\n  \
                 lawyer_review:\n    next: onchain\n  \
                 onchain:\n    next: END\n  END: {}\n---\n\nBody.\n",
              "path": "trust.md"
            }
          },
          "ValidateResponse": {
            "type": "object",
            "required": ["path", "clean", "violations"],
            "properties": {
              "path":       { "type": "string" },
              "clean":      { "type": "boolean" },
              "violations": { "type": "array",
                              "items": { "$ref": "#/components/schemas/ValidationViolation" } }
            },
            "example": { "path": "trust.md", "clean": true,
                         "violations": [ { "code": "N112", "line": 15,
                           "message": "workflow step `onchain` is allowed but its automation is not built yet (from state `onchain`)" } ] }
          },
          "ValidationViolation": {
            "type": "object",
            "required": ["code", "line", "message"],
            "properties": {
              "code":    { "type": "string", "description": "Rule code, e.g. `S101`, `N101`." },
              "line":    { "type": "integer", "format": "int32" },
              "message": { "type": "string" }
            }
          }
        }
      }
    })
}

/// Every `/app/api/*` path key declared in [`document`]. Public so the
/// drift test in `web/tests/openapi_drift.rs` can compare it against
/// the routes registered in [`crate::api::routes`].
#[must_use]
pub fn documented_paths() -> Vec<String> {
    let doc = document();
    doc["paths"]
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

/// Every operation of `doc` as its uppercase method, its path, and its body.
fn each_operation(doc: &Value) -> impl Iterator<Item = (String, String, &Value)> {
    let paths = doc["paths"].as_object().into_iter().flatten();
    paths.flat_map(|(path, methods)| {
        let methods = methods.as_object().into_iter().flatten();
        methods.map(|(verb, operation)| (verb.to_uppercase(), path.clone(), operation))
    })
}

/// Every operation declared in [`document`] as an uppercase
/// `(HTTP method, path)` pair — one entry per method key under each
/// path. This is the operation-level view of the document that
/// `web/tests/openapi_drift.rs` compares against
/// [`crate::api::documented_api_operations`], so the drift guard is
/// path+method, not path-only: an undocumented method on an
/// already-documented path is now caught.
#[must_use]
pub fn documented_operations() -> Vec<(String, String)> {
    each_operation(&document())
        .map(|(verb, path, _)| (verb, path))
        .collect()
}

/// MCP tools that legitimately carry no `x-mcp-tool` annotation, each
/// with the reason it has no `/app/api` twin. An entry here is a
/// decision; the absence of an entry is what
/// `every_tool_names_an_api_operation` refuses.
///
/// Keep this list short. The orphan guard is the ratchet that keeps a new
/// tool going through the same command layer the API route uses instead
/// of reaching into `store::` on its own — an exemption opts a tool out
/// of that pressure, so it needs a reason a reader can disagree with.
pub const TOOLS_WITHOUT_AN_API_OPERATION: &[(&str, &str)] = &[
    ("list_overdue_work", "Combines the existing Task and Deadline reads into one time-zone-aware connector page."),
    ("complete_verified_work", "Combines the existing Task Resolution and overdue Deadline transitions in one explicit connector batch."),
    ("search_project_records", "Searches only within the private Assistant Chat context, which is available through the chat turn route."),
    ("read_project_document", "Reads a citation within the private Assistant Chat context, which is available through the chat turn route."),
    ("start_formation", "Opens a Project formation through the same intake engine as the website start form. The web form is outside /app/api."),
    ("resume_formation", "Reads the signed-in respondent's next formation question through the intake engine. The corresponding web page is outside /app/api."),
    ("answer_formation", "Records the signed-in respondent's answer through the intake engine. The corresponding web form is outside /app/api."),
    (
        "notation_handoff",
        "Checks the connector's Project grant and returns a link to the existing authenticated Notation browser pages outside /app/api.",
    ),
    (
        "list_public_pages",
        "Public neonlaw.com page URLs for crawlers and language models, with no API command twin.",
    ),
    (
        "list_templates",
        "Public bundled Template metadata and intent clarification are compiled reference lookups, with no API command twin.",
    ),
    (
        "project_skill_list",
        "No route today. Project Skills are compiled reference data; the CLI and MCP share rules::project_skill_catalog.",
    ),
    (
        "project_skill_show",
        "No route today. A playbook is read from the same compiled catalog as navigator project skill show.",
    ),
    (
        "glossary_list",
        "No route today. The glossary is public reference data compiled into \
         the binary; the `/glossary` page and `navigator glossary list` read \
         the same embedded terms, so there is no command for an API \
         operation to share.",
    ),
    (
        "glossary_show",
        "No route today. One term's definition is the same embedded entry \
         the `/glossary` page anchors and `navigator glossary show` prints, \
         so there is no command for an API operation to share.",
    ),
    (
        "list_tools",
        "Protocol, not capability: it enumerates the catalog itself. The \
         OpenAPI document is the API surface's own equivalent, so an \
         operation for it would be circular.",
    ),
    (
        "bulk_import",
        "No route today. Bulk contact loading is agent-only; the API door \
         exposes single-record `POST /app/api/people` and nothing that \
         takes a batch.",
    ),
    (
        "list_deadlines",
        "No route today. Deadline reads are an MCP-only aggregate over the \
         existing Project-scoped deadline query, so there is no API operation \
         for the tool to share.",
    ),
    (
        "project_status",
        "No route today. It is an MCP-only aggregate over three existing \
         Project-scoped queries (deadlines, notation events, participation), \
         so there is no single API operation for the tool to share.",
    ),
    (
        "delete_closed_repository",
        "No route today. Deleting a forge repository is a supervised, \
         confirmation-gated destructive act with no HTTP-side command to \
         share — there is no `DELETE /app/api/projects/{id}/repository` — \
         and adding one would give a second, un-gated door onto the same \
         irreversible operation.",
    ),
    (
        "search_case_law",
        "No route today. The sandbox session loop invokes read-only \
         CourtListener search as a detour inside a metered completion; the \
         subscriber's door is the sandbox session itself, and a public API \
         operation would bypass the credit meter and the outbound \
         query sanitization.",
    ),
    (
        "search_legal_aid",
        "No route today. Same shape as `search_case_law`: a read-only \
         Descrybe search the completion loop may call, metered and \
         sanitized only inside the sandbox session — there is no \
         HTTP-side command for an operation to share.",
    ),
];

/// Request types for the court-date queue, shared by the agent and the HTTP API.
fn add_court_date_schemas(document: &mut Value) {
    let base = "/app/api/projects/{id}/court-date-proposals";
    let schemas = &mut document["components"]["schemas"];
    let num = json!({"type":"number","minimum":0,"maximum":1});
    schemas["CourtDateRect"] = json!({"type":"object","required":["x","y","width","height"],"properties":{
        "x":num,"y":num,"width":num,"height":num}});
    schemas["ForgejoCitationPin"] = mcp::tools::project_deadlines::forgejo_pin_schema();
    schemas["FilingRecord"] = mcp::tools::project_deadlines::filing_schema();
    schemas["CourtDateEvidence"] = json!({"type":"object","required":["role","id","sha256_hex","page"],"properties":{
        "role":{"enum":["signed_order","trigger","authority","hearing_notice","proof_of_service","court_calendar","clerk_confirmation"]},"id":{"type":"string","format":"uuid"},
        "sha256_hex":{"type":"string","pattern":"^[0-9a-f]{64}$"},"page":{"type":"integer","minimum":1},
        "rects":{"type":"array","items":{"$ref":"#/components/schemas/CourtDateRect"}},
        "excerpt":{"type":"string","maxLength":4096,"description":"Exact passage from the filed clerk email"},
        "forgejo":{"$ref":"#/components/schemas/ForgejoCitationPin"}}});
    schemas["CourtDateCalculation"] = json!({"type":"object","required":["trigger","trigger_on","offset_days","counting_basis","authority_kind"],
       "properties":{"trigger":{"type":"string"},"trigger_on":{"type":"string","format":"date"},"offset_days":{"type":"integer"},
       "counting_basis":{"enum":["calendar_days","court_days","holidays"]},"authority_kind":{"enum":["statute","court_rule","case_law"]}}});
    schemas["CourtDateDraft"] = json!({"type":"object","additionalProperties":false,"required":["kind","title"],
        "properties":{"kind":{"enum":["signed_order","calculated","court_setting"]},"title":{"type":"string","maxLength":200},"timezone":{"type":"string"},
            "due_at":{"type":"string","format":"date-time"},"due_on":{"type":"string","format":"date"},"cutoff":{"type":"string"},
            "category":{"enum":model::project_deadlines::CATEGORIES},"calendar_role":{"enum":model::project_deadlines::CALENDAR_ROLES},
            "hearing":{"type":"object","properties":{
                "duration_minutes":{"type":"integer","minimum":1,"maximum":1440},"location":{"type":"string"},
                "timezone":{"type":"string","description":"IANA time zone the appearance's start is read in. It does not move the start."},
                "appearance":{"type":"object","properties":{
                    "kind":{"enum":["trial_day","deposition"]},
                    "additional_starts":{"type":"array","items":{"type":"string","format":"date-time"}},
                    "cancel":{"type":"boolean"},
                    "deponent_role":{"enum":["party","non_party","expert"]},"taken_by":{"enum":["firm","opponent"]}
                }},
                "prep":{"type":"array","items":{"type":"object","required":["title","due_at","effort_minutes"],"properties":{
                    "title":{"type":"string","maxLength":200},"due_at":{"type":"string","format":"date-time"},
                    "effort_minutes":{"type":"integer","minimum":0}
                }}}
            }},
            "invitation_uid":{"type":"string","description":"UID of a linked Project Calendar invitation for context"},
            "internal_target_id":{"type":"string","format":"uuid","description":"An internal Project Deadline for context"},
            "calculation":{"$ref":"#/components/schemas/CourtDateCalculation"},
            "evidence":{"type":"array","maxItems":32,"items":{"$ref":"#/components/schemas/CourtDateEvidence"}}}});
    let revision = json!({"type":"integer","minimum":1});
    let uuid = json!({"type":"string","format":"uuid"});
    let draft = json!({"$ref":"#/components/schemas/CourtDateDraft"});
    let paths = &mut document["paths"];
    paths[base]["post"]["x-mcp-tool"] = json!("queue_court_date");
    for (suffix, method, schema) in [
        (
            "",
            "post",
            json!({"type":"object","additionalProperties":false,"required":["request_id","draft"],"properties":{
            "request_id":uuid,"target_deadline_id":uuid,"draft":draft}}),
        ),
        (
            "/{proposal_id}",
            "patch",
            json!({"type":"object","additionalProperties":false,"required":["revision","draft"],"properties":{"revision":revision,"draft":draft}}),
        ),
        (
            "/{proposal_id}/confirm",
            "post",
            json!({"type":"object","additionalProperties":false,"required":["revision"],"properties":{
                "revision":revision,"operative_setting":{"type":"boolean"}}}),
        ),
        (
            "/{proposal_id}/return",
            "post",
            json!({"type":"object","additionalProperties":false,"required":["revision","reason"],"properties":{"revision":revision,"reason":{"type":"string"}}}),
        ),
    ] {
        paths[format!("{base}{suffix}")][method]["requestBody"]["content"]["application/json"]
            ["schema"] = schema;
    }
    let page = format!("{base}/{{proposal_id}}/evidence/{{index}}");
    paths[format!("{page}/forgejo")] = json!({"get":{
        "summary":"Open the cited Forgejo file at the verified commit",
        "parameters":paths[&page]["get"]["parameters"],
        "responses":{
            "303":{"description":"The source file at the verified Forgejo repository and commit"},
            "401":{"description":"Authentication required"},
            "403":{"description":"The source is restricted"},
            "404":{"description":"No accessible citation at this revision"},
            "409":{"description":"The stored provenance no longer matches the repository"},
            "503":{"description":"Forgejo is unavailable"}
        }
    }});
}

/// Every `x-mcp-tool` value in [`document`], paired with the operation
/// carrying it, as `(tool, METHOD, path)`.
#[must_use]
pub fn annotated_mcp_tools() -> Vec<(String, String, String)> {
    each_operation(&document())
        .filter_map(|(verb, path, operation)| {
            let tool = operation.get("x-mcp-tool")?.as_str()?;
            Some((tool.to_owned(), verb, path))
        })
        .collect()
}

/// Firm journal commands share the Firm capability resolver and require authenticated admin-tier access.
fn add_journal_operations(document: &mut Value) {
    for (suffix, method, id, summary) in [
        (
            "/audits",
            "get",
            "firmJournalAudits",
            "Read bounded reconciliation audit history and checkpoints",
        ),
        (
            "/preview",
            "post",
            "previewFirmJournal",
            "Validate a balanced posting and evidence without persistence",
        ),
        (
            "/migration-triage",
            "get",
            "firmJournalMigrationTriage",
            "Read legacy journal timestamp gaps requiring evidence",
        ),
        (
            "/statement",
            "get",
            "firmJournalStatement",
            "Read separate account and asset balances for a Firm or Project",
        ),
        (
            "/signals",
            "get",
            "readJournalSignals",
            "Read verified reconciliation wake-up signals after a cursor",
        ),
        (
            "/solana",
            "post",
            "readSolanaEvidence",
            "Read one finalized Solana instruction or network fee into private evidence",
        ),
        (
            "",
            "get",
            "listFirmJournal",
            "Read the Firm-owned immutable journal",
        ),
        (
            "",
            "post",
            "postFirmJournal",
            "Post a balanced exact-quantity Journal Entry",
        ),
        (
            "/reconcile",
            "post",
            "reconcileFirmJournal",
            "Reconcile explicit linked sources with bound repair approvals",
        ),
        (
            "/mercury",
            "post",
            "readMercuryEvidence",
            "Read one Mercury transaction and file private evidence",
        ),
        (
            "/mercury/import",
            "post",
            "importMercuryWindow",
            "Bulk-import a bounded Mercury posted-date window into Project costs with Project allocation by code token",
        ),
    ] {
        let path = format!("/app/api/firms/{{id}}/journal{suffix}");
        document["paths"][&path][method] = json!({
            "operationId": id, "summary": summary, "tags": ["Firms"],
            "parameters": [{"name":"id","in":"path","required":true,"schema":{"type":"string","format":"uuid"}}],
            "responses": {"401":{"description":"Authenticated session required"},"403":{"description":"Firm journal capability required"},"200":{"description":"Read or reconciliation result"},"201":{"description":"Immutable entry identity"},"404":{"description":"Firm unavailable to this actor"},"409":{"description":"Idempotency key content conflicts"},"422":{"description":"Journal invariant refused"},"502":{"description":"Bank evidence unavailable"}}
        });
        if method == "post" {
            document["paths"][&path][method]["requestBody"] = json!({"required":true,"content":{"application/json":{"schema":{"type":"object"}}}});
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        base_url_for, document, document_with_base, documented_operations, documented_paths,
    };

    #[test]
    fn the_finance_operations_are_documented() {
        let ops = documented_operations();
        for (method, path) in [
            ("GET", "/app/api/projects/{id}/finance"),
            ("POST", "/app/api/projects/{id}/finance/run"),
        ] {
            assert!(ops.contains(&(method.to_string(), path.to_string())));
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one assertion per documented operation
    fn documented_operations_expands_paths_into_method_pairs() {
        let ops = documented_operations();
        // Every documented path/method pair is present, uppercased.
        assert!(ops.contains(&("GET".to_string(), "/app/api/people".to_string())));
        assert!(ops.contains(&("POST".to_string(), "/app/api/people".to_string())));
        assert!(ops.contains(&("PATCH".to_string(), "/app/api/people/{id}".to_string())));
        assert!(ops.contains(&("DELETE".to_string(), "/app/api/people/{id}".to_string())));
        assert!(ops.contains(&("POST".to_string(), "/app/api/entities".to_string())));
        assert!(ops.contains(&("PATCH".to_string(), "/app/api/brands/{key}".to_string())));
        assert!(ops.contains(&("PATCH".to_string(), "/app/api/entities/{id}".to_string())));
        assert!(ops.contains(&("DELETE".to_string(), "/app/api/entities/{id}".to_string())));
        assert!(ops.contains(&("PATCH".to_string(), "/app/api/projects/{id}".to_string())));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/project-surfaces/{id}".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/projects/{id}/participants".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/projects/{id}/relationships/adverse".to_string()
        )));
        assert!(ops.contains(&(
            "PATCH".to_string(),
            "/app/api/projects/{id}/participants/{role_id}".to_string()
        )));
        assert!(ops.contains(&(
            "DELETE".to_string(),
            "/app/api/projects/{id}/participants/{role_id}".to_string()
        )));
        assert!(ops.contains(&(
            "GET".to_string(),
            "/app/api/projects/{id}/notation-inventory".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/projects/{id}/notations".to_string()
        )));
        assert!(ops.contains(&(
            "GET".to_string(),
            "/app/api/notations/{id}/answers".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/notations/{id}/answers".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/notations/{id}/intake".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/notations/{id}/approval".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/notations/{id}/signature".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/review-documents/{id}/comments".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/documents/{id}/deletion-requests".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/notations/{id}/clauses".to_string()
        )));
        assert!(ops.contains(&(
            "PATCH".to_string(),
            "/app/api/notations/{id}/clauses/{clause_id}".to_string()
        )));
        assert!(ops.contains(&(
            "DELETE".to_string(),
            "/app/api/notations/{id}/clauses/{clause_id}".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/notations/{id}/clauses/{clause_id}/move".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/projects/{id}/contract-review".to_string()
        )));
        assert!(ops.contains(&(
            "POST".to_string(),
            "/app/api/templates/validate".to_string()
        )));
        assert!(ops.contains(&("POST".to_string(), "/app/api/drafts/validate".to_string())));
        // A GET-only path expands to exactly one operation.
        let jurisdiction_ops: Vec<_> = ops
            .iter()
            .filter(|(_, p)| p == "/app/api/jurisdictions")
            .collect();
        assert_eq!(
            jurisdiction_ops,
            vec![&("GET".to_string(), "/app/api/jurisdictions".to_string())]
        );
        // Methods are always uppercase (the drift guard compares to
        // `api::documented_api_operations`, which is uppercase).
        assert!(ops
            .iter()
            .all(|(m, _)| m.chars().all(|c| c.is_ascii_uppercase())));
    }

    #[test]
    fn base_url_derives_https_from_request_host() {
        // No NAV_BASE_URL set in the test process: a real request host
        // drives the scheme + servers URL, so prod surfaces its own
        // domain without any hard-coded value in source.
        assert_eq!(
            base_url_for(Some("www.neonlaw.com")),
            "https://www.neonlaw.com"
        );
        assert_eq!(
            base_url_for(Some("localhost:8080")),
            "http://localhost:8080"
        );
    }

    #[test]
    fn base_url_falls_back_to_placeholder_without_host() {
        assert_eq!(base_url_for(None), super::PLACEHOLDER_BASE_URL);
    }

    #[test]
    fn document_with_base_threads_host_into_servers_and_contact() {
        let d = document_with_base("https://www.neonlaw.com");
        assert_eq!(d["servers"][0]["url"], "https://www.neonlaw.com");
        assert_eq!(d["info"]["contact"]["url"], "https://www.neonlaw.com");
    }

    #[test]
    fn document_has_openapi_version_and_paths() {
        let d = document();
        assert_eq!(d["openapi"], "3.1.0");
        assert!(d["paths"]["/app/api/people"].is_object());
        assert!(d["paths"]["/app/api/people/{id}"].is_object());
        assert!(d["paths"]["/app/api/entities"].is_object());
        assert!(d["paths"]["/app/api/jurisdictions"].is_object());
        assert!(d["paths"]["/app/api/entity-types"].is_object());
        assert!(d["paths"]["/app/api/templates/validate"]["post"].is_object());
    }

    #[test]
    fn document_declares_each_schema() {
        let d = document();
        let schemas = &d["components"]["schemas"];
        for name in [
            "Person",
            "PersonRole",
            "CreatePersonRequest",
            "ApiError",
            "Entity",
            "CreateEntityRequest",
            "UpdateEntityRequest",
            "Project",
            "OpenMatterRequest",
            "UpdateProjectRequest",
            "TransitionProjectRequest",
            "RecordAdversityRequest",
            "AddParticipantRequest",
            "UpdateParticipantRequest",
            "Participation",
            "CreateNotationRequest",
            "CreateNotationResponse",
            "AnswerStepRequest",
            "NotationStep",
            "NotationQuestion",
            "QuestionChoice",
            "SendIntakeResponse",
            "NotationLifecycleResponse",
            "NotationSignatureResponse",
            "AddReviewCommentRequest",
            "AddReviewCommentResponse",
            "DeletionRequestResponse",
            "AddClauseRequest",
            "AddClauseResponse",
            "MoveClauseRequest",
            "ContractReviewResponse",
            "Jurisdiction",
            "EntityType",
            "ValidateRequest",
            "ValidateResponse",
            "ValidationViolation",
        ] {
            assert!(schemas[name].is_object(), "missing schema {name}");
        }
    }

    #[test]
    fn create_notation_request_requires_exactly_one_code_spelling() {
        let schema = document()["components"]["schemas"]["CreateNotationRequest"].clone();
        assert_eq!(schema["required"][0], "client_email");
        assert_eq!(schema["required"].as_array().unwrap().len(), 1);
        assert!(schema["properties"]["template_code"].is_object());
        assert!(schema["properties"]["draft_code"].is_object());
        assert!(schema["properties"]["client_email"].is_object());
        let branches = schema["oneOf"].as_array().expect("exactly-one oneOf");
        assert_eq!(branches.len(), 2);
        let answer = document()["components"]["schemas"]["AnswerStepRequest"]["properties"].clone();
        assert!(answer.get("template_code").is_none());
        assert!(answer.get("draft_code").is_none());
        let validate = document()["components"]["schemas"]["ValidateRequest"]["properties"].clone();
        assert!(validate.get("template_code").is_none());
        assert!(validate.get("draft_code").is_none());
    }

    #[test]
    fn the_authority_class_enum_lists_every_authority_class() {
        let schema = &document()["paths"]["/app/api/authorities"]["post"]["requestBody"]["content"]
            ["application/json"]["schema"]["properties"]["class"]["enum"];
        let mut documented: Vec<&str> = schema
            .as_array()
            .expect("class enum")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        let mut classes: Vec<&str> = rules::citation::AuthorityClass::ALL
            .iter()
            .map(|class| class.as_str())
            .collect();
        documented.sort_unstable();
        classes.sort_unstable();
        assert_eq!(documented, classes);
    }

    #[test]
    fn id_schemas_are_uuid_strings_not_int32() {
        let d = document();
        for entity in ["Person", "Entity", "Jurisdiction", "EntityType"] {
            let id = &d["components"]["schemas"][entity]["properties"]["id"];
            assert_eq!(id["type"], "string", "{entity}.id should be string");
            assert_eq!(id["format"], "uuid", "{entity}.id should be uuid");
        }
        for path in ["/app/api/people/{id}", "/app/api/entities/{id}"] {
            let params = &d["paths"][path]["get"]["parameters"];
            let id_schema = &params[0]["schema"];
            assert_eq!(id_schema["type"], "string", "{path} id should be string");
            assert_eq!(id_schema["format"], "uuid", "{path} id should be uuid");
        }
    }

    #[test]
    fn top_level_security_requires_auth() {
        let d = document();
        let sec = d["security"].as_array().expect("top-level security array");
        assert!(
            !sec.is_empty(),
            "`/app/api/*` requires OIDC; the OpenAPI doc must declare it at the top level"
        );
        let has_bearer = sec.iter().any(|req| {
            req.as_object()
                .is_some_and(|m| m.contains_key("bearerAuth"))
        });
        let has_cookie = sec.iter().any(|req| {
            req.as_object()
                .is_some_and(|m| m.contains_key("sessionCookie"))
        });
        assert!(
            has_bearer,
            "bearerAuth must be one of the documented schemes"
        );
        assert!(
            has_cookie,
            "sessionCookie must be one of the documented schemes"
        );
    }

    #[test]
    fn no_operation_overrides_security_to_empty() {
        let d = document();
        let paths = d["paths"].as_object().expect("paths object");
        for (path, methods) in paths {
            for (verb, op) in methods.as_object().expect("methods object") {
                let sec = &op["security"];
                assert!(
                    sec.is_null(),
                    "{verb} {path} must inherit the top-level `security` requirement \
                     (no per-op override); got {sec}"
                );
            }
        }
    }

    #[test]
    fn mutating_api_operations_document_authz_failures() {
        let d = document();
        let paths = d["paths"].as_object().expect("paths object");
        for (path, methods) in paths {
            for verb in ["post", "patch", "put", "delete"] {
                let Some(op) = methods.get(verb) else {
                    continue;
                };
                let responses = op["responses"].as_object();
                assert!(
                    responses.is_some(),
                    "{verb} {path} must declare OpenAPI responses"
                );
                let responses = responses.unwrap();
                assert!(
                    responses.contains_key("401"),
                    "{verb} {path} must document the unauthenticated response; API writes are never anonymous"
                );
                // Every write must document how it rejects an authenticated but
                // non-authorized caller. A lawyer-tier-gated door does that with
                // 403 (wrong tier). A client-writable door (any authenticated
                // caller is admitted, then a per-matter scope check runs) does
                // it with 404 — an out-of-scope caller is told the resource does
                // not exist rather than that they lack access. Either satisfies
                // the invariant; a write documenting neither is the bug.
                assert!(
                    responses.contains_key("403") || responses.contains_key("404"),
                    "{verb} {path} must document its authenticated-but-not-authorized rejection (403 for a tier gate, or 404 for a non-disclosing scope gate)"
                );
            }
        }
    }

    #[test]
    fn bearer_and_cookie_schemes_are_declared() {
        let d = document();
        let bearer = &d["components"]["securitySchemes"]["bearerAuth"];
        assert_eq!(bearer["type"], "http");
        assert_eq!(bearer["scheme"], "bearer");
        let cookie = &d["components"]["securitySchemes"]["sessionCookie"];
        assert_eq!(cookie["type"], "apiKey");
        assert_eq!(cookie["in"], "cookie");
        assert_eq!(cookie["name"], "navigator_session");
    }

    #[test]
    fn documented_paths_matches_paths_object() {
        let d = document();
        let mut from_obj: Vec<String> = d["paths"].as_object().unwrap().keys().cloned().collect();
        from_obj.sort();
        let mut from_helper = documented_paths();
        from_helper.sort();
        assert_eq!(from_obj, from_helper);
    }

    #[test]
    fn validate_request_example_is_itself_clean() {
        // The example shipped in the OpenAPI doc is what Swagger's "Try
        // it out" pre-fills. It must lint clean under the default rule
        // set, or the first request a caller sends comes back dirty —
        // a confusing first impression of an endpoint whose whole job
        // is linting. This guards the example against rule drift.
        let d = document();
        let ex = &d["components"]["schemas"]["ValidateRequest"]["example"];
        let contents = ex["contents"].as_str().expect("example.contents string");
        let path = ex["path"].as_str().expect("example.path string");
        let file = rules::SourceFile {
            path: std::path::PathBuf::from(path),
            contents: contents.to_string(),
        };
        let error_codes: Vec<&str> = rules::navigator_default_rules()
            .iter()
            .flat_map(|r| r.lint(&file))
            .filter(|v| rules::severity_for_code(v.code) == rules::Severity::Error)
            .map(|v| v.code)
            .collect();
        // The example must carry no *blocking* errors. Its `onchain` step
        // earns the yellow N112 advisory, which is expected and
        // non-blocking; its mandatory `lawyer_review` gate earns none.
        assert!(
            error_codes.is_empty(),
            "OpenAPI ValidateRequest example must lint free of errors; got {error_codes:?}"
        );
    }

    #[test]
    fn mcp_is_intentionally_absent() {
        let d = document();
        assert!(
            d["paths"]["/mcp"].is_null(),
            "/mcp is JSON-RPC and out of scope for this OpenAPI doc"
        );
    }

    /// Direction 1: every `x-mcp-tool` names a real tool. Catches a typo
    /// or a reference left behind by a renamed tool.
    #[test]
    fn every_x_mcp_tool_names_a_real_tool() {
        let catalog: Vec<String> = mcp::tools::list_tools()
            .iter()
            .filter_map(|t| t["name"].as_str().map(String::from))
            .collect();
        let annotated = super::annotated_mcp_tools();
        assert!(!annotated.is_empty(), "the annotations went missing");
        for (tool, verb, path) in &annotated {
            assert!(
                catalog.contains(tool),
                "`{verb} {path}` names `{tool}`, which is not in mcp::tools::list_tools(); \
                 got catalog {catalog:?}"
            );
        }
    }

    /// Direction 2, and the point of the pair: every tool in the catalog
    /// is named by at least one operation, or is exempt with a reason.
    ///
    /// This is the ratchet. A new tool cannot merge without either naming
    /// its API operation — which is the pressure that keeps it going
    /// through the same command layer rather than reaching into `store::`
    /// on its own — or being written down here as a deliberate exception.
    #[test]
    fn every_tool_names_an_api_operation() {
        let annotated: Vec<String> = super::annotated_mcp_tools()
            .into_iter()
            .map(|(tool, _, _)| tool)
            .collect();
        let exempt: Vec<&str> = super::TOOLS_WITHOUT_AN_API_OPERATION
            .iter()
            .map(|(name, _)| *name)
            .collect();

        for descriptor in mcp::tools::list_tools() {
            let name = descriptor["name"].as_str().unwrap();
            assert!(
                annotated.iter().any(|t| t == name) || exempt.contains(&name),
                "`{name}` is in the MCP catalog but no OpenAPI operation carries \
                 `x-mcp-tool: {name}`. Annotate the operation it shares a command with, \
                 or add it to TOOLS_WITHOUT_AN_API_OPERATION with the reason it has none."
            );
        }
    }

    /// An exemption must be a decision, not an omission: it has to name a
    /// real tool and carry a written reason.
    #[test]
    fn every_exemption_names_a_real_tool_and_gives_a_reason() {
        let catalog: Vec<String> = mcp::tools::list_tools()
            .iter()
            .filter_map(|t| t["name"].as_str().map(String::from))
            .collect();
        let annotated: Vec<String> = super::annotated_mcp_tools()
            .into_iter()
            .map(|(tool, _, _)| tool)
            .collect();

        for (name, reason) in super::TOOLS_WITHOUT_AN_API_OPERATION {
            assert!(
                catalog.contains(&(*name).to_string()),
                "`{name}` is exempted but is not a tool in the catalog"
            );
            assert!(
                reason.len() > 30,
                "`{name}`'s exemption reason is too thin to argue with: `{reason}`"
            );
            assert!(
                !annotated.iter().any(|t| t == name),
                "`{name}` is both exempted and annotated — drop the exemption"
            );
        }
    }

    /// The annotation is on the operation, so a tool inherits that route's
    /// documented authorization failures. Spot-check the shape holds for a
    /// mutating twin rather than trusting the placement.
    #[test]
    fn an_annotated_mutating_operation_still_documents_its_authz_failures() {
        let doc = document();
        let op = &doc["paths"]["/app/api/people/{id}/welcome"]["post"];
        assert_eq!(op["x-mcp-tool"], "send_welcome_email");
        assert!(
            op["responses"]["403"].is_object() || op["responses"]["401"].is_object(),
            "expected a documented authz failure on the annotated operation: {op}"
        );
    }

    /// Draft is Template: the validator is documented under both names, with
    /// the same request and response shapes and security, its own operation
    /// id, and no MCP tool of its own (the canonical operation names it).
    #[test]
    fn the_draft_validator_twin_is_documented_beside_the_canonical_operation() {
        let doc = document();
        let canonical = &doc["paths"]["/app/api/templates/validate"]["post"];
        let twin = &doc["paths"]["/app/api/drafts/validate"]["post"];
        assert!(twin.is_object(), "the twin is documented");
        assert_eq!(canonical["operationId"], "validateTemplate");
        assert_eq!(twin["operationId"], "validateDraft");
        assert_eq!(canonical["requestBody"], twin["requestBody"]);
        assert_eq!(canonical["responses"], twin["responses"]);
        assert_eq!(canonical["x-mcp-tool"], "validate_notation");
        assert!(twin.get("x-mcp-tool").is_none(), "one tool, one name");
        assert!(twin["summary"].as_str().unwrap().contains("Draft"));
    }

    /// Operation ids are the one identifier an OpenAPI client generates
    /// code from, so no two operations may share one.
    #[test]
    fn operation_ids_are_unique() {
        let doc = document();
        let mut seen = std::collections::BTreeSet::new();
        for (path, item) in doc["paths"].as_object().unwrap() {
            for (method, operation) in item.as_object().unwrap() {
                if let Some(id) = operation
                    .get("operationId")
                    .and_then(serde_json::Value::as_str)
                {
                    assert!(seen.insert(id.to_string()), "{method} {path} repeats {id}");
                }
            }
        }
        assert!(seen.contains("validateDraft") && seen.contains("validateTemplate"));
    }
}
