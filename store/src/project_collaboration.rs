//! The owning Firm's collaboration connections and audited Project reference quarantine.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::projects::Project;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CollaborationConnections {
    pub slack: bool,
    pub notion: bool,
}

impl CollaborationConnections {
    /// Read active connection metadata without opening credentials or calling providers.
    pub async fn for_firms(firms: &[Uuid]) -> Result<HashMap<Uuid, Self>, sqlx::Error> {
        if firms.is_empty() {
            return Ok(HashMap::new());
        }
        let pg = crate::postgres::matter::authority_for("firm_integration_secret")
            .await
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        let rows: Vec<(Uuid, bool, bool)> = sqlx::query_as(
            "SELECT firm_id, bool_or(provider = 'slack'), bool_or(provider = 'notion')
             FROM firm_integration_secret WHERE firm_id = ANY($1) AND status = 'active'
               AND ((provider = 'slack' AND kind = 'slack_bot_token')
                 OR (provider = 'notion' AND kind = 'notion_token'))
             GROUP BY firm_id",
        )
        .bind(firms)
        .fetch_all(pg.pool())
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, slack, notion)| (id, Self { slack, notion }))
            .collect())
    }

    /// Missing ownership, missing credentials, and storage failures hide collaboration links.
    pub async fn for_firm(firm: Option<Uuid>) -> Self {
        let Some(firm) = firm else {
            return Self::default();
        };
        Self::for_firms(&[firm])
            .await
            .ok()
            .and_then(|connections| connections.get(&firm).copied())
            .unwrap_or_default()
    }

    pub fn redact(self, project: &mut Project) {
        if !self.slack {
            project.internal_slack_channel_id = None;
            project.internal_slack_channel_url = None;
            project.external_slack_channel_url = None;
        }
        if !self.notion {
            project.private_notion_page_url = None;
            project.shared_notion_page_url = None;
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Slack,
    Notion,
}

/// Detach one provider's Project coordinates and record the audit in the same transaction.
/// The Firm predicate pins the write to the authorization decision made by the caller.
pub async fn quarantine(
    project_id: Uuid,
    firm_id: Uuid,
    actor_id: Uuid,
    provider: Provider,
    private_only: bool,
) -> Result<bool, sqlx::Error> {
    let pg = crate::postgres::matter::authority_for("project")
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    let mut transaction = pg.pool().begin().await?;
    let (sql, action) = match provider {
        Provider::Slack => (
            "UPDATE project SET internal_slack_channel_id = NULL, internal_slack_channel_url = NULL,
                 external_slack_channel_url = CASE WHEN $3 THEN external_slack_channel_url END,
                 updated_at = now()
             WHERE id = $1 AND firm_id = $2 AND (internal_slack_channel_id IS NOT NULL
                OR internal_slack_channel_url IS NOT NULL
                OR (NOT $3 AND external_slack_channel_url IS NOT NULL))",
            "slack_references_quarantined",
        ),
        Provider::Notion => (
            "UPDATE project SET private_notion_page_url = NULL,
                 shared_notion_page_url = CASE WHEN $3 THEN shared_notion_page_url END,
                 updated_at = now()
             WHERE id = $1 AND firm_id = $2 AND (private_notion_page_url IS NOT NULL
                OR (NOT $3 AND shared_notion_page_url IS NOT NULL))",
            "notion_references_quarantined",
        ),
    };
    let changed = sqlx::query(sql)
        .bind(project_id)
        .bind(firm_id)
        .bind(private_only)
        .execute(&mut *transaction)
        .await?
        .rows_affected()
        != 0;
    if changed {
        crate::relationship_logs::record_on(
            &mut *transaction,
            Uuid::now_v7(),
            &crate::relationship_logs::NewRelationshipLog {
                actor_person_id: Some(actor_id),
                subject_type: "project".into(),
                subject_id: project_id,
                action: action.into(),
                detail: format!("Owning Firm {firm_id}; stale provider references detached"),
                project_id: Some(project_id),
            },
        )
        .await?;
    }
    transaction.commit().await?;
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stale_references_are_detached_once_and_hidden_without_an_active_connection() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (firm, actor) =
                crate::test_support::seed_firm_with_new_brand(&db, "synthetic-collaboration").await;
            let project = crate::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic Channels")
                .await
                .id;
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            sqlx::query(
                "UPDATE project SET internal_slack_channel_id='C0SYNTHETIC',
                 internal_slack_channel_url='https://example.com/internal',
                 external_slack_channel_url='https://example.com/external',
                 private_notion_page_url='https://example.com/private',
                 shared_notion_page_url='https://example.com/shared' WHERE id=$1",
            )
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
            let read = || async { crate::projects::find_by_id(&db, project).await.unwrap().unwrap() };

            assert!(CollaborationConnections::for_firms(&[]).await.unwrap().is_empty());
            let none = CollaborationConnections::default();
            assert_eq!(CollaborationConnections::for_firm(None).await, none);
            assert_eq!(CollaborationConnections::for_firm(Some(firm)).await, none);
            sqlx::query(
                "INSERT INTO firm_integration_secret (id, firm_id, provider, kind, version, ciphertext, wrapped_dek,
                 kms_key_version, kms_context, status, actor_id, created_at, updated_at)
                 VALUES (gen_random_uuid(), $1, 'notion', 'notion_token', 1, 'sealed', 'sealed', 'synthetic',
                 'synthetic', 'active', $2, now(), now())",
            )
            .bind(firm)
            .bind(actor)
            .execute(pg.pool())
            .await
            .unwrap();
            let connections = CollaborationConnections::for_firm(Some(firm)).await;
            assert_eq!((connections.slack, connections.notion), (false, true));
            let mut shown = read().await;
            connections.redact(&mut shown);
            assert_eq!(shown.internal_slack_channel_id, None);
            assert_eq!(shown.external_slack_channel_url, None);
            assert_eq!(shown.shared_notion_page_url.as_deref(), Some("https://example.com/shared"));
            none.redact(&mut shown);
            assert_eq!((shown.private_notion_page_url, shown.shared_notion_page_url), (None, None));

            // Another Firm's decision never detaches this Project's references.
            let other_firm = Uuid::now_v7();
            assert!(!quarantine(project, other_firm, actor, Provider::Slack, false).await.unwrap());
            assert!(quarantine(project, firm, actor, Provider::Slack, true).await.unwrap());
            let private_only = read().await;
            assert_eq!(private_only.internal_slack_channel_url, None);
            assert_eq!(private_only.external_slack_channel_url.as_deref(), Some("https://example.com/external"));
            assert!(!quarantine(project, firm, actor, Provider::Slack, true).await.unwrap());
            assert!(quarantine(project, firm, actor, Provider::Slack, false).await.unwrap());
            assert!(quarantine(project, firm, actor, Provider::Notion, false).await.unwrap());
            let detached = read().await;
            assert_eq!(detached.external_slack_channel_url, None);
            assert_eq!((detached.private_notion_page_url, detached.shared_notion_page_url), (None, None));
            let audited: Vec<String> = sqlx::query_scalar(
                "SELECT action FROM relationship_log WHERE subject_id=$1 AND action LIKE '%quarantined' ORDER BY action",
            )
            .bind(project)
            .fetch_all(pg.pool())
            .await
            .unwrap();
            assert_eq!(audited, ["notion_references_quarantined", "slack_references_quarantined", "slack_references_quarantined"]);
        })
        .await;
    }
}
