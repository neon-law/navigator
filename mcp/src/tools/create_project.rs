//! `create_project` MCP tool.
//!
//! Opens a new Project (a [Matter] in client English) without
//! attaching a Notation yet. Use this when onboarding a matter
//! whose Template doesn't exist in Neon Law Navigator (a one-off settlement,
//! a custom expungement petition, an entity-management container) —
//! the Project is the durable home for Persons and Documents;
//! Notations attach later as Templates ship.
//!
//! [Matter]: ../../../docs/glossary/matter.md

use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::principal::Principal;

use super::ToolError;

#[must_use]
pub fn descriptor() -> Value {
    json!({
        "name": "create_project",
        "description": "Open a new Project (matter) in Neon Law Navigator. A matter always opens against a \
                        pre-existing Entity — pass its uuid as `entity_id` (create the Entity \
                        first if needed). Every open requires the attorney's conflict \
                        `attestation`. A matter always opens `open`. Returns the new id, name, \
                        status, and entity_id so the caller can reference the row.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Human-readable matter name (e.g. \"Cruller — mutual release\", \"SampleEstate\")."
                },
                "code": {
                    "type": "string",
                    "description": "The matter's code (e.g. `cruller-mutual-release`), stored exactly as \
                                    given. Required. Lowercase letters, digits, and single hyphens; \
                                    must start and end with a letter or digit; at most 80 characters. \
                                    This is the permanent, stored code — Navigator does not generate or \
                                    append anything to it — and it must match the `project:` value in \
                                    the matter's repository `navigator.yaml` and its shared-drive \
                                    folder name, since those are set independently and never renamed to \
                                    follow Navigator. A code already in use by another matter is \
                                    refused; ask the requesting attorney for their exact code rather \
                                    than inventing one."
                },
                "brand": {"type":"string","description":"Brand key for the authorized Firm. Required when the Firm uses several Brands."},
                "attestation": {
                    "type": "boolean",
                    "description": "The opening attorney's conflict attestation. Must be `true`: opening \
                                    a Project through Navigator MCP affirms the requesting attorney (the lawyer \
                                    principal on the call) has checked for conflicts, and that either \
                                    none prevent the open or this Project is not legal advice. The \
                                    open is refused without it — it is never defaulted."
                },
                "entity_id": {
                    "type": "string",
                    "format": "uuid",
                    "description": "Uuid of the pre-existing Entity this matter opens against (the \
                                    LLC, trust, estate, or a `Human` entity for a solo person)."
                },
                "client_dri_person_id": {
                    "type": "string",
                    "format": "uuid",
                    "description": "Uuid of the pre-existing client Person this matter is opened \
                                    for — its client-side Directly Responsible Individual. Must be \
                                    an existing person with role `client` (create the client \
                                    first). The matter's client of record is a client, never a \
                                    firm attorney."
                }
            },
            "required": ["name", "code", "entity_id", "client_dri_person_id", "attestation"],
            "additionalProperties": false
        }
    })
}

// `deny_unknown_fields` matches the descriptor's `additionalProperties: false`
// at the deserialize layer (`decode_args` does not itself validate the schema),
// so an obsolete or hallucinated argument — e.g. the removed `status` — is a
// hard `InvalidArguments` error rather than a silently dropped field on a
// legally-consequential write.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    name: String,
    brand: Option<String>,
    /// The matter's code, stored exactly as given. Required — see the
    /// descriptor: this is the permanent, stored code, not a stem Navigator
    /// generates from.
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    attestation: Option<bool>,
    #[serde(default)]
    entity_id: Option<Uuid>,
    #[serde(default)]
    client_dri_person_id: Option<Uuid>,
}

