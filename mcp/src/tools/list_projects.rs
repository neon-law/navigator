//! `list_projects` MCP tool.
//!
//! Scoped to the caller's own matters. Which matters those are is the
//! caller's [`ReadScope`], and the two authenticated lenses answer
//! genuinely different questions, so they return different shapes:
//!
//! - **Membership** (`lawyer`, `clerk`, `client`) — the matters the caller
//!   holds a participation row on, through
//!   [`store::access::visible_projects`], with the resolved Entity name and
//!   the `project_id` the write tools take. This is the same predicate
//!   `/app/projects` renders from.
//! - **Directory** (`owner`, `admin`) — oversight over the caller’s Firms: code,
//!   name, status, and the lawyer DRIs, through
//!   [`store::projects::matter_directory_for`]. No `project_id`, deliberately:
//!   the lens says a matter exists and who owns it, and nothing a matter
//!   contains.
//!
//! An unauthenticated caller — KIND, local dev, the browser harness —
//! keeps the deployment-wide list this tool has always returned.
//!
//! Sorted by `name`. No pagination: the matter set for a single practice
//! stays small enough to ship in one response.

use serde_json::{json, Value};

use super::{ReadScope, ToolError};

#[must_use]
pub fn descriptor() -> Value {
    json!({
        "name": "list_projects",
        "description": "List the Projects (matters) the signed-in caller may see. A firm or \
                        client participant gets the matters they are on, each with id, name, \
                        status, brand (which house brand's storefront the matter was opened \
                        through), and the bound Entity's id and name when one is attached — use \
                        this to pick a Project by name (e.g. \"SampleEstate\") before linking a \
                        Person or attaching a Notation. An owner or admin gets the oversight \
                        directory instead: code, name, status, and lawyer DRIs, \
                        for the deployment (Owner) or the Firms they administer (Admin). It omits the id \
                        and includes only oversight fields. The \
                        `lens` field on the response says which one you received. Set \
                        `participating_only` when offering a signed-in user a choice of Projects.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "participating_only": {
                    "type": "boolean",
                    "default": false,
                    "description": "Return only the Projects available through the caller's participation, including for an Owner or Admin."
                }
            },
            "additionalProperties": false
        }
    })
}

#[derive(Default, serde::Deserialize)]
struct Args {
    #[serde(default)]
    participating_only: bool,
}

pub async fn call(
    application_store: &store::application_store::ApplicationStore,
    scope: &ReadScope,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args = super::decode_args::<Option<Args>>(arguments)?.unwrap_or_default();
    let rows = match scope {
        // Oversight is a different question with a different answer, so it
        // returns before the membership projection below rather than
        // filtering it.
        ReadScope::Directory { role, person_id } if !args.participating_only => {
            return directory(application_store, *role, *person_id).await;
        }
        // An authenticated email with no `persons` row is scoped to nothing.
        // `visible_projects` would answer the same way for a `None`
        // `person_id`, but there is no role to ask it with.
        ReadScope::Unlinked => Vec::new(),
        ReadScope::Directory { person_id, role } | ReadScope::Membership { person_id, role } => {
            super::portal_access()
                .visible_projects(application_store, Some(*person_id), *role)
                .await
                .map_err(ToolError::Database)?
        }
        ReadScope::Deployment if args.participating_only => {
            return Err(ToolError::Forbidden(
                "Project selection requires a signed-in Navigator person".into(),
            ));
        }
        ReadScope::Deployment => store::projects::all(application_store)
            .await
            .map_err(|error| ToolError::Database(error.to_string()))?,
    };
    project_list(application_store, scope, &rows).await
}

pub(super) async fn for_firm(
    db: &store::application_store::ApplicationStore,
    actor: super::Identity,
    firm: uuid::Uuid,
    arguments: &Value,
) -> Result<Value, ToolError> {
    super::decode_args::<Option<Args>>(arguments)?;
    let mut projects =
        store::access::visible_projects_as_lawyer(db, Some(actor.person_id), actor.role)
            .await
            .map_err(ToolError::Database)?;
    projects.retain(|row| row.firm_id == Some(firm));
    project_list(
        db,
        &ReadScope::Membership {
            person_id: actor.person_id,
            role: actor.role,
        },
        &projects,
    )
    .await
}

