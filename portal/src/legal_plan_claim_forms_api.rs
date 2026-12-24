//! Firm-scoped registration and pinned readback of blank Legal Plan Claim Forms.
use std::collections::BTreeSet;

use axum::{
    extract::{Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine as _;
use pdf::acroform::{field_descriptions, FieldKind};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use store::{firm_capability::FirmCapability, legal_plan_claim_forms as forms};
use uuid::Uuid;

use super::{legal_plans_api, ApiError, ApiState, LawyerSession};

const MAX_BLANK_BYTES: usize = 1_048_576;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum MappingKind {
    Text,
    Button,
    Choice,
}

impl From<&MappingKind> for FieldKind {
    fn from(kind: &MappingKind) -> Self {
        match kind {
            MappingKind::Text => Self::Text,
            MappingKind::Button => Self::Button,
            MappingKind::Choice => Self::Choice,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Mapping {
    pub(super) source: String,
    pub(super) field: String,
    pub(super) kind: MappingKind,
    #[serde(default)]
    pub(super) values: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registration {
    provider_version: String,
    pdf_base64: String,
    fields: Vec<Mapping>,
}

fn validate_fields(pdf: &[u8], mapping: &[Mapping]) -> Result<(), &'static str> {
    if mapping.is_empty() || mapping.len() > 200 {
        return Err("field_mapping");
    }
    let catalog = field_descriptions(pdf).map_err(|_| "blank_pdf")?;
    let mut seen = BTreeSet::new();
    for binding in mapping {
        if binding.source.trim().is_empty()
            || binding.source.len() > 120
            || binding.source.chars().any(char::is_control)
            || !seen.insert(&binding.field)
        {
            return Err("field_mapping");
        }
        let field = catalog.get(&binding.field).ok_or("field_name")?;
        if field.kind != FieldKind::from(&binding.kind) {
            return Err("field_type");
        }
        let valid = match field.kind {
            FieldKind::Text => binding.values.is_empty(),
            FieldKind::Button | FieldKind::Choice => {
                !binding.values.is_empty()
                    && binding
                        .values
                        .iter()
                        .all(|value| field.values.contains(value))
            }
        };
        if !valid {
            return Err("field_selection");
        }
    }
    Ok(())
}

fn invalid(field: &'static str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(serde_json::json!({ "error": "claim_form_invalid", "field": field })),
    )
        .into_response()
}

fn error(error: &forms::Error) -> Response {
    let (status, code) = match error {
        forms::Error::NotFound => (StatusCode::NOT_FOUND, "claim_form_not_found"),
        forms::Error::Conflict => (StatusCode::CONFLICT, "claim_form_version_conflict"),
        forms::Error::Database(_) => (StatusCode::INTERNAL_SERVER_ERROR, "claim_form_unavailable"),
    };
    (status, Json(serde_json::json!({ "error": code }))).into_response()
}

async fn authorize(
    state: &ApiState,
    session: &crate::SessionData,
    firm: Uuid,
    capability: FirmCapability,
) -> Result<(), ApiError> {
    if session.scope.is_some() {
        return Err(ApiError::NotFound);
    }
    legal_plans_api::authorize(state, session, firm, capability).await
}

pub(super) async fn create(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((firm, plan)): Path<(Uuid, Uuid)>,
    Json(input): Json<Registration>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm, FirmCapability::ManageLegalPlans).await?;
    let provider_version = input.provider_version.trim();
    if provider_version.is_empty()
        || provider_version.len() > 120
        || provider_version.chars().any(char::is_control)
    {
        return Ok(invalid("provider_version"));
    }
    let bytes = match base64::engine::general_purpose::STANDARD.decode(input.pdf_base64) {
        Ok(bytes) if !bytes.is_empty() && bytes.len() <= MAX_BLANK_BYTES => bytes,
        _ => return Ok(invalid("blank_pdf")),
    };
    let checked = tokio::task::spawn_blocking(move || {
        validate_fields(&bytes, &input.fields)?;
        let fields = serde_json::to_value(input.fields).map_err(|_| "field_mapping")?;
        Ok::<_, &'static str>((bytes, fields))
    })
    .await;
    // A blank whose check stopped is one that could not be read.
    let bytes = match checked.unwrap_or(Err("blank_pdf")) {
        Ok(validated) => validated,
        Err(field) => return Ok(invalid(field)),
    };
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    let digest = hex::encode(Sha256::digest(&bytes.0));
    let blank = forms::ApprovedBlank {
        provider_version,
        sha256: &digest,
        pdf: &bytes.0,
        field_mapping: &bytes.1,
    };
    Ok(match forms::register(&pg, firm, plan, &blank).await {
        Ok((row, created)) => (
            if created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            },
            Json(row),
        )
            .into_response(),
        Err(failure) => error(&failure),
    })
}

pub(super) async fn list(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((firm, plan)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm, FirmCapability::ViewDirectory).await?;
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    Ok(match forms::list(&pg, firm, plan).await {
        Ok(rows) => Json(rows).into_response(),
        Err(failure) => error(&failure),
    })
}

pub(super) async fn download(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((firm, plan, version)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, firm, FirmCapability::ViewDirectory).await?;
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    Ok(match forms::blank(&pg, firm, plan, version).await {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, "application/pdf"),
                (header::CONTENT_DISPOSITION, "attachment"),
                (header::CACHE_CONTROL, "private, no-store"),
            ],
            bytes,
        )
            .into_response(),
        Err(failure) => error(&failure),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_scoped_session_never_reaches_a_claim_form() {
        let state = crate::expense_forms::tests::api_state(
            store::application_store::ApplicationStore::uninitialized(),
        )
        .await;
        let mut scoped = crate::SessionData::fresh("synthetic-ci", store::persons::Role::Lawyer);
        scoped.scope = Some(crate::session::SessionScope::Document(
            crate::session::DocumentScope {
                project_id: Uuid::new_v4(),
                project_code: "synthetic".into(),
            },
        ));
        let refused = authorize(
            &state,
            &scoped,
            Uuid::new_v4(),
            FirmCapability::ManageLegalPlans,
        )
        .await;
        assert!(matches!(refused, Err(ApiError::NotFound)));
    }

    #[test]
    fn a_blank_source_or_a_field_bound_twice_is_refused() {
        let blank = pdf::acroform::blank_acroform_with(&[pdf::acroform::FieldSpec::Text {
            name: "member".into(),
        }]);
        let check = |rows: serde_json::Value| {
            let mapping: Vec<Mapping> = serde_json::from_value(rows).unwrap();
            validate_fields(&blank, &mapping)
        };
        let member = serde_json::json!({"source":"member_name","field":"member","kind":"text"});
        assert_eq!(check(serde_json::json!([member])), Ok(()));
        assert_eq!(
            check(serde_json::json!([member, member])),
            Err("field_mapping")
        );
        let unnamed = serde_json::json!({"source":" ","field":"member","kind":"text"});
        assert_eq!(check(serde_json::json!([unnamed])), Err("field_mapping"));
        for (field, kind, values, refusal) in [
            ("absent", "text", serde_json::json!([]), "field_name"),
            ("member", "button", serde_json::json!(["Yes"]), "field_type"),
            (
                "member",
                "text",
                serde_json::json!(["Yes"]),
                "field_selection",
            ),
        ] {
            let row = serde_json::json!({
                "source": "member_name", "field": field, "kind": kind, "values": values,
            });
            assert_eq!(check(serde_json::json!([row])), Err(refusal));
        }
    }

    #[test]
    fn a_choice_field_is_bound_only_to_a_value_it_offers() {
        let blank = pdf::acroform::blank_acroform_with(&[pdf::acroform::FieldSpec::Radio {
            name: "service".into(),
            options: vec!["Consultation".into()],
        }]);
        for (value, outcome) in [
            ("Consultation", Ok(())),
            ("Representation", Err("field_selection")),
        ] {
            let mapping = Mapping {
                source: "consultation".into(),
                field: "service".into(),
                kind: MappingKind::Button,
                values: vec![value.into()],
            };
            assert_eq!(validate_fields(&blank, &[mapping]), outcome);
        }
    }

    #[test]
    fn each_store_refusal_has_its_own_status_and_code() {
        for (refusal, status) in [
            (forms::Error::NotFound, StatusCode::NOT_FOUND),
            (forms::Error::Conflict, StatusCode::CONFLICT),
            (
                forms::Error::Database(sqlx::Error::RowNotFound),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ] {
            assert_eq!(error(&refusal).status(), status);
        }
        assert_eq!(
            invalid("field_name").status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }

    #[test]
    fn a_mapping_needs_bindings_and_a_readable_blank() {
        assert_eq!(validate_fields(b"%PDF-1.7", &[]), Err("field_mapping"));
        let binding = Mapping {
            source: "member.name".into(),
            field: "Member Name".into(),
            kind: MappingKind::Text,
            values: Vec::new(),
        };
        assert_eq!(
            validate_fields(b"not a pdf", std::slice::from_ref(&binding)),
            Err("blank_pdf")
        );
        for kind in [MappingKind::Text, MappingKind::Button, MappingKind::Choice] {
            let expected = match kind {
                MappingKind::Text => FieldKind::Text,
                MappingKind::Button => FieldKind::Button,
                MappingKind::Choice => FieldKind::Choice,
            };
            assert_eq!(FieldKind::from(&kind), expected);
        }
    }

    /// A claim form needs a named version and a readable blank PDF, and an
    /// unreadable form table is an error rather than an empty list.
    #[tokio::test]
    async fn an_unnamed_or_empty_form_is_refused_and_an_unreadable_table_is_an_error() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "claim-forms").await;
            let state = crate::expense_forms::tests::api_state(db).await;
            let mut session = crate::SessionData::fresh("synthetic", store::persons::Role::Admin);
            session.person_id = Some(admin);
            let plan = Uuid::now_v7();
            for (version, pdf) in [
                (" ", "JVBERg=="),
                ("2026", ""),
                ("2026", "not base64"),
                ("2026", "JVBERg=="),
            ] {
                let input = serde_json::from_value(serde_json::json!({
                    "provider_version": version, "pdf_base64": pdf, "fields": [],
                }))
                .unwrap();
                let refused = create(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    Path((firm, plan)),
                    Json(input),
                )
                .await
                .unwrap();
                assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
            }
            let mut scoped = session.clone();
            scoped.scope = Some(crate::session::SessionScope::Document(
                crate::session::DocumentScope {
                    project_id: Uuid::now_v7(),
                    project_code: "synthetic".into(),
                },
            ));
            let hidden = list(
                State(state.clone()),
                LawyerSession(scoped),
                Path((firm, plan)),
            )
            .await;
            assert!(matches!(hidden, Err(ApiError::NotFound)));
            let away = Box::pin(async {
                let listed = list(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    Path((firm, plan)),
                );
                let downloaded = download(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    Path((firm, plan, Uuid::now_v7())),
                );
                let answers = [listed.await, downloaded.await];
                answers
                    .iter()
                    .all(|answer| matches!(answer, Err(ApiError::Db(_))))
            });
            assert!(
                store::faulty_postgres::refused_while_unavailable(&pg, away).await,
                "without the database nobody can be authorized"
            );
            // The database goes away once the caller is authorized.
            for reads_file in [false, true] {
                let answers = store::faulty_postgres::answers_as_the_pool_closes(&pg, &|| {
                    Box::pin(async {
                        let caller = LawyerSession(session.clone());
                        let answer = if reads_file {
                            let file = Path((firm, plan, Uuid::now_v7()));
                            download(State(state.clone()), caller, file).await
                        } else {
                            list(State(state.clone()), caller, Path((firm, plan))).await
                        };
                        answer
                            .is_ok_and(|answer| answer.status() == StatusCode::SERVICE_UNAVAILABLE)
                    })
                })
                .await;
                assert!(answers.contains(&true));
            }
            store::test_support::hide_table(&pg, "legal_plan").await;
            let listed = list(
                State(state.clone()),
                LawyerSession(session.clone()),
                Path((firm, plan)),
            )
            .await
            .unwrap();
            let downloaded = download(
                State(state),
                LawyerSession(session),
                Path((firm, plan, Uuid::now_v7())),
            )
            .await
            .unwrap();
            store::test_support::restore_table(&pg, "legal_plan").await;
            for unread in [listed, downloaded] {
                assert_eq!(unread.status(), StatusCode::INTERNAL_SERVER_ERROR);
            }
        })
        .await;
    }
}