#[allow(clippy::too_many_lines)] // one matter-opening flow onto the shared command
pub async fn call(
    application_store: &store::application_store::ApplicationStore,
    principal: Option<&Principal>,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: Args = super::decode_args(arguments)?;

    let name = args.name.trim().to_string();
    if name.is_empty() {
        return Err(ToolError::InvalidArguments("name must not be empty".into()));
    }

    // The code is required and passed through to `open_matter` exactly as
    // given — it is stored verbatim, so a Navigator MCP-invented code risks
    // mismatching the repository and Drive coordinates the attorney already
    // committed to. Ask the attorney for their exact code per the descriptor.
    let code = args
        .code
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .ok_or_else(|| ToolError::InvalidArguments("code is required".into()))?
        .to_string();

    // A matter always opens against a pre-existing entity (projects.entity_id
    // is NOT NULL). Require it and validate it exists before opening.
    let entity_id = args.entity_id.ok_or_else(|| {
        ToolError::InvalidArguments(
            "entity_id is required — open the matter against an existing entity".into(),
        )
    })?;
    let firm = principal.and_then(|p| p.firm_id);
    let entity_visible = match firm {
        Some(firm) => !store::entities::directory(Some(&[firm]), Some(entity_id))
            .await?
            .is_empty(),
        None => store::entities::find_by_id(application_store, entity_id)
            .await?
            .is_some(),
    };
    if !entity_visible {
        return Err(ToolError::NotFound("Entity unavailable".into()));
    }

    // The client side is the pre-existing client this matter is opened for —
    // required, and a real `Role::Client` person (the client of record is a
    // client, never a firm attorney). The lawyer side defaults to the firm
    // principal (resolved by role).
    let client_dri_id = args.client_dri_person_id.ok_or_else(|| {
        ToolError::InvalidArguments(
            "client_dri_person_id is required — open the matter for an existing client".into(),
        )
    })?;
    let client = match firm {
        Some(firm) => {
            store::persons::directory_person_by_id(application_store, client_dri_id, Some(&[firm]))
                .await?
        }
        None => store::persons::find_by_id(application_store, client_dri_id).await?,
    }
    .ok_or_else(|| ToolError::NotFound(format!("client_dri_person_id={client_dri_id}")))?;
    if client.role != store::persons::Role::Client {
        return Err(ToolError::InvalidArguments(format!(
            "the client DRI must be a client person, not {}",
            client.role.as_str()
        )));
    }
    // The firm-side DRI is the authenticated caller — the attorney opening
    // the matter through Navigator MCP — so the matter lands in their workbench, the
    // same identity the lawyer web form uses (`portal::admin::resolve_lawyer_dri`).
    // A `client`-role principal must never own a matter from the firm side, so
    // the caller is required to be lawyer-tier.
    //
    // `default_firm_dri` remains the no-principal fallback. That is the
    // pass-through dev path (KIND, where no auth layer ran); a deployed
    // environment cannot reach it, because `GOOGLE_OAUTH_CLIENT_IDS` is a
    // boot invariant (`store::deployment::WEB_REQUIREMENTS`), so
    // `portal::google_oauth` is always enforced and `portal::mcp_principal`
    // always injects — the same reasoning `create_notation` documents.
    let lawyer_dri = match principal {
        Some(principal) => {
            let actor = principal.person(application_store).await?.ok_or_else(|| {
                ToolError::NotFound(format!("person with email `{}`", principal.email))
            })?;
            if !actor.role.is_lawyer_tier() {
                return Err(ToolError::Forbidden(format!(
                    "{} is not lawyer or admin and cannot be a matter's lawyer DRI",
                    principal.email
                )));
            }
            actor.id
        }
        None => store::persons::default_firm_dri(application_store)
            .await?
            .ok_or_else(|| {
                ToolError::InvalidArguments(
                    "no firm principal to assign as lawyer DRI — seed a lawyer/admin person first"
                        .into(),
                )
            })?,
    };

    // Open the matter through the shared command — the same boundary
    // `POST /app/api/projects` (and, over HTTP, the CLI's `project
    // create`) uses (#355). It owns the conflict block,
    // the attestation audit row, both DRI designations, and repo provisioning
    // in one transaction; this tool is one more adapter that resolves ids and
    // renders the outcome. `attestation` must be `true` (the Navigator MCP caller
    // affirms the requesting attorney has cleared conflicts); soft findings
    // proceed on it, a blocking conflict is refused.
    let brand = if let Some(firm) = firm {
        let keys = store::firms::brand_keys_for_firm(application_store, firm)
            .await
            .map_err(|e| ToolError::Database(e.to_string()))?;
        match (args.brand, keys.as_slice()) {
            (Some(key), _) if keys.contains(&key) => key,
            (None, [only]) => only.clone(),
            _ => {
                return Err(ToolError::InvalidArguments(
                    "Select a Brand registered to the authorized Firm.".into(),
                ))
            }
        }
    } else if args.brand.is_some() {
        return Err(ToolError::InvalidArguments(
            "Selecting a Brand requires a Firm-scoped connector.".into(),
        ));
    } else {
        "neon".into()
    };
    let command = store::projects::OpenMatterCommand {
        firm_id: firm,
        name,
        code,
        client_id: client.id,
        entity_id,
        jurisdiction_id: None,
        onboarding_jurisdiction: None,
        description: None,
        brand,
        attestation: args.attestation.unwrap_or(false),
        acting_person_id: lawyer_dri,
        closed_at: None,
    };
    let created = match firm {
        Some(firm) => {
            store::projects::open_matter_for_firm(application_store, &command, firm).await
        }
        None => store::projects::open_matter(application_store, &command).await,
    }
    .map_err(open_matter_tool_error)?;

    store::project_surfaces::reconcile_after_open(application_store, created.id).await;

    let summary = format!(
        "Created project id={} ({}, status={}, entity_id={}).",
        created.id, created.name, created.status, created.entity_id
    );

    Ok(json!({
        "content": [{ "type": "text", "text": summary }],
        "structuredContent": {
            "id": created.id,
            "name": created.name,
            "status": created.status,
            "entity_id": created.entity_id,
        }
    }))
}

