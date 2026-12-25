//! Firm-connector access to the Project's existing court record.
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use store::application_store::ApplicationStore;
use store::cases::{self, EntryKind, NewDocketEntry};
use uuid::Uuid;

use super::{chat_records, Identity, ToolError};

pub(super) const LIST: &str = "list_docket_entries";
pub(super) const RECORD: &str = "record_docket_entry";

pub(super) fn descriptors() -> [Value; 2] {
    [
        json!({
            "name": LIST, "description": "Read an authorized Project case's Docket Entries.",
            "inputSchema": {"type":"object","additionalProperties":false,
              "properties":{"project_id":{"type":"string","format":"uuid"},"case_id":{"type":"string","format":"uuid"}},
              "required":["project_id","case_id"]}
        }),
        json!({
            "name": RECORD, "description": "Record a Docket Entry in Navigator. This does not file with a court or share a document.",
            "inputSchema": {"type":"object","additionalProperties":false,
              "properties":{"project_id":{"type":"string","format":"uuid"},"case_id":{"type":"string","format":"uuid"},
                "request_id":{"type":"string","format":"uuid"},"entry_number":{"type":"string"},
                "number_pending":{"type":"boolean"},"kind":{"type":"string","enum":EntryKind::ALL.iter().map(|k| k.as_str()).collect::<Vec<_>>()},
                "title":{"type":"string"},"party":{"type":"string"},"filed_or_served_on":{"type":"string"},
                "scheduled_on":{"type":"string","format":"date-time"},"document_id":{"type":"string","format":"uuid"}},
              "required":["project_id","case_id","request_id","kind","title"]}
        }),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseArgs {
    project_id: Uuid,
    case_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordArgs {
    project_id: Uuid,
    case_id: Uuid,
    request_id: Uuid,
    entry_number: Option<String>,
    #[serde(default)]
    number_pending: bool,
    kind: String,
    title: String,
    party: Option<String>,
    filed_or_served_on: Option<String>,
    scheduled_on: Option<DateTime<Utc>>,
    document_id: Option<Uuid>,
}

/// The document is a live one of the same Project.
async fn require_document(
    db: &store::application_store::ApplicationStore,
    project: Uuid,
    document: Uuid,
) -> Result<(), ToolError> {
    let asset = store::assets::find_by_id(db, document)
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?;
    if !asset.is_some_and(|asset| asset.project_id == Some(project) && asset.deleted_at.is_none()) {
        return Err(ToolError::NotFound("Project document.".into()));
    }
    Ok(())
}

async fn require_case(
    db: &ApplicationStore,
    identity: Identity,
    firm: Uuid,
    project: Uuid,
    case: Uuid,
) -> Result<(), ToolError> {
    let not_found = || ToolError::NotFound("Project case.".into());
    if chat_records::projects(db, identity, firm, Some(project))
        .await?
        .is_empty()
    {
        return Err(not_found());
    }
    if !cases::for_project(db, project)
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?
        .iter()
        .any(|record| record.id == case)
    {
        return Err(not_found());
    }
    Ok(())
}

pub(super) async fn list(
    db: &ApplicationStore,
    identity: Identity,
    firm: Uuid,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: CaseArgs = serde_json::from_value(arguments.clone())
        .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
    require_case(db, identity, firm, args.project_id, args.case_id).await?;
    let rows = cases::docket(db, args.case_id)
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?;
    Ok(
        json!({"content":[{"type":"text","text":"Docket Entries read."}],
              "structuredContent":{"entries":rows}}),
    )
}

pub(super) async fn record(
    db: &ApplicationStore,
    identity: Identity,
    firm: Uuid,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: RecordArgs = serde_json::from_value(arguments.clone())
        .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
    require_case(db, identity, firm, args.project_id, args.case_id).await?;
    let title = args.title.trim();
    let number = args.entry_number.as_deref().map(str::trim);
    if title.is_empty()
        || args.request_id.is_nil()
        || args.number_pending == number.is_some()
        || number.is_some_and(str::is_empty)
    {
        return Err(ToolError::InvalidArguments(
            "Provide a title, a request ID, and either an entry number or number_pending.".into(),
        ));
    }
    let kind = EntryKind::parse(&args.kind)
        .ok_or_else(|| ToolError::InvalidArguments("Unknown Docket Entry kind.".into()))?;
    if kind.is_appearance() != args.scheduled_on.is_some() {
        return Err(ToolError::InvalidArguments(
            "A scheduled time is required for hearings and trials only.".into(),
        ));
    }
    if let Some(date) = &args.filed_or_served_on {
        chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| {
            ToolError::InvalidArguments("Use YYYY-MM-DD for the filing date.".into())
        })?;
    }
    if let Some(id) = args.document_id {
        require_document(db, args.project_id, id).await?;
    }
    let entry = cases::record_requested_entry(
        db,
        &NewDocketEntry {
            case_id: args.case_id,
            entry_number: number,
            title,
            kind,
            party: args.party.as_deref(),
            filed_or_served_on: args.filed_or_served_on.as_deref(),
            scheduled_on: args.scheduled_on,
            supersedes: None,
            document_asset_id: args.document_id,
            notation_id: None,
        },
        args.request_id,
        identity.person_id,
    )
    .await
    .map_err(|error| ToolError::Database(error.to_string()))?;
    Ok(
        json!({"content":[{"type":"text","text":"Docket Entry recorded."}],
              "structuredContent":{"entry":entry}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_docket_is_read_and_written_only_through_its_project_and_valid_arguments() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let who = Identity {
                person_id: m.lawyer,
                role: store::persons::Role::Lawyer,
            };
            let case = cases::open_case(
                &m.db,
                &cases::NewCase {
                    project_id: m.project,
                    caption: "Sample v. Example",
                    forum: None,
                    jurisdiction: None,
                    docket_number: None,
                    judge: None,
                    posture: "defendant",
                },
            )
            .await
            .unwrap()
            .id;
            let scope = json!({"project_id":m.project,"case_id":case});
            assert!(matches!(
                list(&m.db, who, m.firm, &json!({"project_id":m.project})).await,
                Err(ToolError::InvalidArguments(_))
            ));
            assert!(matches!(
                record(&m.db, who, m.firm, &scope).await,
                Err(ToolError::InvalidArguments(_))
            ));

            let evidence = store::test_support::seed_body_asset(&m.db, b"synthetic order").await;
            let mut entry = json!({"project_id":m.project,"case_id":case,"request_id":Uuid::new_v4(),
                "number_pending":true,"kind":"order","title":"Synthetic order","document_id":evidence});
            let refused = record(&m.db, who, m.firm, &entry).await.unwrap_err();
            assert!(matches!(refused, ToolError::NotFound(m) if m == "Project document."));

            sqlx::query("UPDATE asset SET project_id=$2 WHERE id=$1")
                .bind(evidence)
                .bind(m.project)
                .execute(m.pg.pool())
                .await
                .unwrap();
            entry["filed_or_served_on"] = json!("2026-01-15");
            // An unreadable document is not reported as a missing one.
            store::test_support::hide_table(&m.pg, "asset").await;
            assert!(matches!(
                record(&m.db, who, m.firm, &entry).await,
                Err(ToolError::Database(_))
            ));
            store::test_support::restore_table(&m.pg, "asset").await;
            store::test_support::refuse_writes(&m.pg, "case_docket_entry").await;
            assert!(matches!(
                record(&m.db, who, m.firm, &entry).await,
                Err(ToolError::Database(_))
            ));
            store::test_support::accept_writes(&m.pg, "case_docket_entry").await;
            let empty = list(&m.db, who, m.firm, &scope).await.unwrap();
            assert_eq!(empty["structuredContent"]["entries"], json!([]));

            entry.as_object_mut().unwrap().remove("document_id");
            record(&m.db, who, m.firm, &entry).await.unwrap();
            let listed = list(&m.db, who, m.firm, &scope).await.unwrap();
            let entries = listed["structuredContent"]["entries"].as_array().unwrap();
            assert_eq!(entries.len(), 1, "a paper not yet on file still has its entry");

            store::test_support::hide_table(&m.pg, "case_docket_entry").await;
            assert!(matches!(
                list(&m.db, who, m.firm, &scope).await,
                Err(ToolError::Database(_))
            ));
            store::test_support::restore_table(&m.pg, "case_docket_entry").await;
        })
        .await;
    }
}
