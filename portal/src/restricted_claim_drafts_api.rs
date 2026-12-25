//! Prepare an editable approved ARAG claim blank without exposing its bytes to tools.
use std::{collections::BTreeMap, sync::Arc};

use axum::{
    extract::{Extension, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::NaiveDate;
use serde::Deserialize;
use store::{
    claim_member_birth_date as birth_date,
    claim_packets::{self, ClaimPacket},
    legal_plan_claim_forms as forms,
    restricted_claim_drafts::{self as drafts, Draft, Request},
};
use uuid::Uuid;

use super::legal_plan_claim_forms_api::{Mapping, MappingKind};
use super::{
    claim_member_birth_date_api as birth_api, plan_claims_api, ApiError, ApiState, LawyerSession,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Prepare {
    form_id: Uuid,
    request_id: Uuid,
}

fn refusal(status: StatusCode, code: &'static str) -> Response {
    (status, Json(serde_json::json!({"error":code}))).into_response()
}

fn store_error(error: &birth_date::Error) -> Response {
    match error {
        birth_date::Error::NotFound => StatusCode::NOT_FOUND.into_response(),
        birth_date::Error::Invalid => refusal(StatusCode::CONFLICT, "draft_version_mismatch"),
        _ => refusal(StatusCode::SERVICE_UNAVAILABLE, "claim_draft_unavailable"),
    }
}

fn metadata(project: Uuid, claim: Uuid, draft: &Draft) -> Response {
    let id = draft.id;
    Json(serde_json::json!({
        "status":"draft",
        "draft_id": id,
        "form_id": draft.form_id,
        "missing_fields": draft.missing_fields,
        "review": format!("/app/api/projects/{project}/legal-plan-claims/{claim}/drafts/{id}")
    }))
    .into_response()
}

pub(super) async fn prepare(
    State(state): State<ApiState>,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    lawyer: LawyerSession,
    Path((project, claim)): Path<(Uuid, Uuid)>,
    Json(input): Json<Prepare>,
) -> Result<Response, ApiError> {
    let actor = birth_api::actor(&lawyer.0)?;
    let (_, firm) = plan_claims_api::scope(&state, &lawyer, project).await?;
    let Ok(db) = state.application_store.postgres().await else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    let request = Request {
        project,
        claim,
        form: input.form_id,
        request: input.request_id,
    };
    match drafts::existing(&db, actor, request).await {
        Ok(Some(draft)) => return Ok(metadata(project, claim, &draft)),
        Ok(None) => {}
        Err(error) => return Ok(store_error(&error)),
    }
    let (blank, mapping) = match forms::for_claim(&db, firm, project, claim, request.form).await {
        Ok(blank_and_mapping) => blank_and_mapping,
        Err(forms::Error::NotFound) => {
            return Ok(refusal(StatusCode::CONFLICT, "draft_version_mismatch"));
        }
        Err(_) => return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response()),
    };
    let packet = match claim_packets::read(&db, project, firm, claim).await {
        Ok(packet) if packet.service_kind == store::plan_claims::Service::AragAdviceOnly => packet,
        Ok(_) => {
            return Ok(refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "initial_consultation_required",
            ))
        }
        Err(store::plan_claims::ClaimError::NotFound) => return Err(ApiError::NotFound),
        Err(_) => return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response()),
    };
    let (member, date) = match birth_date::open(&db, kms.as_ref(), project, actor).await {
        Ok(result) => result,
        Err(error) => return Ok(store_error(&error)),
    };
    if packet.member_person_id != Some(member) {
        return Err(ApiError::NotFound);
    }
    let rendered = tokio::task::spawn_blocking(move || {
        let mapping: Vec<Mapping> =
            serde_json::from_value(mapping).map_err(|_| "claim_mapping_invalid")?;
        let (fields, missing) = mapped_fields(&mapping, &packet, date)?;
        let bytes =
            pdf::acroform::fill_acroform(&blank, &fields).map_err(|_| "claim_blank_invalid")?;
        Ok::<_, &'static str>((bytes, missing))
    })
    .await;
    let (pdf, missing) = match rendered_draft(rendered) {
        Ok(draft) => draft,
        Err(refused) => return Ok(refused),
    };
    Ok(
        match drafts::file(&db, kms.as_ref(), actor, request, member, &pdf, &missing).await {
            Ok(draft) => metadata(project, claim, &draft),
            Err(error) => store_error(&error),
        },
    )
}