/// Map a matter-open command failure to the tool's error vocabulary. A missing
/// attestation or a bad reference is a caller-correctable `InvalidArguments`; a
/// blocking conflict or a non-lawyer attester is `Forbidden`; a provisioning
/// failure is `Internal` (the forge is an infrastructure dependency); a
/// database error propagates.
fn open_matter_tool_error(err: store::projects::OpenMatterError) -> ToolError {
    use store::projects::OpenMatterError as E;
    match err {
        E::AttestationRequired => ToolError::InvalidArguments(
            "this Project open requires attestation — pass attestation=true to affirm the \
             requesting attorney has checked for conflicts, and that either none prevent \
             the open or this Project is not legal advice"
                .into(),
        ),
        E::BlockingConflict(findings) => ToolError::Forbidden(format!(
            "conflict check refused this matter — it is adverse to a current client:\n{}",
            findings.join("\n")
        )),
        E::ClientNotAllowed => ToolError::InvalidArguments(
            "the client of record must be a client, not a firm attorney".into(),
        ),
        E::AttesterNotAllowed => {
            ToolError::Forbidden("the attesting attorney must be a firm lawyer".into())
        }
        E::NotFound(what) => ToolError::NotFound(what.into()),
        // Caller-correctable, like every other unique-index collision this
        // tool surfaces — see `ToolError::Conflict`. The message must not
        // imply Navigator will pick a code: the caller owns this coordinate.
        E::CodeConflict => ToolError::Conflict(
            "that project code is already in use — choose a different code".into(),
        ),
        E::Invalid(m) => ToolError::InvalidArguments(m.into()),
        // The matter is already open when this fires — only its audit
        // entry failed — so it is a server-side fault, not something the
        // caller can correct by retrying with different arguments.
        E::Attestation(e) => ToolError::Internal(e.to_string()),
        E::Db(e) => ToolError::Database(e),
    }
}

#[cfg(test)]
mod tests {
    use super::{call, descriptor};
    use crate::principal::Principal;
    use crate::tools::ToolError;
    use serde_json::json;
    use uuid::Uuid;

    /// Seed a `Role::Client` person and return its id — the matter's
    /// client of record, required as `client_dri_person_id`.
    async fn seed_client(application_store: &store::application_store::ApplicationStore) -> Uuid {
        store::persons::create(
            application_store,
            &store::persons::NewPerson::with_role(
                "Libra",
                "libra@example.com",
                store::persons::Role::Client,
            ),
        )
        .await
        .unwrap()
        .id
    }