pub(super) async fn for_chat(
    db: &store::application_store::ApplicationStore,
    actor: super::Identity,
    firm: uuid::Uuid,
    project_id: Option<uuid::Uuid>,
    arguments: &Value,
) -> Result<Value, ToolError> {
    super::decode_args::<Option<Args>>(arguments)?;
    let projects = super::chat_records::projects(db, actor, firm, project_id).await?;
    project_list(
        db,
        &ReadScope::Membership {
            person_id: actor.person_id,
            role: actor.role,
        },
        &projects,
    )
    .await
}

async fn project_list(
    application_store: &store::application_store::ApplicationStore,
    scope: &ReadScope,
    rows: &[store::projects::Project],
) -> Result<Value, ToolError> {
    let entity_ids: Vec<_> = rows.iter().map(|project| project.entity_id).collect();
    let entities = store::entities::find_by_ids(application_store, &entity_ids).await?;

    let entity_name = |id: uuid::Uuid| {
        entities
            .iter()
            .find(|e| e.id == id)
            .map_or("(unknown)", |e| e.name.as_str())
    };

    let projects: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "id": row.id,
                "name": row.name,
                "status": row.status,
                "brand": row.brand,
                "entity_id": row.entity_id,
                "entity_name": entity_name(row.entity_id),
            })
        })
        .collect();

    let summary = if rows.is_empty() {
        match scope {
            // Literally true only here. Under a lens the database's
            // contents are not what was asked, so saying it is empty
            // would be a claim this read never made.
            ReadScope::Deployment => "No projects in the database.".to_string(),
            _ => "No projects you participate in.".to_string(),
        }
    } else {
        let listed = rows
            .iter()
            .map(|r| format!("{} ({}, {})", r.name, r.status, entity_name(r.entity_id)))
            .collect::<Vec<_>>()
            .join(", ");
        format!("{} projects: {listed}.", rows.len())
    };

    Ok(json!({
        "content": [{ "type": "text", "text": summary }],
        "structuredContent": {
            "lens": "membership",
            "count": projects.len(),
            "projects": projects,
        }
    }))
}

