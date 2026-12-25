//! Build a link to the authenticated Notation workflow without changing the Project.

use reqwest::Url;
use serde::Deserialize;
use serde_json::{json, Value};
use store::access::MatterViewer;
use store::persons::Role;
use uuid::Uuid;

use super::{Identity, ToolError};
use crate::{server::McpState, Principal};

pub(super) const NAME: &str = "notation_handoff";

pub(super) fn descriptor() -> Value {
    json!({
        "name": NAME,
        "description": "Open an existing Notation in Navigator or, for the Project's participating lawyers, open the creation form with an eligible Template selected. Choose your personal Project or an eligible client Project. If approval is required, open the Navigator link and retry after approval. A lawyer reviews the rendered document, signers, and signing fields in Navigator before explicitly sending for signature.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "project_id": {"type": "string", "format": "uuid"},
                "target": {
                    "type": "object",
                    "properties": {
                        "notation_id": {"type": "string", "format": "uuid"},
                        "template_code": {"type": "string", "minLength": 1}
                    },
                    "oneOf": [
                        {"required": ["notation_id"]},
                        {"required": ["template_code"]}
                    ],
                    "additionalProperties": false
                }
            },
            "required": ["project_id", "target"],
            "additionalProperties": false
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    project_id: Uuid,
    target: Target,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Target {
    NotationId(Uuid),
    TemplateCode(String),
}

pub(super) async fn call(
    state: &McpState,
    actor: Identity,
    principal: Option<&Principal>,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args = super::decode_args::<Args>(arguments)?;
    let db = &state.application_store;
    let not_found = || ToolError::NotFound("Project notation handoff".into());
    let access = super::portal_access();
    if store::personal_projects::owner_access(args.project_id, actor.person_id, access.brand)
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?
        != Some(true)
    {
        if let Some(approval) =
            super::project_approval::required(state, principal, actor.person_id, args.project_id)
                .await?
        {
            return Ok(approval);
        }
    }
    let viewer = access
        .matter_viewer(db, Some(actor.person_id), actor.role, args.project_id)
        .await
        .map_err(ToolError::Database)?
        .filter(|viewer| *viewer != MatterViewer::Clerk)
        .ok_or_else(not_found)?;
    let project = store::projects::find_by_id(db, args.project_id)
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?
        .ok_or_else(not_found)?;
    if !store::projects::is_valid_code(&project.code) {
        return Err(not_found());
    }
    let origin = origin_for(actor.role, &project.brand, &state.site_origin);
    let mut url = Url::parse(&origin).map_err(|error| ToolError::Internal(error.to_string()))?;

    let message = match args.target {
        Target::NotationId(id) => {
            let notation = store::notations::find_by_id(db, id)
                .await
                .map_err(|error| ToolError::Database(error.to_string()))?
                .filter(|notation| notation.project_id == project.id)
                .ok_or_else(not_found)?;
            if viewer.is_firm_side() {
                url.set_path(&format!("/app/lawyer/notations/{id}/run"));
                "Sign in to Navigator to open the Notation Run."
            } else {
                if notation.is_counsel_preview() || notation.person_id != actor.person_id {
                    return Err(not_found());
                }
                let workspace = if actor.role == Role::Client {
                    "portal"
                } else {
                    "app"
                };
                url.set_path(&format!(
                    "/{workspace}/projects/{}/intake/{id}",
                    project.code
                ));
                "Sign in to Navigator to continue your Notation."
            }
        }
        Target::TemplateCode(code) => {
            if !viewer.is_firm_side() {
                return Err(not_found());
            }
            let template = store::templates::resolve(db, Some(project.id), code.trim())
                .await
                .map_err(|error| ToolError::Database(error.to_string()))?
                .filter(|template| template.asset_id.is_some())
                .ok_or_else(not_found)?;
            url.set_path(&format!("/app/projects/{}/notations/new", project.code));
            url.query_pairs_mut()
                .append_pair("template_code", &template.code);
            "Sign in to Navigator to review the Template and start the Notation."
        }
    };
    Ok(json!({
        "content": [{"type": "text", "text": format!("{message} {url}")}],
        "structuredContent": {"url": url.as_str()}
    }))
}

/// A client's `/portal` is on the Project's Brand host. Everyone else opens
/// `/app`, which only the site's own host serves.
fn origin_for(role: Role, brand: &str, site_origin: &str) -> String {
    if role != Role::Client {
        return site_origin.to_owned();
    }
    views::brand::project_origin(brand, site_origin).unwrap_or_else(|| site_origin.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixtures::FirmMatter;

    struct Handoff {
        matter: FirmMatter,
        state: McpState,
        template: Uuid,
        client: Identity,
    }

    /// A Firm matter with one client participant and one published Template.
    async fn handoff() -> Handoff {
        let matter = crate::test_fixtures::firm_matter().await;
        crate::test_fixtures::wear_published_brand(&matter).await;
        let client = store::persons::create(
            &matter.db,
            &store::persons::NewPerson::with_role(
                "Sample Client",
                crate::test_fixtures::email(),
                Role::Client,
            ),
        )
        .await
        .unwrap()
        .id;
        crate::test_fixtures::participate(&matter.db, matter.project, client).await;
        let template = store::templates::save_version(
            &matter.db,
            None,
            "sample__handoff",
            store::templates::Version {
                title: "Sample Handoff".into(),
                respondent_type: "person".into(),
                asset_id: None,
                form_code: None,
                kind: Some("onboarding".into()),
                source_commit_sha: None,
            },
        )
        .await
        .unwrap()
        .into_model()
        .id;
        let state = McpState::new(
            matter.db.clone(),
            std::sync::Arc::new(workflows::InMemoryRuntime::new()),
        );
        Handoff {
            matter,
            state,
            template,
            client: Identity {
                person_id: client,
                role: Role::Client,
            },
        }
    }

    impl Handoff {
        fn lawyer(&self) -> Identity {
            Identity {
                person_id: self.matter.lawyer,
                role: Role::Lawyer,
            }
        }

        async fn notation(&self, respondent: Uuid) -> Uuid {
            store::notations::create(
                &self.matter.db,
                &store::notations::NewNotation::new(
                    self.template,
                    respondent,
                    self.matter.project,
                    "BEGIN",
                ),
            )
            .await
            .unwrap()
            .id
        }

        async fn open(&self, actor: Identity, target: Value) -> Result<String, ToolError> {
            let project = self.matter.project;
            let mut principal = Principal::new("sample@example.test");
            principal.formation_project = Some(project);
            call(
                &self.state,
                actor,
                Some(&principal),
                &json!({"project_id": project, "target": target}),
            )
            .await
            .map(|opened| {
                let url = opened["structuredContent"]["url"].as_str().unwrap();
                Url::parse(url).unwrap().path().to_owned()
            })
        }
    }

    #[test]
    fn only_a_client_is_sent_to_the_project_brand_host() {
        let site = "https://www.guiebshook.com";
        assert_eq!(origin_for(Role::Lawyer, "vesta", site), site);
        assert_eq!(
            origin_for(Role::Client, "vesta", site),
            "https://www.vestaestateplanning.com"
        );
        let unregistered = origin_for(Role::Client, "no-such-brand", site);
        assert_eq!(unregistered, site);
    }

    /// The Firm's side opens the run, the respondent opens the intake, and
    /// nobody else on the matter learns the Notation exists.
    #[tokio::test]
    async fn each_side_is_sent_to_its_own_page_for_a_notation() {
        store::test_support::with_postgres(async {
            let h = handoff().await;
            let theirs = h.notation(h.client.person_id).await;
            let other = h.notation(h.matter.lawyer).await;
            assert_eq!(
                h.open(h.lawyer(), json!({"notation_id": theirs}))
                    .await
                    .unwrap(),
                format!("/app/lawyer/notations/{theirs}/run")
            );
            let intake = h
                .open(h.client, json!({"notation_id": theirs}))
                .await
                .unwrap();
            assert!(intake.starts_with("/portal/projects/"));
            assert!(intake.ends_with(&format!("/intake/{theirs}")));
            for target in [
                json!({"notation_id": other}),
                json!({"template_code": "sample__handoff"}),
            ] {
                assert!(matches!(
                    h.open(h.client, target).await,
                    Err(ToolError::NotFound(_))
                ));
            }
            let unpublished = h
                .open(h.lawyer(), json!({"template_code": "sample__handoff"}))
                .await;
            assert!(
                matches!(unpublished, Err(ToolError::NotFound(_))),
                "a Template with no published document cannot start a Notation"
            );
        })
        .await;
    }

    /// A `ChatGPT` connection opens nothing until the lawyer approves the Project.
    #[tokio::test]
    async fn an_unapproved_connection_is_sent_to_approve_the_project() {
        store::test_support::with_postgres(async {
            let h = handoff().await;
            let principal = crate::test_fixtures::chatgpt_principal();
            let target = json!({"template_code": "sample__handoff"});
            let args = json!({"project_id": h.matter.project, "target": target});
            let open = || call(&h.state, h.lawyer(), Some(&principal), &args);
            assert!(
                matches!(open().await, Err(ToolError::NotFound(_))),
                "a Project with no client to respond has nothing to approve"
            );
            let owner = store::persons::create(
                &h.matter.db,
                &store::persons::NewPerson::with_role(
                    "Sample Owner",
                    crate::test_fixtures::email(),
                    Role::Client,
                ),
            )
            .await
            .unwrap();
            store::participation::add_participant(
                &h.matter.db,
                &store::participation::AddParticipantCommand {
                    project_id: h.matter.project,
                    person_id: owner.id,
                    dri: store::participation::DriRequest::Designate(
                        store::projects::DriSide::Client,
                    ),
                    actor: store::participation::DriActor::System,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                open().await.unwrap()["structuredContent"]["status"],
                "project_approval_required"
            );
            store::test_support::hide_table(&h.matter.pg, "project").await;
            assert!(matches!(open().await, Err(ToolError::Database(_))));
            store::test_support::restore_table(&h.matter.pg, "project").await;
        })
        .await;
    }

    /// A failed read is a database error, never "no such handoff".
    #[tokio::test]
    async fn an_unreadable_record_is_not_reported_as_missing() {
        store::test_support::with_postgres(async {
            let h = handoff().await;
            let notation = h.notation(h.client.person_id).await;
            for (table, target) in [
                ("notation", json!({"notation_id": notation})),
                ("template", json!({"template_code": "sample__handoff"})),
            ] {
                store::test_support::hide_table(&h.matter.pg, table).await;
                assert!(matches!(
                    h.open(h.lawyer(), target).await,
                    Err(ToolError::Database(_))
                ));
                store::test_support::restore_table(&h.matter.pg, table).await;
            }
        })
        .await;
    }

    /// A Firm member who is the client on their own matter continues the
    /// intake in the workspace they sign in to.
    #[tokio::test]
    async fn a_lawyer_who_is_the_client_continues_in_the_app() {
        store::test_support::with_postgres(async {
            let h = handoff().await;
            let theirs = h.notation(h.matter.lawyer).await;
            sqlx::query(
                "UPDATE person_project_role SET participation='client' \
                 WHERE project_id=$1 AND person_id=$2",
            )
            .bind(h.matter.project)
            .bind(h.matter.lawyer)
            .execute(h.matter.pg.pool())
            .await
            .unwrap();
            let intake = h
                .open(h.lawyer(), json!({"notation_id": theirs}))
                .await
                .unwrap();
            assert!(intake.starts_with("/app/projects/"), "{intake}");
            assert!(intake.ends_with(&format!("/intake/{theirs}")), "{intake}");
        })
        .await;
    }

    /// A person's own self-serve Project opens without a selection.
    #[tokio::test]
    async fn a_self_serve_project_opens_for_its_owner() {
        store::test_support::with_postgres(async {
            let h = handoff().await;
            let theirs = h.notation(h.client.person_id).await;
            let mut tx = h.matter.pg.pool().begin().await.unwrap();
            sqlx::query("SET LOCAL session_replication_role=replica")
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query("UPDATE project SET self_serve=true, client_dri_person_id=$2 WHERE id=$1")
                .bind(h.matter.project)
                .bind(h.client.person_id)
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            let arguments =
                json!({"project_id": h.matter.project, "target": {"notation_id": theirs}});
            let opened = call(&h.state, h.client, None, &arguments).await.unwrap();
            let url = opened["structuredContent"]["url"].as_str().unwrap();
            assert!(url.ends_with(&format!("/intake/{theirs}")), "{url}");
        })
        .await;
    }

    /// Only the selected Project, or the caller's own self-serve one, opens.
    #[tokio::test]
    async fn an_unselected_project_must_be_the_callers_own() {
        store::test_support::with_postgres(async {
            let h = handoff().await;
            let arguments = json!({"project_id": h.matter.project,
                "target": {"template_code": "sample__handoff"}});
            let open = async || call(&h.state, h.lawyer(), None, &arguments).await;
            assert!(matches!(open().await, Err(ToolError::NotFound(_))));
            store::test_support::hide_table(&h.matter.pg, "project").await;
            assert!(matches!(open().await, Err(ToolError::Database(_))));
        })
        .await;
    }

    #[tokio::test]
    async fn a_link_needs_a_site_address_and_a_routable_code() {
        store::test_support::with_postgres(async {
            let mut h = handoff().await;
            let notation = h.notation(h.client.person_id).await;
            let target = json!({"notation_id": notation});
            h.state.site_origin = "not an address".into();
            assert!(matches!(
                h.open(h.lawyer(), target.clone()).await,
                Err(ToolError::Internal(_))
            ));
            let mut tx = h.matter.pg.pool().begin().await.unwrap();
            for statement in [
                "SET LOCAL session_replication_role=replica",
                "UPDATE project SET code='Not A Code'",
            ] {
                sqlx::query(statement).execute(&mut *tx).await.unwrap();
            }
            tx.commit().await.unwrap();
            assert!(matches!(
                h.open(h.lawyer(), target).await,
                Err(ToolError::NotFound(_))
            ));
        })
        .await;
    }
}
