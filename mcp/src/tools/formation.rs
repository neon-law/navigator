//! The authenticated founder's self-service Nevada LLC draft.
use super::ToolError;
use crate::{McpState, Principal};
use serde::Deserialize;
use serde_json::{json, Value};
use store::personal_projects::{self, FORMATION};
use uuid::Uuid;
use workflows::notation_session::{self, ClientIntakeStep};

pub const START: &str = "start_formation";
pub const STEP: &str = "resume_formation";
pub const ANSWER: &str = "answer_formation";

#[must_use]
pub fn descriptors() -> [Value; 3] {
    let project = json!({"type":"string","format":"uuid","description":"Client Project selected when starting the workflow. If approval is required, open the Navigator link and retry after approval. Omit for personal drafts."});
    let id = json!({"type":"string","format":"uuid"});
    [
        descriptor(
            START,
            "Start or resume a Nevada LLC draft in the chosen personal or authorized client Project.",
            &json!({"project_id":project}), &[], false,
        ),
        descriptor(
            STEP,
            "Return the current question or draft PDF link for one of the user's Nevada LLC formations.",
            &json!({"project_id":project,"notation_id":id}), &["notation_id"], true,
        ),
        descriptor(
            ANSWER,
            "Save the user's answer to the current question in their selected Nevada LLC draft. Show the next question.",
            &json!({"project_id":project,"notation_id":id,"question_code":{"type":"string"},"value":{"type":"string"}}),
            &["notation_id","question_code","value"], false,
        ),
    ]
}

fn descriptor(
    name: &str,
    description: &str,
    properties: &Value,
    required: &[&str],
    read_only: bool,
) -> Value {
    json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
        "annotations":{"readOnlyHint":read_only,"openWorldHint":false,"destructiveHint":false}})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    project_id: Option<Uuid>,
    notation_id: Uuid,
    question_code: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resume {
    project_id: Option<Uuid>,
    notation_id: Uuid,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    project_id: Option<Uuid>,
}

fn unavailable(_: impl std::fmt::Display) -> ToolError {
    ToolError::Internal("The formation could not be loaded or saved.".into())
}

#[derive(Default)]
struct FormationArguments {
    requested: Option<Uuid>,
    selected: Option<Uuid>,
    answer: Option<Answer>,
}

fn formation_arguments(name: &str, arguments: &Value) -> Result<FormationArguments, ToolError> {
    match name {
        START => Ok(FormationArguments {
            requested: super::decode_args::<Option<Start>>(arguments)?
                .unwrap_or_default()
                .project_id,
            ..Default::default()
        }),
        STEP => {
            let input = super::decode_args::<Resume>(arguments)?;
            Ok(FormationArguments {
                requested: input.project_id,
                selected: Some(input.notation_id),
                answer: None,
            })
        }
        ANSWER => {
            let input = super::decode_args::<Answer>(arguments)?;
            Ok(FormationArguments {
                requested: input.project_id,
                selected: Some(input.notation_id),
                answer: Some(input),
            })
        }
        _ => Err(ToolError::Unknown(name.into())),
    }
}