/// The oversight directory within the caller’s scope.
///
/// Four fields per matter and no `project_id` — see
/// [`store::projects::MatterDirectoryEntry`] for why the handle is the
/// unique `code`. `lawyer_dris` is a list because a matter may name more
/// than one accountable lawyer, and empty when it names none; an
/// unassigned matter is what this lens exists to surface, so the summary
/// says so in words rather than leaving the model to read an empty array.
async fn directory(
    application_store: &store::application_store::ApplicationStore,
    role: store::persons::Role,
    person_id: uuid::Uuid,
) -> Result<Value, ToolError> {
    let entries = store::projects::matter_directory_for(application_store, role, Some(person_id))
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?;

    let summary = if entries.is_empty() {
        "No projects in the caller’s directory.".to_string()
    } else {
        let listed = entries
            .iter()
            .map(|e| {
                let dris = if e.lawyer_dris.is_empty() {
                    "unassigned".to_string()
                } else {
                    e.lawyer_dris.join(" & ")
                };
                format!("{} [{}] ({}, DRI {dris})", e.name, e.code, e.status)
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{} projects, directory lens: {listed}. This lens carries no matter contents.",
            entries.len()
        )
    };

    Ok(json!({
        "content": [{ "type": "text", "text": summary }],
        "structuredContent": {
            "lens": "directory",
            "count": entries.len(),
            "projects": entries,
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::{call, descriptor};
    use crate::tools::ReadScope;
    use serde_json::json;
    use uuid::Uuid;

    async fn seed_entity(
        application_store: &store::application_store::ApplicationStore,
        name: &str,
    ) -> Uuid {
        crate::test_fixtures::seed_entity_named(application_store, name).await
    }

    async fn seed_project(
        application_store: &store::application_store::ApplicationStore,
        name: &str,
        status: &str,
        entity_id: Option<Uuid>,
    ) -> Uuid {
        // projects.entity_id is NOT NULL: open against the given entity, or
        // a fresh throwaway one when the test doesn't care which.
        let entity_id = match entity_id {
            Some(e) => e,
            None => store::test_support::seed_entity(application_store).await,
        };
        crate::test_fixtures::seed_brands(application_store).await;
        store::projects::create(
            application_store,
            &store::projects::NewProject {
                code: format!("test-{}", Uuid::now_v7()),
                name: name.into(),
                status: status.into(),
                entity_id,
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .id
    }

    #[test]
    fn descriptor_offers_optional_participation_filter() {
        let d = descriptor();
        assert_eq!(d["name"], "list_projects");
        assert_eq!(d["inputSchema"]["additionalProperties"], false);
        let props = d["inputSchema"]["properties"].as_object().unwrap();
        assert_eq!(props["participating_only"]["type"], "boolean");
        assert_eq!(props["participating_only"]["default"], false);
    }

    #[tokio::test]
    async fn empty_database_returns_zero_count_not_an_error() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let r = call(&application_store, &ReadScope::Deployment, &json!({}))
                .await
                .unwrap();
            assert_eq!(r["structuredContent"]["count"], 0);
            let text = r["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("No projects"));
        })
        .await;
    }

    #[tokio::test]
    async fn returns_seeded_projects_sorted_by_name() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            seed_project(&application_store, "Zeta Settlement", "open", None).await;
            seed_project(&application_store, "Alpha Matter", "open", None).await;
            let r = call(&application_store, &ReadScope::Deployment, &json!({}))
                .await
                .unwrap();
            let names: Vec<&str> = r["structuredContent"]["projects"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["name"].as_str().unwrap())
                .collect();
            assert_eq!(names, vec!["Alpha Matter", "Zeta Settlement"]);
        })
        .await;
    }

    #[tokio::test]
    async fn row_carries_status_and_bound_entity_name() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let eid = seed_entity(
                &application_store,
                crate::test_fixtures::ORGANIZATION.as_str(),
            )
            .await;
            seed_project(
                &application_store,
                crate::test_fixtures::ESTATE.as_str(),
                "open",
                Some(eid),
            )
            .await;
            let r = call(&application_store, &ReadScope::Deployment, &json!({}))
                .await
                .unwrap();
            let row = &r["structuredContent"]["projects"][0];
            assert_eq!(row["name"], crate::test_fixtures::ESTATE.as_str());
            assert_eq!(row["status"], "open");
            assert_eq!(row["entity_id"], eid.to_string());
            assert_eq!(
                row["entity_name"],
                crate::test_fixtures::ORGANIZATION.as_str()
            );
        })
        .await;
    }

    #[tokio::test]
    async fn summary_lists_status_and_bound_entity() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let eid = seed_entity(
                &application_store,
                crate::test_fixtures::ORGANIZATION.as_str(),
            )
            .await;
            seed_project(
                &application_store,
                crate::test_fixtures::ESTATE.as_str(),
                "open",
                Some(eid),
            )
            .await;
            seed_project(
                &application_store,
                crate::test_fixtures::MATTER.as_str(),
                "closed",
                Some(eid),
            )
            .await;
            let r = call(&application_store, &ReadScope::Deployment, &json!({}))
                .await
                .unwrap();
            let text = r["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("2 projects:"));
            assert!(text.contains(&format!(
                "{} (open, {})",
                *crate::test_fixtures::ESTATE,
                *crate::test_fixtures::ORGANIZATION
            )));
            assert!(text.contains(&format!(
                "{} (closed, {})",
                *crate::test_fixtures::MATTER,
                *crate::test_fixtures::ORGANIZATION
            )));
        })
        .await;
    }

    /// A person at `tier`, put on `project_id` when one is given.
    ///
    /// The participation word is never chosen here — `add_participant`
    /// derives it from the person's tier, which is the only way one is
    /// written.
    async fn participant(
        application_store: &store::application_store::ApplicationStore,
        email: &str,
        tier: store::persons::Role,
        project_id: Option<Uuid>,
        dri: store::participation::DriRequest,
    ) -> store::persons::Person {
        let person = store::persons::create(
            application_store,
            &store::persons::NewPerson::with_role(email, email, tier),
        )
        .await
        .unwrap();
        if let Some(project_id) = project_id {
            store::participation::add_participant(
                application_store,
                &store::participation::AddParticipantCommand {
                    project_id,
                    person_id: person.id,
                    dri,
                    actor: store::participation::DriActor::System,
                },
            )
            .await
            .unwrap();
        }
        person
    }

    fn membership(person: &store::persons::Person) -> ReadScope {
        ReadScope::Membership {
            person_id: person.id,
            role: person.role,
        }
    }

    fn names(result: &serde_json::Value) -> Vec<String> {
        result["structuredContent"]["projects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap().to_string())
            .collect()
    }

    /// The issue's first Done-when: a lawyer sees the matter they are on
    /// and not the one they are not.
    #[tokio::test]
    async fn a_lawyer_receives_only_the_matter_they_participate_in() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let matter_a = seed_project(&application_store, "Matter A", "open", None).await;
            seed_project(&application_store, "Matter B", "open", None).await;
            let lawyer = participant(
                &application_store,
                "lawyer@example.com",
                store::persons::Role::Lawyer,
                Some(matter_a),
                store::participation::DriRequest::Unchanged,
            )
            .await;

            let r = call(&application_store, &membership(&lawyer), &json!({}))
                .await
                .unwrap();
            assert_eq!(r["structuredContent"]["lens"], "membership");
            assert_eq!(names(&r), vec!["Matter A"]);
            // The unscoped read returned both, so the filter is what is being
            // observed here rather than a database that only holds one row.
            let unscoped = call(&application_store, &ReadScope::Deployment, &json!({}))
                .await
                .unwrap();
            assert_eq!(names(&unscoped), vec!["Matter A", "Matter B"]);
        })
        .await;
    }

    /// A client-side row is a different lens, not a narrower firm one: a
    /// lawyer's firm-side matter must not appear in a client's list.
    #[tokio::test]
    async fn a_client_receives_only_their_own_client_side_matter() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let theirs = seed_project(&application_store, "Their Matter", "open", None).await;
            let other = seed_project(&application_store, "Someone Else", "open", None).await;
            let client = participant(
                &application_store,
                "client@example.com",
                store::persons::Role::Client,
                Some(theirs),
                store::participation::DriRequest::Unchanged,
            )
            .await;
            participant(
                &application_store,
                "lawyer@example.com",
                store::persons::Role::Lawyer,
                Some(other),
                store::participation::DriRequest::Unchanged,
            )
            .await;

            let r = call(&application_store, &membership(&client), &json!({}))
                .await
                .unwrap();
            assert_eq!(names(&r), vec!["Their Matter"]);
        })
        .await;
    }

    /// A firm tier with no participation row anywhere sees nothing. There
    /// is no privileged bypass on the membership lens — that is what the
    /// directory lens exists for, and a `lawyer` does not get it.
    #[tokio::test]
    async fn a_lawyer_on_no_matter_receives_an_empty_list() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            seed_project(&application_store, "Matter A", "open", None).await;
            let lawyer = participant(
                &application_store,
                "unassigned@example.com",
                store::persons::Role::Lawyer,
                None,
                store::participation::DriRequest::Unchanged,
            )
            .await;

            let r = call(&application_store, &membership(&lawyer), &json!({}))
                .await
                .unwrap();
            assert_eq!(r["structuredContent"]["count"], 0);
            // The database is not empty; their scope is. Saying otherwise
            // would be a claim this read never made.
            let text = r["content"][0]["text"].as_str().unwrap();
            assert_eq!(text, "No projects you participate in.");
        })
        .await;
    }

    /// The issue's second Done-when, for both admin-tier roles: every
    /// matter, four columns, no `project_id` to reach contents with.
    #[tokio::test]
    async fn directory_includes_unowned_projects_only_for_owner() {
        for tier in [store::persons::Role::Owner, store::persons::Role::Admin] {
            store::test_support::with_postgres(async move {
                let application_store = crate::test_fixtures::handle();
                let eid = seed_entity(
                    &application_store,
                    crate::test_fixtures::ORGANIZATION.as_str(),
                )
                .await;
                let matter_a =
                    seed_project(&application_store, "Matter A", "open", Some(eid)).await;
                seed_project(&application_store, "Matter B", "closed", Some(eid)).await;
                // Accountability on one matter and not the other, so the
                // unassigned case is observed rather than assumed.
                participant(
                    &application_store,
                    "dri@example.com",
                    store::persons::Role::Lawyer,
                    Some(matter_a),
                    store::participation::DriRequest::Designate(store::projects::DriSide::Lawyer),
                )
                .await;
                // The oversight caller holds no participation row at all.
                let overseer = participant(
                    &application_store,
                    "overseer@example.com",
                    tier,
                    None,
                    store::participation::DriRequest::Unchanged,
                )
                .await;

                let r = call(
                    &application_store,
                    &ReadScope::Directory {
                        role: overseer.role,
                        person_id: overseer.id,
                    },
                    &json!({}),
                )
                .await
                .unwrap();
                assert_eq!(r["structuredContent"]["lens"], "directory", "{tier:?}");
                if tier == store::persons::Role::Admin {
                    assert_eq!(r["structuredContent"]["count"], 0, "{tier:?}");
                    return;
                }
                assert_eq!(r["structuredContent"]["count"], 2, "{tier:?}");
                let rows = r["structuredContent"]["projects"].as_array().unwrap();
                let a = rows.iter().find(|p| p["name"] == "Matter A").unwrap();
                assert_eq!(a["status"], "open");
                assert!(a["code"].is_string(), "the handle is the unique code: {a}");
                assert_eq!(a["lawyer_dris"][0], "dri@example.com");
                // No id, deliberately: the lens says a matter exists and who
                // owns it, and carries nothing a matter contains.
                assert!(a["id"].is_null(), "the directory lens carries no id: {a}");
                assert!(a["entity_id"].is_null(), "{a}");
                let b = rows.iter().find(|p| p["name"] == "Matter B").unwrap();
                assert_eq!(b["status"], "closed");
                assert_eq!(
                    b["lawyer_dris"].as_array().unwrap().len(),
                    0,
                    "an unassigned matter is what this lens exists to surface: {b}"
                );
                let text = r["content"][0]["text"].as_str().unwrap();
                assert!(text.contains("DRI unassigned"), "got: {text}");
                assert!(text.contains("no matter contents"), "got: {text}");
            })
            .await;
        }
    }

    /// An authenticated email with no `persons` row reaches no matter.
    /// Fail-closed with no privileged exception.
    #[tokio::test]
    async fn an_unlinked_caller_receives_nothing() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            seed_project(&application_store, "Matter A", "open", None).await;
            let r = call(&application_store, &ReadScope::Unlinked, &json!({}))
                .await
                .unwrap();
            assert_eq!(r["structuredContent"]["count"], 0);
            assert_eq!(r["structuredContent"]["lens"], "membership");
            let text = r["content"][0]["text"].as_str().unwrap();
            assert_eq!(text, "No projects you participate in.");
        })
        .await;
    }

    #[tokio::test]
    async fn ignores_arguments_silently() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            seed_project(
                &application_store,
                crate::test_fixtures::MATTER.as_str(),
                "open",
                None,
            )
            .await;
            let r = call(
                &application_store,
                &ReadScope::Deployment,
                &json!({ "garbage": 42 }),
            )
            .await
            .unwrap();
            assert_eq!(r["structuredContent"]["count"], 1);
        })
        .await;
    }

    #[tokio::test]
    async fn choosing_a_project_needs_a_signed_in_person() {
        store::test_support::with_postgres(async {
            let db = crate::test_fixtures::handle();
            let refused = call(
                &db,
                &ReadScope::Deployment,
                &json!({"participating_only":true}),
            )
            .await;
            assert!(matches!(
                refused,
                Err(crate::tools::ToolError::Forbidden(m)) if m == "Project selection requires a signed-in Navigator person"
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn an_unreadable_deployment_list_is_a_database_error() {
        store::test_support::with_postgres(async {
            let db = crate::test_fixtures::handle();
            let pg = db.postgres().await.unwrap();
            store::test_support::hide_table(&pg, "project").await;
            let failed = call(&db, &ReadScope::Deployment, &json!({})).await;
            assert!(matches!(failed, Err(crate::tools::ToolError::Database(_))));
        })
        .await;
    }
}
