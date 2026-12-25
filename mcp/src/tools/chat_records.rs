//! Read Project records through the Assistant Chat owner's participation.
use serde::Deserialize;
use serde_json::{json, Value};
use store::application_store::ApplicationStore;
use store::assets::Asset;
use store::persons::Role;
use store::projects::Project;
use uuid::Uuid;

use super::{Identity, ToolError};

pub(super) const SEARCH: &str = "search_project_records";
pub(super) const READ: &str = "read_project_document";

pub(super) fn descriptors() -> [Value; 2] {
    [
        json!({
            "name": SEARCH,
            "description": "Search visible matter notes, document names and descriptions, or Deadlines across this chat's Projects.",
            "inputSchema": {"type": "object", "additionalProperties": false,
                "required": ["kind", "query"], "properties": {
                    "kind": {"enum": ["notes", "documents", "deadlines"]},
                    "query": {"type": "string", "maxLength": 200, "description": "Case-insensitive phrase. An empty phrase lists records."},
                    "project_id": {"type": "string", "format": "uuid"}
                }
            }
        }),
        json!({
            "name": READ,
            "description": "Read an excerpt from a visible text document or PDF found with search_project_records.",
            "inputSchema": {"type": "object", "additionalProperties": false,
                "required": ["project_id", "document_id"], "properties": {
                    "project_id": {"type": "string", "format": "uuid"},
                    "document_id": {"type": "string", "format": "uuid"}
                }
            }
        }),
    ]
}

pub(super) async fn projects(
    db: &ApplicationStore,
    actor: Identity,
    firm: Uuid,
    narrowed: Option<Uuid>,
) -> Result<Vec<Project>, ToolError> {
    let mut projects = store::access::visible_projects(db, Some(actor.person_id), actor.role)
        .await
        .map_err(ToolError::Database)?;
    projects.retain(|project| {
        project.firm_id == Some(firm) && narrowed.is_none_or(|id| project.id == id)
    });
    Ok(projects)
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Notes,
    Documents,
    Deadlines,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    project_id: Option<Uuid>,
    kind: Kind,
    query: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    project_id: Uuid,
    document_id: Uuid,
}

const RESULT_LIMIT: usize = 12;
const DOCUMENT_LIMIT: usize = 12_000;

pub(super) async fn search(
    db: &ApplicationStore,
    actor: Identity,
    firm: Uuid,
    narrowed: Option<Uuid>,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: SearchArgs = super::decode_args(arguments)?;
    if args.query.chars().count() > 200 {
        return Err(ToolError::InvalidArguments(
            "Search phrase is too long.".into(),
        ));
    }
    let query = args.query.trim().to_lowercase();
    let mut projects = projects(db, actor, firm, narrowed).await?;
    if let Some(project) = args.project_id {
        projects.retain(|row| row.id == project);
    }
    let mut records = Vec::new();
    for project in projects {
        let remaining = RESULT_LIMIT - records.len();
        let project_records = match args.kind {
            Kind::Notes => notes(db, actor.role, project.id, &query, remaining).await?,
            Kind::Documents => documents(db, actor.role, project.id)
                .await?
                .into_iter()
                .filter(|row| {
                    matches_query(
                        &query,
                        &[row.filename.as_deref(), row.description.as_deref()],
                    )
                })
                .take(remaining)
                .map(|row| {
                    json!({
                        "id": row.id,
                        "title": row.filename,
                        "description": row.description,
                    })
                })
                .collect(),
            Kind::Deadlines => deadlines(db, actor.role, project.id, &query, remaining).await?,
        };
        records.extend(project_records.into_iter().map(
            |record| json!({"project_id": project.id, "project": project.name, "record": record}),
        ));
        if records.len() == RESULT_LIMIT {
            break;
        }
    }
    Ok(result(json!({"records": records})))
}

fn matches_query(query: &str, fields: &[Option<&str>]) -> bool {
    query.is_empty()
        || fields
            .iter()
            .flatten()
            .any(|text| text.to_lowercase().contains(query))
}