pub async fn call(
    state: &McpState,
    owner: Uuid,
    principal: Option<&Principal>,
    name: &str,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let db = &state.application_store;
    if !store::persons::is_admitted(db, owner).await? {
        return Err(ToolError::Forbidden("Contact Neon Law for access.".into()));
    }
    let brand = views::brand::brand_key().as_str();
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(unavailable)?;
    let storage = state.storage.as_ref();
    let FormationArguments {
        requested,
        selected,
        answer,
    } = formation_arguments(name, arguments)?;
    let draft = if let Some(id) = requested {
        if let Some(approval) =
            super::project_approval::required(state, principal, owner, id).await?
        {
            return Ok(approval);
        }
        client_draft(state, owner, id, selected).await?
    } else {
        if name == START {
            let template = store::templates::resolve(db, None, FORMATION)
                .await
                .map_err(unavailable)?
                .ok_or_else(|| ToolError::NotFound("Nevada LLC Formation".into()))?;
            let snapshot =
                notation_session::questionnaire_snapshot_for_template(db, storage, &template)
                    .await
                    .map_err(unavailable)?;
            personal_projects::start_formation(&pg, owner, brand, template.id, snapshot, None)
                .await
                .map_err(unavailable)?;
        }
        let mut drafts = personal_projects::formations(&pg, owner, brand)
            .await
            .map_err(unavailable)?;
        match selected {
            Some(id) => drafts.into_iter().find(|row| row.id == id),
            None if drafts.len() == 1 => drafts.pop(),
            None => {
                let choices: Vec<_> = drafts
                    .iter()
                    .map(|row| json!({"notation_id":row.id,"name":row.label}))
                    .collect();
                return Ok(payload(
                    &json!({"status":"choose_formation","formations":choices}),
                ));
            }
        }
        .ok_or_else(|| ToolError::NotFound("formation".into()))?
    };
    let _lane = store::notation_machine_state::acquire_lane(&pg, draft.id)
        .await
        .map_err(unavailable)?;
    let row = store::notations::find_by_id(db, draft.id)
        .await
        .map_err(unavailable)?
        .ok_or_else(|| ToolError::NotFound("formation".into()))?;
    let step = || notation_session::formation_step(db, storage, draft.id, requested.is_some());
    let mut current = step().await.map_err(unavailable)?;
    if let Some(input) = answer {
        let question = match &current {
            ClientIntakeStep::NeedsAnswer { question, .. }
                if row.state == "BEGIN" && question.code == input.question_code =>
            {
                question
            }
            _ => {
                return Err(ToolError::Conflict(
                    "Resume the formation to see its current question.".into(),
                ));
            }
        };
        validate_answer(question, &input.value)?;
        notation_session::record_intake_answer(
            db,
            storage,
            draft.id,
            &input.question_code,
            &input.value,
            None,
            if requested.is_some() {
                notation_session::AnswerAuthor::lawyer(Some(owner))
            } else {
                notation_session::AnswerAuthor::client(Some(owner))
            },
        )
        .await
        .map_err(unavailable)?;
        current = step().await.map_err(unavailable)?;
    }
    formation_response(state, &draft, current, requested).await
}

async fn formation_response(
    state: &McpState,
    draft: &personal_projects::Formation,
    current: ClientIntakeStep,
    requested: Option<Uuid>,
) -> Result<Value, ToolError> {
    let db = &state.application_store;
    let storage = state.storage.as_ref();
    let value = match current {
        ClientIntakeStep::NeedsAnswer {
            question,
            position,
            total,
            ..
        } => {
            let mut next = json!({"notation_id":draft.id,"project_id":requested,"position":position,"total":total,"question_code":question.code,"prompt":question.prompt,"answer_type":question.answer_type,"choices":question.choices,"help":question.help_text});
            if store::question_registry::answer_type_is_aggregate(&question.answer_type) {
                next["value_format"] = json!({"type":"JSON array encoded as a string","required":["name"],"fields":store::question_registry::PERSON_ROW_PARTS});
            }
            next
        }
        ClientIntakeStep::Complete { .. } => {
            let projection = notation_session::render_answer_projection(db, storage, draft.id)
                .await
                .map_err(unavailable)?;
            let answers: std::collections::BTreeMap<_, _> = projection
                .answers
                .into_iter()
                .filter_map(|a| Some((a.state_name?, store::answers::display_value(&a.value))))
                .collect();
            let site = &state.site_origin;
            let path = requested.map_or_else(
                || format!("{}/draft.pdf", draft.intake_path()),
                |_| format!("/app/lawyer/notations/{}/formation-draft.pdf", draft.id),
            );
            json!({"status":"draft","notation_id":draft.id,"answers":answers,"draft_pdf":format!("{site}{path}"), "review_url":format!("{site}/contact"),"notice":"Download the draft for self-filing. Legal advice requires an active retainer for this matter. Lawyer review is optional and you pay only after final fee approval."})
        }
    };
    Ok(payload(&value))
}

async fn client_draft(
    state: &McpState,
    owner: Uuid,
    id: Uuid,
    selected: Option<Uuid>,
) -> Result<personal_projects::Formation, ToolError> {
    let db = &state.application_store;
    let storage = state.storage.as_ref();
    let brand = views::brand::brand_key().as_str();
    let actor = store::persons::find_by_id(db, owner)
        .await?
        .ok_or_else(|| ToolError::NotFound("Person".into()))?;
    let (project, respondent) =
        store::access::formation_projects_for_lawyer(db, Some(owner), actor.role, brand)
            .await
            .map_err(unavailable)?
            .into_iter()
            .find(|(p, _)| p.id == id)
            .ok_or_else(|| ToolError::NotFound("Project".into()))?;
    let notation_id = match selected {
        None => notation_session::open_client_formation(
            db,
            state.questionnaire_runtime.as_ref(),
            storage,
            &project,
            respondent,
        )
        .await
        .map_err(unavailable)?,
        Some(id) => {
            let notation = store::notations::find_by_id(db, id)
                .await
                .map_err(unavailable)?
                .filter(|n| {
                    n.project_id == project.id && n.person_id == respondent && n.state == "BEGIN"
                })
                .ok_or_else(|| ToolError::NotFound("formation".into()))?;
            let template = store::templates::find_by_id(db, notation.template_id)
                .await
                .map_err(unavailable)?;
            if template.is_none_or(|t| t.code != FORMATION) {
                return Err(ToolError::NotFound("formation".into()));
            }
            id
        }
    };
    Ok(personal_projects::Formation {
        id: notation_id,
        project_code: project.code,
        label: project.name,
    })
}