type Filled = Result<(Vec<u8>, Vec<String>), &'static str>;

/// The filled form and the fields it lacks, or the refusal a failed or stopped render answers.
fn rendered_draft(
    rendered: Result<Filled, tokio::task::JoinError>,
) -> Result<(Vec<u8>, Vec<String>), Response> {
    rendered
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())?
        .map_err(|code| refusal(StatusCode::UNPROCESSABLE_ENTITY, code))
}

pub(super) async fn download(
    State(state): State<ApiState>,
    Extension(kms): Extension<Arc<dyn cloud::RuntimeKms>>,
    LawyerSession(session): LawyerSession,
    Path((project, claim, id)): Path<(Uuid, Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let actor = birth_api::browser_actor(&session, &headers)?;
    let Ok(db) = state.application_store.postgres().await else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    Ok(
        match drafts::download(&db, kms.as_ref(), actor, project, claim, id).await {
            Ok(pdf) => (
                [
                    (header::CONTENT_TYPE, "application/pdf"),
                    (
                        header::CONTENT_DISPOSITION,
                        "attachment; filename=claim-draft.pdf",
                    ),
                    (header::CACHE_CONTROL, "private, no-store"),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                ],
                pdf,
            )
                .into_response(),
            Err(error) => store_error(&error),
        },
    )
}

fn amount(cents: i64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

fn mapped_fields(
    mapping: &[Mapping],
    packet: &ClaimPacket,
    member_date: Option<NaiveDate>,
) -> Result<(BTreeMap<String, String>, Vec<String>), &'static str> {
    let mut fields = BTreeMap::new();
    let mut missing = Vec::new();
    let mut has_consultation = false;
    for row in mapping {
        let value = match row.source.as_str() {
            "signature" => continue,
            "consultation" => {
                if has_consultation
                    || !matches!(row.kind, MappingKind::Button)
                    || row.values.len() != 1
                {
                    return Err("claim_consultation_mapping_invalid");
                }
                has_consultation = true;
                row.values.first().cloned()
            }
            "member_name" => packet.member_name.clone(),
            "member_id" => packet.member_id.clone(),
            "date_of_birth" => member_date.map(|date| date.to_string()),
            "firm_name" => Some(packet.firm_name.clone()),
            "attorney_name" => packet.responsible_lawyer.clone(),
            "case_number" => Some(packet.plan_case_number.clone()),
            "benefit_code" => packet.plan_type.clone(),
            "first_service_date" => Some(packet.first_service_on.to_string()),
            "last_service_date" => Some(packet.last_service_on.to_string()),
            "attorney_minutes" => packet.attorney_minutes.map(|minutes| minutes.to_string()),
            "rate" => packet.rate_cents_per_hour.map(i64::from).map(amount),
            "claim_amount" => packet
                .claimed_cents
                .map(i64::from)
                .or(packet.covered_cents)
                .map(amount),
            _ => return Err("claim_mapping_invalid"),
        };
        match value {
            Some(value) if !value.trim().is_empty() => {
                fields.insert(row.field.clone(), value);
            }
            _ => missing.push(row.source.clone()),
        }
    }
    if !has_consultation {
        return Err("claim_consultation_mapping_invalid");
    }
    missing.sort_unstable();
    missing.dedup();
    Ok((fields, missing))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdf::acroform::{
        blank_acroform_with, read_field_value, read_widget_appearance_state, FieldSpec,
    };

    fn sample_packet() -> ClaimPacket {
        let day = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        ClaimPacket {
            claim_id: Uuid::new_v4(),
            claim_stage: "completed",
            plan_name: "ARAG".into(),
            form_title: "Synthetic consultation".into(),
            filing: None,
            file_with: None,
            filer: None,
            subject: None,
            firm_name: "Synthetic Firm".into(),
            billing_entity: None,
            matter: "Synthetic Matter".into(),
            matter_code: "sample-claim".into(),
            plan_case_number: "CASE-SYNTHETIC".into(),
            member_id: None,
            member_name: Some("Synthetic Member".into()),
            member_person_id: Some(Uuid::new_v4()),
            plan_type: None,
            responsible_lawyer: Some("Synthetic Lawyer".into()),
            service_kind: store::plan_claims::Service::AragAdviceOnly,
            service: "Advice only",
            benefit: "advice".into(),
            first_service_on: day,
            last_service_on: day,
            lines: Vec::new(),
            attorney_minutes: None,
            rate_cents_per_hour: None,
            fixed_fee_cents: None,
            total_cents: None,
            covered_cents: None,
            member_share_cents: None,
            claimed_cents: None,
            proofs: Vec::new(),
            missing_proof: Vec::new(),
        }
    }

    #[test]
    fn fills_the_consultation_radio_and_leaves_unsigned_fields_editable() {
        let mapping: Vec<Mapping> = serde_json::from_value(serde_json::json!([
            {"source":"consultation","field":"service","kind":"button","values":["Consultation"]},
            {"source":"member_name","field":"member","kind":"text"},
            {"source":"date_of_birth","field":"dob","kind":"text"},
            {"source":"signature","field":"signature","kind":"text"},
            {"source":"attorney_minutes","field":"minutes","kind":"text"}
        ]))
        .unwrap();
        let (fields, missing) = mapped_fields(&mapping, &sample_packet(), None).unwrap();
        assert_eq!(missing, ["attorney_minutes", "date_of_birth"]);
        let timed = ClaimPacket {
            attorney_minutes: Some(30),
            ..sample_packet()
        };
        let (timed, _) = mapped_fields(&mapping, &timed, None).unwrap();
        assert_eq!(timed["minutes"], "30");
        assert!(!fields.contains_key("signature"));
        let text = |name: &str| FieldSpec::Text { name: name.into() };
        let blank = blank_acroform_with(&[
            FieldSpec::Radio {
                name: "service".into(),
                options: vec!["Consultation".into(), "Representation".into()],
            },
            text("member"),
            text("dob"),
            text("signature"),
            text("minutes"),
        ]);
        let filled = pdf::acroform::fill_acroform(&blank, &fields).unwrap();
        assert_eq!(
            read_field_value(&filled, "member").as_deref(),
            Some("Synthetic Member")
        );
        assert_eq!(
            read_field_value(&filled, "service").as_deref(),
            Some("Consultation")
        );
        assert_eq!(
            read_widget_appearance_state(&filled, "service", Some(0)).as_deref(),
            Some("Consultation")
        );
        assert_eq!(
            read_widget_appearance_state(&filled, "service", Some(1)).as_deref(),
            Some("Off")
        );
        assert!(mapped_fields(&mapping[1..], &sample_packet(), None).is_err());
    }

    #[test]
    fn a_mapping_names_one_consultation_button_and_only_known_sources() {
        let fields = |rows: serde_json::Value| {
            let mapping: Vec<Mapping> = serde_json::from_value(rows).unwrap();
            mapped_fields(&mapping, &sample_packet(), None).map(|_| ())
        };
        let consultation = serde_json::json!(
            {"source":"consultation","field":"service","kind":"button","values":["Consultation"]}
        );
        assert_eq!(
            fields(serde_json::json!([consultation, consultation])),
            Err("claim_consultation_mapping_invalid")
        );
        let unknown = serde_json::json!({"source":"shoe_size","field":"size","kind":"text"});
        assert_eq!(
            fields(serde_json::json!([consultation, unknown])),
            Err("claim_mapping_invalid")
        );
    }

    #[tokio::test]
    async fn a_stopped_render_is_unavailable_and_a_failed_one_names_its_code() {
        let stopped = tokio::spawn(std::future::pending());
        stopped.abort();
        let stopped = rendered_draft(stopped.await).unwrap_err();
        assert_eq!(stopped.status(), StatusCode::SERVICE_UNAVAILABLE);
        let failed = rendered_draft(Ok(Err("claim_blank_invalid"))).unwrap_err();
        assert_eq!(failed.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn a_missing_member_is_not_found_and_an_unreachable_store_is_unavailable() {
        let missing = store_error(&birth_date::Error::NotFound);
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            store_error(&birth_date::Error::Invalid).status(),
            StatusCode::CONFLICT
        );

        let state = crate::expense_forms::tests::api_state(
            store::application_store::ApplicationStore::uninitialized(),
        )
        .await;
        let kms: Arc<dyn cloud::RuntimeKms> = Arc::new(cloud::NoRuntimeKms);
        let mut session =
            crate::SessionData::fresh("synthetic-lawyer", store::persons::Role::Lawyer);
        session.person_id = Some(Uuid::new_v4());
        let response = download(
            State(state),
            Extension(kms),
            LawyerSession(session),
            Path((Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4())),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