async fn notes(
    db: &ApplicationStore,
    role: Role,
    project: Uuid,
    query: &str,
    remaining: usize,
) -> Result<Vec<Value>, ToolError> {
    use store::communications;
    let rows = if role.is_lawyer_tier() {
        communications::for_project(db, project).await
    } else {
        communications::for_project_client_visible(db, project).await
    }
    .map_err(|error| ToolError::Database(error.to_string()))?;
    Ok(rows
        .into_iter()
        .rev()
        .filter(|row| row.channel == communications::channel::NOTE)
        .filter(|row| matches_query(query, &[row.subject.as_deref(), Some(&row.body)]))
        .take(remaining)
        .map(|row| {
            json!({
                "id": row.id,
                "title": row.subject,
                "excerpt": row.body.chars().take(2_000).collect::<String>(),
            })
        })
        .collect())
}

async fn deadlines(
    db: &ApplicationStore,
    role: Role,
    project: Uuid,
    query: &str,
    remaining: usize,
) -> Result<Vec<Value>, ToolError> {
    let rows = store::project_deadlines::list(db, project)
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?;
    Ok(rows
        .into_iter()
        .filter(|row| role != Role::Client || row.client_lead_days.is_some())
        .filter(|row| matches_query(query, &[row.title.as_deref()]))
        .take(remaining)
        .map(|row| {
            json!({
                "id": row.id, "title": row.title, "due_at": row.due_at, "status": row.status,
            })
        })
        .collect())
}

async fn documents(
    db: &ApplicationStore,
    role: Role,
    project: Uuid,
) -> Result<Vec<Asset>, ToolError> {
    let rows = store::assets::for_project(db, project)
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?;
    let mut slugs = std::collections::HashSet::new();
    Ok(rows
        .into_iter()
        .filter(|row| {
            role.is_lawyer_tier() || row.visibility == store::documents::visibility::CLIENT
        })
        .filter(|row| {
            row.slug
                .as_ref()
                .is_none_or(|slug| slugs.insert(slug.clone()))
        })
        .collect())
}

pub(super) async fn read(
    state: &crate::McpState,
    actor: Identity,
    firm: Uuid,
    narrowed: Option<Uuid>,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: ReadArgs = super::decode_args(arguments)?;
    let unavailable = || ToolError::NotFound("visible document".into());
    let db = &state.application_store;
    if !projects(db, actor, firm, narrowed)
        .await?
        .iter()
        .any(|row| row.id == args.project_id)
    {
        return Err(unavailable());
    }
    let doc = documents(db, actor.role, args.project_id)
        .await?
        .into_iter()
        .find(|row| row.id == args.document_id)
        .ok_or_else(unavailable)?;
    let storage = state.storage.as_ref().ok_or_else(unavailable)?;
    let object = storage
        .get(&doc.storage_key)
        .await
        .map_err(|_| unavailable())?;
    let text = if doc.content_type == "application/pdf" {
        tokio::task::spawn_blocking(move || {
            std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&object.bytes))
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    } else if doc.content_type.starts_with("text/") || doc.content_type == "message/rfc822" {
        String::from_utf8_lossy(&object.bytes).into_owned()
    } else {
        String::new()
    };
    if text.trim().is_empty() {
        return Err(ToolError::NotFound("readable document text".into()));
    }
    let end = text
        .char_indices()
        .nth(DOCUMENT_LIMIT)
        .map(|(index, _)| index);
    Ok(result(json!({
        "id": doc.id, "title": doc.filename, "text": &text[..end.unwrap_or(text.len())],
        "truncated": end.is_some(),
    })))
}