fn validate_answer(
    question: &notation_session::QuestionDescriptor,
    value: &str,
) -> Result<(), ToolError> {
    if value.trim().is_empty() {
        return Err(ToolError::InvalidArguments("An answer is required.".into()));
    }
    if !question.choices.is_empty() && !question.choices.iter().any(|c| c.value == value) {
        return Err(ToolError::InvalidArguments(
            "Choose one of the listed values.".into(),
        ));
    }
    if question.answer_type == "datetime"
        && chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_err()
        && chrono::DateTime::parse_from_rfc3339(value).is_err()
    {
        return Err(ToolError::InvalidArguments(
            "Supply the formation date as YYYY-MM-DD or an ISO timestamp.".into(),
        ));
    }
    if store::question_registry::answer_type_is_aggregate(&question.answer_type) {
        let rows =
            serde_json::from_str::<Vec<std::collections::BTreeMap<String, String>>>(value).ok();
        if !rows.is_some_and(|rows| {
            !rows.is_empty()
                && rows.iter().all(|r| {
                    r.get("name").is_some_and(|s| !s.trim().is_empty())
                        && r.keys().all(|k| {
                            store::question_registry::PERSON_ROW_PARTS.contains(&k.as_str())
                        })
                })
        }) {
            return Err(ToolError::InvalidArguments("Supply a JSON array of people, each with a name and optional title, address, phone or email fields.".into()));
        }
    }
    Ok(())
}

