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