    /// Seed a `Role::Admin` person so `default_firm_dri` can resolve a
    /// lawyer-side DRI for the project. Returns the id so a test can assert
    /// the caller — not this firm default — became the lawyer DRI.
    async fn seed_firm_principal(
        application_store: &store::application_store::ApplicationStore,
    ) -> Uuid {
        let admin = store::persons::create(
            application_store,
            &store::persons::NewPerson::with_role(
                "Firm Principal",
                "principal@example.com",
                store::persons::Role::Admin,
            ),
        )
        .await
        .unwrap()
        .id;
        let firm = store::firms::create(
            application_store,
            &store::firms::NewFirm {
                name: crate::test_fixtures::organization_name(),
                status: "active".to_string(),
                entity_id: store::test_support::seed_entity(application_store).await,
                admin_dri_person_id: admin,
            },
        )
        .await
        .unwrap();
        store::brands::create(
            application_store,
            store::persons::Role::Admin,
            Some(admin),
            &store::brands::NewBrand {
                name: "neon".into(),
                key: "neon".into(),
                firm_id: Some(firm.id),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        store::firms::attach_brand(
            application_store,
            store::persons::Role::Owner,
            None,
            firm.id,
            "neon",
        )
        .await
        .unwrap();
        admin
    }

    /// Seed a `Role::Lawyer` person — a firm attorney who can open matters —
    /// and return its id. This is the caller the fix must record as the
    /// lawyer DRI when it opens a matter through Navigator MCP.
    async fn seed_lawyer(
        application_store: &store::application_store::ApplicationStore,
        email: &str,
    ) -> Uuid {
        store::persons::create(
            application_store,
            &store::persons::NewPerson::with_role(email, email, store::persons::Role::Lawyer),
        )
        .await
        .unwrap()
        .id
    }

    async fn seed_entity(application_store: &store::application_store::ApplicationStore) -> Uuid {
        crate::test_fixtures::seed_entity_named(
            application_store,
            &crate::test_fixtures::organization_name(),
        )
        .await
    }

    #[test]
    fn each_open_refusal_maps_to_a_correctable_or_terminal_tool_error() {
        use store::projects::OpenMatterError as E;
        for (error, kind) in [
            (E::AttestationRequired, "invalid_arguments"),
            (
                E::BlockingConflict(vec!["Synthetic adverse party".into()]),
                "forbidden",
            ),
            (E::ClientNotAllowed, "invalid_arguments"),
            (E::AttesterNotAllowed, "forbidden"),
            (E::NotFound("entity"), "not_found"),
            (E::CodeConflict, "conflict"),
            (E::Invalid("synthetic"), "invalid_arguments"),
            (E::Db("synthetic".into()), "database"),
        ] {
            let mapped = super::open_matter_tool_error(error);
            assert_eq!(mapped.kind(), kind, "{mapped}");
        }
        let blocked = super::open_matter_tool_error(E::BlockingConflict(vec![
            "Synthetic adverse party".into(),
        ]));
        assert!(blocked.to_string().contains("Synthetic adverse party"));
    }

    #[test]
    fn descriptor_names_the_tool_and_requires_name_code_and_entity() {
        let d = descriptor();
        assert_eq!(d["name"], "create_project");
        let required = d["inputSchema"]["required"].as_array().unwrap();
        let names: Vec<&str> = required.iter().filter_map(|v| v.as_str()).collect();
        // `code` is required on the schema, not just in `call`: Navigator MCP must be
        // told to ask for the exact code rather than discovering the refusal
        // by trying an open.
        assert_eq!(
            names,
            vec![
                "name",
                "code",
                "entity_id",
                "client_dri_person_id",
                "attestation"
            ]
        );
        assert_eq!(d["inputSchema"]["additionalProperties"], false);
    }

    #[tokio::test]
    async fn a_missing_code_is_refused_rather_than_derived() {
        store::test_support::with_postgres(async {
        let application_store = crate::test_fixtures::handle();
        let eid = seed_entity(&application_store).await;
        let cid = seed_client(&application_store).await;
        seed_firm_principal(&application_store).await;
        let err = call(
            &application_store,
            None,
            &json!({ "name": "No Code", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, ToolError::InvalidArguments(ref m) if m.contains("code is required")),
            "{err:?}"
        );
    }).await;
    }

    #[tokio::test]
    async fn happy_path_inserts_with_defaults() {
        store::test_support::with_postgres(async {
        let application_store = crate::test_fixtures::handle();
        let eid = seed_entity(&application_store).await;
        let cid = seed_client(&application_store).await;
        seed_firm_principal(&application_store).await;
        let r = call(
            &application_store,
            None,
            &json!({ "name": crate::test_fixtures::MATTER.as_str(), "code": "synthetic-matter", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
        )
        .await
        .unwrap();
        assert_eq!(r["structuredContent"]["name"], crate::test_fixtures::MATTER.as_str());
        assert_eq!(r["structuredContent"]["status"], "open");
        assert_eq!(r["structuredContent"]["entity_id"], eid.to_string());
        let all = store::projects::all(&application_store).await.unwrap();
        assert_eq!(all.len(), 1);
    }).await;
    }

    // A second matter on a code already in use is caller-correctable (the
    // model can retry with a different code), so it must surface as
    // `ToolError::Conflict`, not `InvalidArguments` or a database error.
    // `open_matter` does not generate around a collision, so this path is
    // live.
    #[tokio::test]
    async fn a_duplicate_code_is_a_conflict_not_invalid_arguments() {
        store::test_support::with_postgres(async {
        let application_store = crate::test_fixtures::handle();
        let eid = seed_entity(&application_store).await;
        let cid = seed_client(&application_store).await;
        seed_firm_principal(&application_store).await;
        call(
            &application_store,
            None,
            &json!({ "name": crate::test_fixtures::MATTER.as_str(), "code": "synthetic-matter", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
        )
        .await
        .unwrap();
        let err = call(
            &application_store,
            None,
            &json!({ "name": format!("{} II", *crate::test_fixtures::MATTER), "code": "synthetic-matter", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ToolError::Conflict(_)), "{err:?}");
    }).await;
    }

    #[tokio::test]
    async fn authenticated_lawyer_becomes_the_lawyer_dri() {
        store::test_support::with_postgres(async {
        // The bug: a matter opened through Navigator MCP was assigned to
        // `default_firm_dri` (the first admin), so it never appeared in the
        // workbench of the attorney who opened it. Seed an admin *and* the
        // acting lawyer attorney; the caller — not the admin — must be the
        // recorded lawyer DRI.
        let application_store = crate::test_fixtures::handle();
        let eid = seed_entity(&application_store).await;
        let cid = seed_client(&application_store).await;
        let admin = seed_firm_principal(&application_store).await;
        let lawyer = seed_lawyer(&application_store, "attorney@example.com").await;
        let r = call(
            &application_store,
            Some(&Principal::new("attorney@example.com")),
            &json!({ "name": crate::test_fixtures::MATTER.as_str(), "code": "synthetic-matter", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
        )
        .await
        .unwrap();
        let id: Uuid = serde_json::from_value(r["structuredContent"]["id"].clone()).unwrap();
        let row = store::projects::find_by_id(&application_store, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            store::projects::participations_for_project(&application_store, row.id)
                .await
                .unwrap()
                .into_iter()
                .find(|p| p.is_lawyer_dri)
                .map(|p| p.person_id),
            Some(lawyer),
            "the caller must be the lawyer DRI"
        );
        assert_ne!(
            store::projects::participations_for_project(&application_store, row.id)
                .await
                .unwrap()
                .into_iter()
                .find(|p| p.is_lawyer_dri)
                .map(|p| p.person_id),
            Some(admin),
            "the firm default must not win over the caller"
        );
    }).await;
    }

    #[tokio::test]
    async fn caller_email_resolves_case_insensitively() {
        store::test_support::with_postgres(async {
        // The verified principal email may differ in case from the stored
        // row; resolution matches on lowercase, like `create_notation`.
        let application_store = crate::test_fixtures::handle();
        let eid = seed_entity(&application_store).await;
        let cid = seed_client(&application_store).await;
        seed_firm_principal(&application_store).await;
        let lawyer = seed_lawyer(&application_store, "attorney@example.com").await;
        let r = call(
            &application_store,
            Some(&Principal::new("Attorney@Example.com")),
            &json!({ "name": crate::test_fixtures::MATTER.as_str(), "code": "synthetic-matter", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
        )
        .await
        .unwrap();
        let id: Uuid = serde_json::from_value(r["structuredContent"]["id"].clone()).unwrap();
        let row = store::projects::find_by_id(&application_store, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            store::projects::participations_for_project(&application_store, row.id)
                .await
                .unwrap()
                .into_iter()
                .find(|p| p.is_lawyer_dri)
                .map(|p| p.person_id),
            Some(lawyer)
        );
    }).await;
    }

    #[tokio::test]
    async fn no_principal_falls_back_to_default_firm_dri() {
        store::test_support::with_postgres(async {
        // The dev/local path with no auth layer keeps the firm default.
        let application_store = crate::test_fixtures::handle();
        let eid = seed_entity(&application_store).await;
        let cid = seed_client(&application_store).await;
        let admin = seed_firm_principal(&application_store).await;
        let r = call(
            &application_store,
            None,
            &json!({ "name": crate::test_fixtures::MATTER.as_str(), "code": "synthetic-matter", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
        )
        .await
        .unwrap();
        let id: Uuid = serde_json::from_value(r["structuredContent"]["id"].clone()).unwrap();
        let row = store::projects::find_by_id(&application_store, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            store::projects::participations_for_project(&application_store, row.id)
                .await
                .unwrap()
                .into_iter()
                .find(|p| p.is_lawyer_dri)
                .map(|p| p.person_id),
            Some(admin)
        );
    }).await;
    }

    #[tokio::test]
    async fn client_role_principal_cannot_be_lawyer_dri() {
        store::test_support::with_postgres(async {
        // A `client`-role principal must never own a matter from the firm
        // side, even if it somehow reaches this door.
        let application_store = crate::test_fixtures::handle();
        let eid = seed_entity(&application_store).await;
        let cid = seed_client(&application_store).await;
        seed_firm_principal(&application_store).await;
        let err = call(
            &application_store,
            Some(&Principal::new("libra@example.com")),
            &json!({ "name": crate::test_fixtures::MATTER.as_str(), "code": "synthetic-matter", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ToolError::Forbidden(_)), "got {err:?}");
        assert!(
            store::projects::all(&application_store).await.unwrap().is_empty(),
            "no matter is opened for a non-lawyer caller"
        );
    }).await;
    }

    #[tokio::test]
    async fn unknown_principal_email_is_not_found() {
        store::test_support::with_postgres(async {
        let application_store = crate::test_fixtures::handle();
        let eid = seed_entity(&application_store).await;
        let cid = seed_client(&application_store).await;
        seed_firm_principal(&application_store).await;
        let err = call(
            &application_store,
            Some(&Principal::new("ghost@example.com")),
            &json!({ "name": crate::test_fixtures::MATTER.as_str(), "code": "synthetic-matter", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ToolError::NotFound(_)), "got {err:?}");
    }).await;
    }

    #[tokio::test]
    async fn binds_entity_when_provided_and_exists() {
        store::test_support::with_postgres(async {
        let application_store = crate::test_fixtures::handle();
        let eid = seed_entity(&application_store).await;
        let cid = seed_client(&application_store).await;
        seed_firm_principal(&application_store).await;
        let r = call(
            &application_store,
            None,
            &json!({ "name": crate::test_fixtures::ESTATE.as_str(), "code": "synthetic-estate", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
        )
        .await
        .unwrap();
        assert_eq!(r["structuredContent"]["entity_id"], eid.to_string());
    }).await;
    }

    // Repo-provisioning failure and its rollback are now owned by the shared
    // `open_matter` command, which resolves the forge from the environment;
    // the CLI's subprocess test
    // `create_project_rolls_back_when_repo_provisioning_fails` exercises the
    // rollback.

    #[tokio::test]
    async fn missing_attestation_is_refused() {
        store::test_support::with_postgres(async {
        // Every matter open requires the attorney's conflict attestation. Omit
        // it and the shared command refuses the open, opening nothing — the
        // Navigator MCP door onto the same gate the web form and CLI enforce (#355).
        let application_store = crate::test_fixtures::handle();
        let eid = seed_entity(&application_store).await;
        let cid = seed_client(&application_store).await;
        seed_firm_principal(&application_store).await;
        let err = call(
            &application_store,
            None,
            // Attestation deliberately omitted — every other field resolves.
            &json!({ "name": "Unattested", "code": "unattested", "entity_id": eid, "client_dri_person_id": cid }),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ToolError::InvalidArguments(_)), "got {err:?}");
        assert!(
            store::projects::all(&application_store).await.unwrap().is_empty(),
            "a refused open writes no matter",
        );
    }).await;
    }

    #[tokio::test]
    async fn unknown_entity_id_returns_not_found() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let missing = Uuid::now_v7();
            let err = call(
                &application_store,
                None,
                &json!({ "name": "X", "code": "x", "entity_id": missing }),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ToolError::NotFound(_)));
        })
        .await;
    }

    #[tokio::test]
    async fn a_missing_client_or_an_unscoped_brand_is_refused() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let eid = seed_entity(&application_store).await;
            let cid = seed_client(&application_store).await;
            seed_firm_principal(&application_store).await;
            let refusal = |arguments: serde_json::Value| {
                let application_store = application_store.clone();
                async move { call(&application_store, None, &arguments).await.unwrap_err() }
            };
            let missing = refusal(json!({
                "name": "No Client", "code": "no-client", "entity_id": eid, "attestation": true
            }))
            .await;
            assert!(
                matches!(missing, ToolError::InvalidArguments(ref m) if m.contains("client_dri_person_id is required")),
                "{missing:?}"
            );
            let unscoped = refusal(json!({
                "name": "Branded", "code": "branded", "entity_id": eid,
                "client_dri_person_id": cid, "attestation": true, "brand": "neon"
            }))
            .await;
            assert!(
                matches!(unscoped, ToolError::InvalidArguments(ref m) if m.contains("Firm-scoped connector")),
                "{unscoped:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn empty_name_is_invalid() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let err = call(
                &application_store,
                None,
                &json!({ "name": "   ", "code": "matter" }),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ToolError::InvalidArguments(_)));
        })
        .await;
    }

    #[tokio::test]
    async fn obsolete_status_argument_is_rejected() {
        store::test_support::with_postgres(async {
            // `status` was removed when the tool started routing through the
            // matter-open command (a matter always opens `open`). A caller still
            // sending it must be told — `deny_unknown_fields` rejects it rather
            // than silently opening the matter `open` while the caller believes it
            // set `closed`.
            let application_store = crate::test_fixtures::handle();
            let eid = seed_entity(&application_store).await;
            let cid = seed_client(&application_store).await;
            seed_firm_principal(&application_store).await;
            let err = call(
                &application_store,
                None,
                &json!({
                    "name": "Stale", "code": "stale",
                    "entity_id": eid,
                    "client_dri_person_id": cid,
                    "attestation": true,
                    "status": "closed"
                }),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ToolError::InvalidArguments(_)), "got {err:?}");
            assert!(
                store::projects::all(&application_store)
                    .await
                    .unwrap()
                    .is_empty(),
                "a rejected request opens no matter",
            );
        })
        .await;
    }

    /// An Navigator MCP-opened matter must be reachable by its own accountable
    /// lawyer. Designating a DRI writes the membership row and the marker
    /// together, so this is now structural — there is no way to open a matter
    /// naming a lawyer who is not on it.
    #[tokio::test]
    async fn open_writes_the_dri_participation_rows() {
        store::test_support::with_postgres(async {
        let application_store = crate::test_fixtures::handle();
        let eid = seed_entity(&application_store).await;
        let cid = seed_client(&application_store).await;
        seed_firm_principal(&application_store).await;
        call(
            &application_store,
            None,
            &json!({ "name": "Disclosed", "code": "disclosed", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
        )
        .await
        .unwrap();

        let project_row = store::projects::all(&application_store).await.unwrap().pop().unwrap();
        let rows = store::projects::participations_for_project(&application_store, project_row.id)
            .await
            .unwrap()
            .into_iter()
            .map(|r| (r.person_id, r.participation))
            .collect::<Vec<_>>();
        let lawyer_dri = store::projects::participations_for_project(&application_store, project_row.id)
            .await
            .unwrap()
            .into_iter()
            .find(|p| p.is_lawyer_dri)
            .map(|p| p.person_id)
            .expect("lawyer DRI assigned");
        // `seed_firm_principal` is the only firm-tier person, so
        // `default_firm_dri` names them as the attester and their own tier —
        // `admin` — is the word `open_matter` derives, not a fixed one.
        assert!(
            rows.contains(&(lawyer_dri, "admin".to_string())),
            "the lawyer DRI needs its membership disclosure: {rows:?}"
        );
        assert!(
            rows.contains(&(cid, "client".to_string())),
            "the client DRI needs its participation row: {rows:?}"
        );
        assert!(
            store::projects::can_access_as_lawyer(
                &application_store,
                Some(lawyer_dri),
                store::persons::Role::Lawyer,
                project_row.id,
            )
            .await
            .unwrap(),
            "the accountable lawyer must reach the matter they were assigned"
        );
    }).await;
    }

    /// The door collects no product code. A caller sending one is told so by
    /// `deny_unknown_fields`, rather than having it silently ignored while
    /// they believe the matter was correlated.
    #[tokio::test]
    async fn a_posted_product_code_is_rejected() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let eid = seed_entity(&application_store).await;
            let cid = seed_client(&application_store).await;
            seed_firm_principal(&application_store).await;
            let err = call(
                &application_store,
                None,
                &json!({
                    "name": "Bad Product", "code": "bad-product",
                    "entity_id": eid,
                    "client_dri_person_id": cid,
                    "attestation": true,
                    "product_code": "retired-product"
                }),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ToolError::InvalidArguments(_)), "got {err:?}");
            assert!(
                store::projects::all(&application_store)
                    .await
                    .unwrap()
                    .is_empty(),
                "a rejected request opens no matter",
            );
        })
        .await;
    }

    #[tokio::test]
    async fn each_missing_or_mismatched_party_is_refused_before_opening() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let eid = seed_entity(&application_store).await;
            let cid = seed_client(&application_store).await;
            let missing_entity = call(
                &application_store,
                None,
                &json!({ "name": "Open", "code": "open-matter", "client_dri_person_id": cid }),
            )
            .await
            .unwrap_err();
            assert!(
                matches!(missing_entity, ToolError::InvalidArguments(ref m) if m.contains("entity_id")),
                "{missing_entity:?}"
            );
            let missing_client = call(
                &application_store,
                None,
                &json!({ "name": "Open", "code": "open-matter", "entity_id": eid }),
            )
            .await
            .unwrap_err();
            assert!(
                matches!(missing_client, ToolError::InvalidArguments(ref m) if m.contains("client_dri_person_id")),
                "{missing_client:?}"
            );
            let no_firm_principal = call(
                &application_store,
                None,
                &json!({ "name": "Open", "code": "open-matter", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
            )
            .await
            .unwrap_err();
            assert!(
                matches!(no_firm_principal, ToolError::InvalidArguments(_)),
                "{no_firm_principal:?}"
            );
            let lawyer = seed_lawyer(&application_store, "counsel@example.com").await;
            let not_client = call(
                &application_store,
                None,
                &json!({ "name": "Open", "code": "open-matter", "entity_id": eid, "client_dri_person_id": lawyer }),
            )
            .await
            .unwrap_err();
            assert!(
                matches!(not_client, ToolError::InvalidArguments(ref m) if m.contains("must be a client person")),
                "{not_client:?}"
            );
            let unscoped_brand = call(
                &application_store,
                Some(&Principal::new("counsel@example.com")),
                &json!({ "name": "Open", "code": "open-brand", "entity_id": eid, "client_dri_person_id": cid, "attestation": true, "brand": "neon" }),
            )
            .await
            .unwrap_err();
            assert!(
                matches!(unscoped_brand, ToolError::InvalidArguments(ref m) if m.contains("Firm-scoped connector")),
                "{unscoped_brand:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_firm_scoped_connector_cannot_open_against_another_firms_entity() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let eid = seed_entity(&application_store).await;
            let cid = seed_client(&application_store).await;
            let mut principal = Principal::new("counsel@example.com");
            principal.firm_id = Some(Uuid::now_v7());
            let err = call(
                &application_store,
                Some(&principal),
                &json!({ "name": "Open", "code": "open-matter", "entity_id": eid, "client_dri_person_id": cid, "attestation": true }),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ToolError::NotFound(_)), "{err:?}");
        })
        .await;
    }

    #[tokio::test]
    async fn a_firm_scoped_connector_opens_under_its_own_brand_and_no_other() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let client = store::people_commands::create_firm_contact(
                &m.db,
                "Sample Client",
                &crate::test_fixtures::email(),
                m.firm,
                m.lawyer,
            )
            .await
            .unwrap()
            .id;
            let entity = store::firms::find_by_id(&m.db, m.firm)
                .await
                .unwrap()
                .unwrap()
                .entity_id
                .unwrap();
            let own = store::firms::brand_keys_for_firm(&m.db, m.firm)
                .await
                .unwrap()
                .remove(0);
            let mut principal = Principal::new(m.email.clone());
            principal.firm_id = Some(m.firm);
            let open = async |code: &str, brand: Option<&str>, client: Uuid| {
                call(
                    &m.db,
                    Some(&principal),
                    &json!({"name":"Synthetic Matter","code":code,"entity_id":entity,
                        "client_dri_person_id":client,"attestation":true,"brand":brand}),
                )
                .await
            };
            let foreign = open("sample-foreign", Some("unregistered"), client).await;
            assert!(matches!(
                foreign,
                Err(ToolError::InvalidArguments(m)) if m == "Select a Brand registered to the authorized Firm."
            ));
            let stranger = open("sample-stranger", None, Uuid::new_v4()).await;
            assert!(matches!(stranger, Err(ToolError::NotFound(_))));
            for (code, brand) in [("sample-implied", None), ("sample-named", Some(own.as_str()))] {
                let opened = open(code, brand, client).await.unwrap();
                let id = opened["structuredContent"]["id"].as_str().unwrap().parse().unwrap();
                let project = store::projects::find_by_id(&m.db, id).await.unwrap().unwrap();
                assert_eq!(project.brand, own);
                assert_eq!(project.firm_id, Some(m.firm));
            }
            let unscoped = Principal::new(m.email.clone());
            let refused = call(
                &m.db,
                Some(&unscoped),
                &json!({"name":"Synthetic Matter","code":"sample-unscoped","entity_id":entity,
                    "client_dri_person_id":client,"attestation":true,"brand":own}),
            )
            .await;
            assert!(matches!(refused, Err(ToolError::InvalidArguments(_))));
        })
        .await;
    }

    /// Whichever statement fails, the connector is told the matter did not open.
    #[tokio::test]
    async fn every_failed_statement_is_reported_to_the_connector() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let client = store::people_commands::create_firm_contact(
                &m.db,
                "Sample Client",
                &crate::test_fixtures::email(),
                m.firm,
                m.lawyer,
            )
            .await
            .unwrap()
            .id;
            let entity = store::firms::find_by_id(&m.db, m.firm)
                .await
                .unwrap()
                .unwrap()
                .entity_id
                .unwrap();
            let mut principal = Principal::new(m.email.clone());
            principal.firm_id = Some(m.firm);
            let silent = store::faulty_postgres::unreported_failures(&m.pg, &mut |db, _| {
                let principal = principal.clone();
                let arguments = json!({"name": "Synthetic Matter", "entity_id": entity,
                    "code": format!("sample-{}", Uuid::new_v4().simple()),
                    "client_dri_person_id": client, "attestation": true});
                Box::pin(async move { call(&db, Some(&principal), &arguments).await.is_err() })
            })
            .await;
            // Preparing the open matter's surfaces is best-effort.
            assert_eq!(silent, ["SELECT * FROM project WHERE id=$1"]);
        })
        .await;
    }
}