fn payload(value: &Value) -> Value {
    json!({"content":[{"type":"text","text":value.to_string()}],"structuredContent":value})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_mark_only_resume_as_read_only_and_close_their_schemas() {
        let [start, step, answer] = descriptors();
        assert_eq!(start["name"], START);
        assert_eq!(step["name"], STEP);
        assert_eq!(answer["name"], ANSWER);
        assert_eq!(step["annotations"]["readOnlyHint"], true);
        assert_eq!(start["annotations"]["readOnlyHint"], false);
        assert_eq!(answer["annotations"]["readOnlyHint"], false);
        for descriptor in [&start, &step, &answer] {
            assert_eq!(descriptor["inputSchema"]["additionalProperties"], false);
            assert_eq!(descriptor["annotations"]["destructiveHint"], false);
        }
        assert_eq!(
            answer["inputSchema"]["required"],
            json!(["notation_id", "question_code", "value"])
        );
    }

    #[test]
    fn start_accepts_no_arguments_or_a_project() {
        let empty = formation_arguments(START, &Value::Null).expect("no arguments");
        assert!(empty.requested.is_none() && empty.selected.is_none() && empty.answer.is_none());
        let project = Uuid::now_v7();
        let chosen =
            formation_arguments(START, &json!({"project_id": project})).expect("a project");
        assert_eq!(chosen.requested, Some(project));
        assert!(matches!(
            formation_arguments(START, &json!({"project": project})),
            Err(ToolError::InvalidArguments(_))
        ));
    }

    #[test]
    fn resume_and_answer_select_the_named_draft() {
        let notation = Uuid::now_v7();
        let resumed = formation_arguments(STEP, &json!({"notation_id": notation})).unwrap();
        assert_eq!(resumed.selected, Some(notation));
        assert!(resumed.requested.is_none() && resumed.answer.is_none());
        let answered = formation_arguments(
            ANSWER,
            &json!({"notation_id": notation, "question_code": "company_name", "value": "Sample Works LLC"}),
        )
        .unwrap();
        assert_eq!(answered.selected, Some(notation));
        let answer = answered.answer.expect("the answer travels with the call");
        assert_eq!(answer.question_code, "company_name");
        assert_eq!(answer.value, "Sample Works LLC");
        assert!(matches!(
            formation_arguments(ANSWER, &json!({"notation_id": notation})),
            Err(ToolError::InvalidArguments(_))
        ));
        assert!(matches!(
            formation_arguments("delete_formation", &json!({})),
            Err(ToolError::Unknown(name)) if name == "delete_formation"
        ));
    }

    #[test]
    fn storage_failures_read_as_one_internal_message() {
        assert!(matches!(
            unavailable("connection reset"),
            ToolError::Internal(message) if message == "The formation could not be loaded or saved."
        ));
    }

    fn question(answer_type: &str, choices: &[&str]) -> notation_session::QuestionDescriptor {
        notation_session::QuestionDescriptor {
            id: Uuid::now_v7(),
            code: "sample".into(),
            prompt: "Sample?".into(),
            answer_type: answer_type.into(),
            choices: choices
                .iter()
                .map(|value| notation_session::QuestionChoice {
                    value: (*value).into(),
                    label: (*value).into(),
                })
                .collect(),
            help_text: None,
        }
    }

    #[test]
    fn answers_are_checked_against_the_question_before_they_are_saved() {
        let refusal = |question: &notation_session::QuestionDescriptor, value: &str| {
            validate_answer(question, value).unwrap_err().to_string()
        };
        let text = question("string", &[]);
        assert!(validate_answer(&text, "Sample Works LLC").is_ok());
        assert_eq!(
            refusal(&text, "  "),
            "invalid arguments: An answer is required."
        );
        let choice = question("custom_single_choice", &["member", "manager"]);
        assert!(validate_answer(&choice, "manager").is_ok());
        assert_eq!(
            refusal(&choice, "board"),
            "invalid arguments: Choose one of the listed values."
        );
        let date = question("datetime", &[]);
        assert!(validate_answer(&date, "2026-11-02").is_ok());
        assert!(validate_answer(&date, "2026-11-02T09:00:00Z").is_ok());
        assert!(refusal(&date, "next week").contains("Supply the formation date"));
        let people = question("people_list", &[]);
        assert!(validate_answer(&people, r#"[{"name":"Pat Example","title":"Manager"}]"#).is_ok());
        for value in [
            "Pat Example",
            "[]",
            r#"[{"name":" "}]"#,
            r#"[{"name":"Pat Example","shoe":"9"}]"#,
        ] {
            let refused = refusal(&people, value);
            assert!(refused.contains("Supply a JSON array of people"), "{value}");
        }
    }

    #[tokio::test]
    async fn a_person_who_is_not_admitted_cannot_start_a_formation() {
        store::test_support::with_postgres(async {
            let state = McpState::new(
                crate::test_fixtures::handle(),
                std::sync::Arc::new(workflows::InMemoryRuntime::new()),
            );
            let refused = call(&state, Uuid::now_v7(), None, START, &Value::Null).await;
            assert!(matches!(refused, Err(ToolError::Forbidden(message)) if message == "Contact Neon Law for access."));
        })
        .await;
    }

    async fn represent(matter: &crate::test_fixtures::FirmMatter, client: Uuid) {
        store::participation::add_participant(
            &matter.db,
            &store::participation::AddParticipantCommand {
                project_id: matter.project,
                person_id: client,
                dri: store::participation::DriRequest::Designate(store::projects::DriSide::Client),
                actor: store::participation::DriActor::System,
            },
        )
        .await
        .unwrap();
    }

    /// A `ChatGPT` connection is sent to the browser until the lawyer approves
    /// this Project there, and never drafts when that record cannot be read.
    async fn asks_for_approval_first(matter: &crate::test_fixtures::FirmMatter, state: &McpState) {
        let principal = crate::test_fixtures::chatgpt_principal();
        let selected = json!({"project_id": matter.project});
        let formation = || call(state, matter.lawyer, Some(&principal), START, &selected);
        let asked = formation().await.unwrap();
        assert_eq!(
            asked["structuredContent"]["status"],
            "project_approval_required"
        );
        let required = || {
            crate::tools::project_approval::required(
                state,
                Some(&principal),
                matter.lawyer,
                matter.project,
            )
        };
        store::test_support::hide_table(&matter.pg, "mcp_authorization_code").await;
        assert!(matches!(required().await, Err(ToolError::Internal(_))));
        store::test_support::restore_table(&matter.pg, "mcp_authorization_code").await;
        assert!(store::mcp_authorization_codes::approve_project(
            &matter.pg,
            principal.chatgpt_connection.as_ref().unwrap().id,
            matter.project,
            matter.lawyer,
            views::brand::brand_key().as_str(),
            1,
        )
        .await
        .unwrap());
        assert!(required().await.unwrap().is_none());
    }

    async fn admitted(matter: &crate::test_fixtures::FirmMatter) -> McpState {
        crate::test_fixtures::wear_published_brand(matter).await;
        McpState::new(
            matter.db.clone(),
            std::sync::Arc::new(workflows::InMemoryRuntime::new()),
        )
    }

    /// A lawyer drafts only on an open client Project they work on, and only
    /// that Project's own formation answers.
    #[tokio::test]
    async fn a_client_draft_is_found_only_on_the_lawyers_own_project() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let state = admitted(&m).await;
            let draft = async |owner, project, selected| {
                client_draft(&state, owner, project, selected)
                    .await
                    .err()
                    .unwrap()
                    .to_string()
            };
            let missing = |what: &str| ToolError::NotFound(what.into()).to_string();
            assert_eq!(
                draft(Uuid::now_v7(), m.project, None).await,
                missing("Person")
            );
            assert_eq!(
                draft(m.lawyer, m.project, None).await,
                missing("Project"),
                "a matter with no client DRI has no respondent"
            );

            let client = store::persons::create(
                &m.db,
                &store::persons::NewPerson::with_role(
                    "Sample Client",
                    crate::test_fixtures::email(),
                    store::persons::Role::Client,
                ),
            )
            .await
            .unwrap()
            .id;
            represent(&m, client).await;
            asks_for_approval_first(&m, &state).await;
            assert_eq!(
                draft(m.lawyer, m.project, Some(Uuid::now_v7())).await,
                missing("formation")
            );
            let other = store::templates::save_version(
                &m.db,
                None,
                "sample__other",
                store::templates::Version {
                    title: "Sample Other".into(),
                    respondent_type: "person".into(),
                    asset_id: None,
                    form_code: None,
                    kind: Some("onboarding".into()),
                    source_commit_sha: None,
                },
            )
            .await
            .unwrap()
            .into_model();
            let notation = store::notations::create(
                &m.db,
                &store::notations::NewNotation::new(other.id, client, m.project, "BEGIN"),
            )
            .await
            .unwrap();
            assert_eq!(
                draft(m.lawyer, m.project, Some(notation.id)).await,
                missing("formation"),
                "another Template's Notation is not a formation"
            );
        })
        .await;
    }

    /// Starting never guesses between two businesses: the caller is shown
    /// both drafts and names one.
    #[tokio::test]
    async fn starting_beside_two_drafts_asks_which_formation() {
        store::test_support::with_postgres(async {
            let db = crate::test_fixtures::handle();
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(store::test_support::MemoryStorage::default());
            let mut state = McpState::new(
                db.clone(),
                std::sync::Arc::new(workflows::InMemoryRuntime::new()),
            );
            state.storage = Some(storage.clone());
            let owner = store::persons::create(
                &db,
                &store::persons::NewPerson::new("Sample Client", crate::test_fixtures::email()),
            )
            .await
            .unwrap()
            .id;
            let start = async || call(&state, owner, None, START, &Value::Null).await;
            assert!(matches!(
                start().await,
                Err(ToolError::NotFound(what)) if what == "Nevada LLC Formation"
            ));

            store::seed::seed_canonical(&db, &storage).await.unwrap();
            let first = start().await.unwrap();
            let pg = db.postgres().await.unwrap();
            let brand = views::brand::brand_key().as_str();
            let drafts = async || {
                personal_projects::formations(&pg, owner, brand)
                    .await
                    .unwrap()
            };
            let seen = drafts().await[0].id;
            assert_eq!(first["structuredContent"]["notation_id"], json!(seen));
            let asked = &first["structuredContent"];
            let answer = json!({
                "notation_id": seen,
                "question_code": asked["question_code"],
                "value": acceptable(asked),
            });
            let next = call(&state, owner, None, ANSWER, &answer).await.unwrap();
            assert_eq!(next["structuredContent"]["position"], json!(2));
            let template = store::templates::resolve(&db, None, FORMATION)
                .await
                .unwrap()
                .unwrap();
            personal_projects::start_formation(
                &pg,
                owner,
                brand,
                template.id,
                json!({}),
                Some(seen),
            )
            .await
            .unwrap();
            let offered = start().await.unwrap();
            assert_eq!(offered["structuredContent"]["status"], "choose_formation");
            let choices = offered["structuredContent"]["formations"]
                .as_array()
                .unwrap()
                .clone();
            assert_eq!(choices.len(), 2);
            assert_eq!(drafts().await.len(), 2, "asking opens no third draft");
        })
        .await;
    }

    /// An answer the question accepts.
    fn acceptable(next: &Value) -> String {
        if let Some(choice) = next["choices"].get(0) {
            return choice["value"].as_str().unwrap().to_owned();
        }
        match next["answer_type"].as_str().unwrap() {
            "datetime" => "2027-01-04".into(),
            "people_list" => r#"[{"name":"Pat Example","title":"Manager"}]"#.into(),
            _ => "Sample Works LLC".into(),
        }
    }

    /// A lawyer drafts for the client Project they approved, one current
    /// question at a time, until the draft can be downloaded.
    #[tokio::test]
    async fn a_lawyer_walks_a_client_formation_to_its_draft() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(store::test_support::MemoryStorage::default());
            store::seed::seed_canonical(&m.db, &storage).await.unwrap();
            let mut state = admitted(&m).await;
            state.storage = Some(storage);
            let client = store::persons::create(
                &m.db,
                &store::persons::NewPerson::new("Sample Client", crate::test_fixtures::email()),
            )
            .await
            .unwrap()
            .id;
            represent(&m, client).await;
            let ask = async |permitted, name, mut arguments: Value| {
                arguments["project_id"] = json!(m.project);
                call(&state, m.lawyer, permitted, name, &arguments)
                    .await
                    .map(|answer| answer["structuredContent"].clone())
            };
            assert!(matches!(
                ask(None, START, json!({})).await,
                Err(ToolError::NotFound(_))
            ));
            let approved = Principal {
                formation_project: Some(m.project),
                ..Principal::new("sample-lawyer@example.test")
            };
            let approved = Some(&approved);
            let mut current = ask(approved, START, json!({})).await.unwrap();
            let notation = current["notation_id"].clone();
            let outdated = ask(
                approved,
                ANSWER,
                json!({"notation_id": notation, "question_code": "stale", "value": "Sample"}),
            )
            .await;
            assert!(
                matches!(outdated, Err(ToolError::Conflict(_))),
                "{outdated:?}"
            );
            let mut answered = 0;
            while current["status"] != "draft" {
                assert_eq!(current["position"], json!(answered + 1), "{current}");
                current = ask(
                    approved,
                    ANSWER,
                    json!({"notation_id": notation, "question_code": current["question_code"],
                        "value": acceptable(&current)}),
                )
                .await
                .unwrap();
                answered += 1;
            }
            assert_eq!(current["answers"].as_object().unwrap().len(), answered);
            let draft = current["draft_pdf"].as_str().unwrap();
            let id = notation.as_str().unwrap();
            assert!(
                draft.ends_with(&format!("/app/lawyer/notations/{id}/formation-draft.pdf")),
                "{draft}"
            );
            let complete = ask(
                approved,
                ANSWER,
                json!({"notation_id": notation, "question_code": "stale", "value": "Sample"}),
            )
            .await;
            assert!(matches!(complete, Err(ToolError::Conflict(_))));
        })
        .await;
    }

    /// A draft removed after it was chosen is reported as missing.
    #[tokio::test]
    async fn a_draft_removed_by_another_writer_is_not_found() {
        store::test_support::with_postgres(async {
            let db = crate::test_fixtures::handle();
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(store::test_support::MemoryStorage::default());
            store::seed::seed_canonical(&db, &storage).await.unwrap();
            let owner = store::persons::create(
                &db,
                &store::persons::NewPerson::new("Sample Client", crate::test_fixtures::email()),
            )
            .await
            .unwrap()
            .id;
            let pg = db.postgres().await.unwrap();
            let missing = store::faulty_postgres::refused_after_interleaving(
                &pg,
                "FROM notation n WHERE id=$1",
                "BEGIN; SET LOCAL session_replication_role=replica; DELETE FROM notation; COMMIT",
                &mut |db, _| {
                    let runtime = std::sync::Arc::new(workflows::InMemoryRuntime::new());
                    let mut state = McpState::new(db, runtime);
                    state.storage = Some(storage.clone());
                    Box::pin(async move {
                        let started = call(&state, owner, None, START, &Value::Null).await;
                        matches!(started, Err(ToolError::NotFound(what)) if what == "formation")
                    })
                },
            )
            .await;
            assert!(missing);
        })
        .await;
    }
}