fn result(data: Value) -> Value {
    let mut response = json!({"content": [{"type": "text", "text": data.to_string()}]});
    response["structuredContent"] = data;
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use store::documents::{source, visibility, IngestArgs};

    fn who(m: &crate::test_fixtures::FirmMatter) -> Identity {
        Identity {
            person_id: m.lawyer,
            role: Role::Lawyer,
        }
    }

    #[tokio::test]
    async fn a_search_is_bounded_by_its_phrase_its_project_and_its_result_limit() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let find = async |arguments: Value| {
                search(&m.db, who(&m), m.firm, None, &arguments)
                    .await
                    .map(|found| found["structuredContent"]["records"].as_array().unwrap().len())
            };
            let long = find(json!({"kind":"notes","query":"x".repeat(201)})).await;
            assert!(matches!(long, Err(ToolError::InvalidArguments(m)) if m == "Search phrase is too long."));

            for index in 0..=RESULT_LIMIT {
                let body = format!("Synthetic note {index}");
                store::communications::log_participant_note(
                    Some(m.firm),
                    m.lawyer,
                    m.project,
                    None,
                    &body,
                )
                .await
                .unwrap();
            }
            let notes = |project: Uuid| json!({"kind":"notes","query":"","project_id":project});
            assert_eq!(find(notes(m.project)).await.unwrap(), RESULT_LIMIT);
            assert_eq!(find(notes(Uuid::new_v4())).await.unwrap(), 0);

            for (table, kind) in [
                ("communication", "notes"),
                ("project_deadlines", "deadlines"),
                ("asset", "documents"),
            ] {
                store::test_support::hide_table(&m.pg, table).await;
                let failed = find(json!({"kind":kind,"query":""})).await;
                assert!(matches!(failed, Err(ToolError::Database(_))));
                store::test_support::restore_table(&m.pg, table).await;
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_document_is_read_as_text_or_named_unreadable() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let memory = Arc::new(store::test_support::MemoryStorage::default());
            let storage: Arc<dyn cloud::StorageService> = memory.clone();
            let mut state =
                crate::McpState::new(m.db.clone(), Arc::new(workflows::InMemoryRuntime::new()));
            let file = async |filename: &str, content_type: &str, bytes: &[u8]| {
                store::documents::ingest_bytes(
                    &m.db,
                    &storage,
                    &IngestArgs {
                        project_id: m.project,
                        source: source::UPLOAD,
                        filename,
                        kind: "unclassified",
                        content_type,
                        description: None,
                        visibility: visibility::INTERNAL,
                        secondary_storage_key: None,
                    },
                    bytes,
                )
                .await
                .unwrap()
            };
            let words = file("notes.txt", "text/plain", b"Synthetic words").await;
            let image = file("scan.png", "image/png", b"\x89PNG synthetic").await;
            let broken = file("broken.pdf", "application/pdf", b"%PDF-1.7 synthetic").await;
            let read_one = async |state: &crate::McpState, id: Uuid| {
                read(
                    state,
                    who(&m),
                    m.firm,
                    None,
                    &json!({"project_id":m.project,"document_id":id}),
                )
                .await
            };
            assert!(matches!(
                read_one(&state, words.asset_id).await,
                Err(ToolError::NotFound(m)) if m == "visible document"
            ));
            state.storage = Some(storage.clone());
            let text = read_one(&state, words.asset_id).await.unwrap();
            assert_eq!(text["structuredContent"]["text"], "Synthetic words");
            for unreadable in [image.asset_id, broken.asset_id] {
                assert!(matches!(
                    read_one(&state, unreadable).await,
                    Err(ToolError::NotFound(m)) if m == "readable document text"
                ));
            }
            // The same document named under another Project is not found.
            assert!(matches!(
                read(
                    &state,
                    who(&m),
                    m.firm,
                    None,
                    &json!({"project_id":Uuid::new_v4(),"document_id":words.asset_id}),
                )
                .await,
                Err(ToolError::NotFound(m)) if m == "visible document"
            ));
            memory.remove(&words.storage_key);
            assert!(matches!(
                read_one(&state, words.asset_id).await,
                Err(ToolError::NotFound(m)) if m == "visible document"
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn a_search_is_bounded_in_its_phrase_and_its_results() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let ask = |arguments: Value| {
                let (db, m) = (m.db.clone(), &m);
                async move { search(&db, who(m), m.firm, None, &arguments).await }
            };
            assert!(matches!(
                ask(json!({"kind": "documents", "query": "a".repeat(201)})).await,
                Err(ToolError::InvalidArguments(_))
            ));
            for number in 0..=RESULT_LIMIT {
                let bytes = format!("synthetic {number}");
                let id = store::test_support::seed_body_asset(&m.db, bytes.as_bytes()).await;
                sqlx::query("UPDATE asset SET project_id=$2 WHERE id=$1")
                    .bind(id)
                    .bind(m.project)
                    .execute(m.pg.pool())
                    .await
                    .unwrap();
            }
            let count = |found: Value| {
                found["structuredContent"]["records"]
                    .as_array()
                    .unwrap()
                    .len()
            };
            for (project, query, expected) in [
                (m.project, "", RESULT_LIMIT),
                (m.project, "no such document", 0),
                (Uuid::now_v7(), "", 0),
            ] {
                let found =
                    ask(json!({"kind": "documents", "query": query, "project_id": project}))
                        .await
                        .unwrap();
                assert_eq!(count(found), expected);
            }
        })
        .await;
    }
}
