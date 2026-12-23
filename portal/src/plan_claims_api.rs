use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use store::{
    firm_capability::FirmCapability,
    plan_claims::{self, Change, ClaimError},
};
use uuid::Uuid;

use super::{legal_plans_api, participates_as_firm, ApiError, ApiState, LawyerSession};

pub(super) async fn scope(
    state: &ApiState,
    lawyer: &LawyerSession,
    project: Uuid,
) -> Result<(store::projects::Project, Uuid), ApiError> {
    if !participates_as_firm(state, lawyer, project).await {
        return Err(ApiError::NotFound);
    }
    legal_plans_api::firm_project(state, &lawyer.0, project).await
}

fn response<T: serde::Serialize>(result: Result<T, ClaimError>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => {
            let status = match error {
                ClaimError::Invalid(_) | ClaimError::AccruingHours(_) => {
                    StatusCode::UNPROCESSABLE_ENTITY
                }
                ClaimError::NotFound => StatusCode::NOT_FOUND,
                ClaimError::Duplicate => StatusCode::CONFLICT,
                ClaimError::Database(_) | ClaimError::Deadline(_) => {
                    StatusCode::INTERNAL_SERVER_ERROR
                }
            };
            (
                status,
                Json(serde_json::json!({"error": error.to_string()})),
            )
                .into_response()
        }
    }
}

pub(super) async fn list(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(project): Path<Uuid>,
) -> Result<Response, ApiError> {
    let (_, firm) = scope(&state, &lawyer, project).await?;
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    Ok(response(plan_claims::list(&pg, project, firm).await))
}

pub(super) async fn record(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(project): Path<Uuid>,
    Json(change): Json<Change>,
) -> Result<Response, ApiError> {
    let (matter, firm) = scope(&state, &lawyer, project).await?;
    let timezone = store::projects::calendar_timezone(&state.application_store, &matter)
        .await
        .map_err(|_| ApiError::Db("read the Project calendar timezone".to_owned()))?;
    let actor = lawyer.0.person_id.ok_or(ApiError::Forbidden)?;
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    Ok(response(
        plan_claims::record(&pg, project, firm, actor, timezone, change).await,
    ))
}

#[derive(Debug, Deserialize)]
pub(super) struct WorklistQuery {
    #[serde(default)]
    totals_only: bool,
}

/// The Firm's Projects the caller may see, for a caller with directory access.
async fn visible_firm_projects(
    state: &ApiState,
    session: &crate::SessionData,
    firm: Uuid,
) -> Result<Vec<Uuid>, ApiError> {
    legal_plans_api::authorize(state, session, firm, FirmCapability::ViewDirectory).await?;
    let projects = store::access::visible_projects_as_lawyer(
        &state.application_store,
        session.person_id,
        session.role,
    )
    .await
    .map_err(ApiError::Db)?;
    Ok(projects
        .into_iter()
        .filter(|project| project.firm_id == Some(firm))
        .map(|project| project.id)
        .collect())
}

pub(super) async fn worklist(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
    Query(query): Query<WorklistQuery>,
) -> Result<Response, ApiError> {
    let projects = if query.totals_only {
        legal_plans_api::authorize(&state, &session, firm, FirmCapability::ViewPlanMetrics).await?;
        None
    } else {
        Some(visible_firm_projects(&state, &session, firm).await?)
    };
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    Ok(response(
        plan_claims::worklist(&pg, firm, projects.as_deref()).await,
    ))
}

/// Plan-billable work, member-billable work, and expenses for every plan
/// matter the caller may see, claimed or not.
pub(super) async fn billable(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
) -> Result<Response, ApiError> {
    let projects = visible_firm_projects(&state, &session, firm).await?;
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    Ok(response(
        store::plan_billable::read(&pg, firm, &projects).await,
    ))
}

pub(super) async fn practice_economics(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(firm): Path<Uuid>,
) -> Result<Response, ApiError> {
    legal_plans_api::authorize(&state, &session, firm, FirmCapability::ViewPlanMetrics).await?;
    let through = chrono::Utc::now().date_naive();
    let from = through
        .checked_sub_months(chrono::Months::new(12))
        .and_then(|date| date.succ_opt())
        .ok_or_else(|| ApiError::Db("practice reporting window unavailable".to_owned()))?;
    let Ok(pg) = state.application_store.postgres().await else {
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    Ok(
        match store::practice_economics::read(&pg, firm, from, through).await {
            Ok(report) => Json(report).into_response(),
            Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        },
    )
}

#[cfg(test)]
#[path = "plan_claims_api/tests.rs"]
mod tests;

fn dollars(cents: Option<i64>) -> String {
    cents.map_or_else(
        || "Not verified".to_owned(),
        |cents| format!("${}.{:02}", cents / 100, (cents % 100).abs()),
    )
}

#[allow(clippy::too_many_lines)] // One row per printed field of the three pages.
fn packet_params(packet: &store::claim_packets::ClaimPacket) -> pdf::ClaimPacketParams {
    use pdf::{PacketInvoice, PacketPage};
    use store::legal_plans::ClaimProof;
    let optional = |value: &Option<String>| value.clone().unwrap_or_else(|| "Not recorded".into());
    let dates = if packet.first_service_on == packet.last_service_on {
        packet.first_service_on.to_string()
    } else {
        format!("{} to {}", packet.first_service_on, packet.last_service_on)
    };
    let mut lead = Vec::new();
    if let Some(file_with) = &packet.file_with {
        lead.push(format!("File with: {file_with}"));
    }
    if let Some(filer) = &packet.filer {
        lead.push(format!("Filed by: {filer}"));
    }
    if let Some(subject) = &packet.subject {
        lead.push(format!("Subject: {subject}"));
    }
    if let Some(invoice_to) = packet
        .filing
        .as_ref()
        .and_then(|filing| filing.invoice_to.as_ref())
    {
        lead.push(format!("Send the itemized invoice to: {invoice_to}"));
    }
    let proof_name = |proof: &ClaimProof| match proof {
        ClaimProof::EngagementLetter => "Signed engagement letter",
        ClaimProof::FiledDocument => "Filed document",
    };
    let mut proof_lead = packet
        .proofs
        .iter()
        .map(|proof| format!("{}: {}", proof_name(&proof.proof), proof.filename))
        .collect::<Vec<_>>();
    proof_lead.extend(
        packet
            .missing_proof
            .iter()
            .map(|proof| format!("{}: not filed on the Project", proof_name(proof))),
    );
    let billed_by = packet
        .billing_entity
        .clone()
        .unwrap_or_else(|| packet.firm_name.clone());
    pdf::ClaimPacketParams {
        claim_form: PacketPage {
            title: packet.form_title.clone(),
            lead,
            rows: vec![
                ("Plan".into(), packet.plan_name.clone()),
                ("Plan type".into(), optional(&packet.plan_type)),
                ("Plan Case Number".into(), packet.plan_case_number.clone()),
                ("Member ID".into(), optional(&packet.member_id)),
                ("Member".into(), optional(&packet.member_name)),
                ("Service".into(), packet.service.to_owned()),
                ("Benefit".into(), packet.benefit.clone()),
                ("Service dates".into(), dates.clone()),
                ("Attorney".into(), optional(&packet.responsible_lawyer)),
                ("Firm".into(), packet.firm_name.clone()),
                (
                    "Attorney minutes".into(),
                    packet
                        .attorney_minutes
                        .map_or_else(|| "Not recorded".into(), |minutes| minutes.to_string()),
                ),
                (
                    "Amount claimed".into(),
                    dollars(packet.claimed_cents.map(i64::from).or(packet.covered_cents)),
                ),
                ("Claim".into(), packet.claim_id.to_string()),
            ],
        },
        invoice: PacketInvoice {
            page: PacketPage {
                title: "Itemized invoice".into(),
                lead: Vec::new(),
                rows: vec![
                    ("Billed by".into(), billed_by),
                    (
                        "Matter".into(),
                        format!("{} ({})", packet.matter, packet.matter_code),
                    ),
                    ("Plan Case Number".into(), packet.plan_case_number.clone()),
                    ("Service dates".into(), dates),
                    (
                        "Fee terms".into(),
                        match (packet.rate_cents_per_hour, packet.fixed_fee_cents) {
                            (Some(rate), _) => {
                                format!("{} per hour", dollars(Some(i64::from(rate))))
                            }
                            (None, Some(fixed)) => {
                                format!("Fixed fee {}", dollars(Some(i64::from(fixed))))
                            }
                            (None, None) => "Not verified".into(),
                        },
                    ),
                ],
            },
            lines: packet
                .lines
                .iter()
                .map(|line| {
                    [
                        line.performed_on.to_string(),
                        line.timekeeper.clone(),
                        line.minutes.to_string(),
                        line.narrative.clone(),
                        line.amount_cents
                            .map_or_else(|| "Included".into(), |cents| dollars(Some(cents))),
                    ]
                })
                .collect(),
            totals: vec![
                ("Total fees".into(), dollars(packet.total_cents)),
                ("Covered by the plan".into(), dollars(packet.covered_cents)),
                ("Member share".into(), dollars(packet.member_share_cents)),
            ],
        },
        proof: PacketPage {
            title: "Proof".into(),
            lead: if proof_lead.is_empty() {
                vec!["The plan asks for no proof.".into()]
            } else {
                proof_lead
            },
            rows: Vec::new(),
        },
    }
}

fn packet_refusal(message: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(serde_json::json!({ "error": message })),
    )
        .into_response()
}

/// `POST .../legal-plan-claims/{claim_id}/packet` — render the claim form,
/// itemized invoice, and proof as one PDF, file it on the Project as an
/// internal document, and link it to the claim. Filing the same packet
/// again changes nothing.
pub(super) async fn packet(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path((project, claim)): Path<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    use base64::Engine as _;
    let (matter, firm) = scope(&state, &lawyer, project).await?;
    let actor = lawyer.0.person_id.ok_or(ApiError::Forbidden)?;
    let timezone = store::projects::calendar_timezone(&state.application_store, &matter)
        .await
        .map_err(|_| ApiError::Db("read the Project calendar timezone".to_owned()))?;
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    let data = match store::claim_packets::read(&pg, project, firm, claim).await {
        Ok(data) => data,
        Err(error) => return Ok(response::<()>(Err(error))),
    };
    if matches!(data.claim_stage, "approved" | "denied") {
        return Ok(packet_refusal("the claim is decided; no packet is needed"));
    }
    let mut proofs = Vec::with_capacity(data.proofs.len());
    for proof in &data.proofs {
        match state.storage.get(&proof.storage_key).await {
            Ok(object) => proofs.push(object.bytes),
            Err(error) => {
                tracing::warn!(%project, %claim, asset = %proof.asset_id, %error, "claim packet proof unreadable");
                return Ok(packet_refusal(
                    "a proof document's bytes are unavailable; repair it before filing the packet",
                ));
            }
        }
    }
    let params = packet_params(&data);
    let rendered =
        tokio::task::spawn_blocking(move || pdf::render_claim_packet(&params, &proofs)).await;
    let bytes = match rendered {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(error)) => {
            tracing::warn!(%project, %claim, %error, "claim packet render failed");
            return Ok(packet_refusal("the claim packet could not be rendered"));
        }
        Err(error) => return Err(ApiError::Db(error.to_string())),
    };
    let filename = format!(
        "{}_legal-plan-claim-{}.pdf",
        chrono::Utc::now().date_naive().format("%Y.%m.%d"),
        &claim.simple().to_string()[..8]
    );
    let description = format!("Legal Plan Claim packet for claim {claim}");
    let filed = store::documents::ingest_bytes_exactly_once(
        &state.application_store,
        &state.storage,
        &store::documents::IngestArgs {
            project_id: project,
            source: store::documents::source::GENERATED,
            filename: &filename,
            kind: "invoice",
            content_type: "application/pdf",
            description: Some(&description),
            visibility: store::documents::visibility::INTERNAL,
            secondary_storage_key: None,
        },
        &bytes,
    )
    .await
    .map_err(|error| ApiError::Db(error.to_string()))?;
    let claim_row = match plan_claims::record_packet(
        &pg,
        project,
        firm,
        actor,
        claim,
        (filed.asset_id, &filed.sha256_hex),
        timezone,
    )
    .await
    {
        Ok(claim_row) => claim_row,
        Err(error) => return Ok(response::<()>(Err(error))),
    };
    Ok(Json(serde_json::json!({
        "claim": claim_row,
        "asset_id": filed.asset_id,
        "filename": filename,
        "sha256": filed.sha256_hex,
        "file_with": data.file_with,
        "filer": data.filer,
        "subject": data.subject,
        "invoice_to": data.filing.as_ref().and_then(|filing| filing.invoice_to.clone()),
        "proofs": data.proofs,
        "missing_proof": data.missing_proof,
        "pdf_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
    }))
    .into_response())
}

#[derive(Debug, Deserialize)]
pub(super) struct ReviewQuery {
    citation: Option<String>,
    #[serde(default)]
    by_complaint: bool,
}

/// `GET .../legal-plan-claims/{claim_id}/review` — check a claim before the
/// lawyer submits it. Reads only.
pub(super) async fn review(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path((project, claim)): Path<(Uuid, Uuid)>,
    Query(query): Query<ReviewQuery>,
) -> Result<Response, ApiError> {
    let (_, firm) = scope(&state, &lawyer, project).await?;
    if query.by_complaint && query.citation.is_some() {
        return Ok(packet_refusal(
            "a case that proceeds by complaint has no citation number",
        ));
    }
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    let start = plan_claims::review::CaseStart {
        citation: query.citation.filter(|number| !number.trim().is_empty()),
        by_complaint: query.by_complaint,
    };
    Ok(response(
        plan_claims::review::review(&pg, project, firm, claim, start).await,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReceiptBody {
    provider_reference: String,
    filed_on: chrono::NaiveDate,
    filed_cents: Option<i32>,
    message_id: Option<String>,
    filename: String,
    content_type: String,
    content_base64: String,
}

/// A filed copy's JSON body: up to 15 MiB of evidence as base64.
pub(super) const MAX_FILED_COPY_REQUEST_BYTES: usize = 21 * 1024 * 1024;

/// The confirmation formats a lawyer saves: a PDF, a screenshot, or the email.
const RECEIPT_TYPES: [&str; 5] = [
    "application/pdf",
    "image/png",
    "image/jpeg",
    "message/rfc822",
    "text/html",
];

/// `POST .../legal-plan-claims/{claim_id}/receipt` — file the provider's
/// original submission confirmation as an internal Project document, record
/// or match the submission, and link the receipt to the claim. A retry with
/// the same provider reference or message returns the earlier filing.
pub(super) async fn receipt(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path((project, claim)): Path<(Uuid, Uuid)>,
    Json(body): Json<ReceiptBody>,
) -> Result<Response, ApiError> {
    use base64::Engine as _;
    let (matter, firm) = scope(&state, &lawyer, project).await?;
    let actor = lawyer.0.person_id.ok_or(ApiError::Forbidden)?;
    let timezone = store::projects::calendar_timezone(&state.application_store, &matter)
        .await
        .map_err(|_| ApiError::Db("read the Project calendar timezone".to_owned()))?;
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    let receipt = plan_claims::receipt::Receipt {
        provider_reference: body.provider_reference,
        filed_on: body.filed_on,
        filed_cents: body.filed_cents,
        message_id: body.message_id.filter(|id| !id.trim().is_empty()),
    };
    match plan_claims::receipt::existing(&pg, project, firm, claim, &receipt).await {
        Ok(Some(asset)) => {
            return Ok(response(
                plan_claims::receipt::read_back(&pg, project, firm, claim, asset).await,
            ))
        }
        Ok(None) => {}
        Err(error) => return Ok(response::<()>(Err(error))),
    }
    if let Err(error) = plan_claims::receipt::check(&pg, project, firm, claim, &receipt).await {
        return Ok(response::<()>(Err(error)));
    }
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&body.content_base64) else {
        return Ok(packet_refusal("the confirmation is not valid base64"));
    };
    let filename = body.filename.trim();
    if bytes.is_empty()
        || filename.is_empty()
        || filename.contains(['/', '\\'])
        || !RECEIPT_TYPES.contains(&body.content_type.as_str())
    {
        return Ok(packet_refusal(
            "attach the original confirmation as a PDF, image, saved email, or saved page",
        ));
    }
    let description = format!(
        "Legal Plan Claim submission confirmation {} for claim {claim}",
        receipt.provider_reference.trim()
    );
    let filed = store::documents::ingest_bytes_exactly_once(
        &state.application_store,
        &state.storage,
        &store::documents::IngestArgs {
            project_id: project,
            source: store::documents::source::UPLOAD,
            filename,
            kind: "invoice",
            content_type: &body.content_type,
            description: Some(&description),
            visibility: store::documents::visibility::INTERNAL,
            secondary_storage_key: None,
        },
        &bytes,
    )
    .await
    .map_err(|error| ApiError::Db(error.to_string()))?;
    Ok(response(
        plan_claims::receipt::file(
            &pg,
            project,
            firm,
            actor,
            timezone,
            claim,
            receipt,
            (filed.asset_id, &filed.sha256_hex),
        )
        .await,
    ))
}

/// One payment notice as the agent read it, and its Explanation of Payment.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PaymentNotice {
    notice: plan_claims::remittance::Remittance,
    /// Required to write a payment whose lines are all on one Project.
    explanation: Option<FiledFile>,
    /// For a payment that spans Projects: each Project's own extract of the
    /// Explanation of Payment, by Project code. The original names other
    /// matters and is never filed whole on any one of them.
    #[serde(default)]
    project_explanations: std::collections::BTreeMap<String, FiledFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PaymentsBody {
    payments: Vec<PaymentNotice>,
    /// Record the matched payments. Without it, the request writes nothing.
    #[serde(default)]
    write: bool,
}

/// The formats an Explanation of Payment arrives in.
const EXPLANATION_TYPES: [&str; 4] = [
    "application/pdf",
    "image/png",
    "image/jpeg",
    "message/rfc822",
];

/// `POST /app/api/firms/{id}/legal-plan-payments` — match each payment
/// notice's paid lines to the Firm's claims by claim number and check the
/// deposit (LAW-756). With `write`, file the Explanation of Payment on each
/// Project with a line to record and record one payment per claim, or tie
/// the payment number to a payment entered by hand (LAW-757). A rerun
/// records only what is still missing.
pub(super) async fn match_payments(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(firm): Path<Uuid>,
    Json(body): Json<PaymentsBody>,
) -> Result<Response, ApiError> {
    legal_plans_api::authorize(&state, &lawyer.0, firm, FirmCapability::ViewDirectory).await?;
    let actor = lawyer.0.person_id.ok_or(ApiError::Forbidden)?;
    let projects: Vec<Uuid> = store::access::visible_projects_as_lawyer(
        &state.application_store,
        lawyer.0.person_id,
        lawyer.0.role,
    )
    .await
    .map_err(ApiError::Db)?
    .into_iter()
    .filter(|project| project.firm_id == Some(firm))
    .map(|project| project.id)
    .collect();
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    let mut matched = Vec::new();
    for payment in body.payments {
        let mut matching =
            match plan_claims::remittance::plan(&pg, firm, &projects, &payment.notice).await {
                Ok(matching) => matching,
                Err(error) => return Ok(response::<()>(Err(error))),
            };
        let to_write = matching.projects_to_write();
        if body.write && matching.writable() && !to_write.is_empty() {
            let description = format!(
                "Legal Plan payment {} Explanation of Payment",
                matching.payment_number
            );
            let one_project = matching.projects().len() == 1;
            for project in to_write {
                let (matter, _) = scope(&state, &lawyer, project).await?;
                let file = if one_project {
                    payment.explanation.as_ref()
                } else {
                    payment.project_explanations.get(&matter.code)
                };
                let Some((explanation, bytes)) =
                    file.and_then(|file| Some((file, file.decode(&EXPLANATION_TYPES)?)))
                else {
                    return Ok(packet_refusal(if one_project {
                        "attach the Explanation of Payment as a PDF, image, or saved email"
                    } else {
                        "a payment that spans Projects needs each Project's own Explanation of Payment extract"
                    }));
                };
                let timezone =
                    store::projects::calendar_timezone(&state.application_store, &matter)
                        .await
                        .map_err(|_| {
                            ApiError::Db("read the Project calendar timezone".to_owned())
                        })?;
                let filed = store::documents::ingest_bytes_exactly_once(
                    &state.application_store,
                    &state.storage,
                    &store::documents::IngestArgs {
                        project_id: project,
                        source: store::documents::source::UPLOAD,
                        filename: explanation.filename.trim(),
                        kind: "invoice",
                        content_type: &explanation.content_type,
                        description: Some(&description),
                        visibility: store::documents::visibility::INTERNAL,
                        secondary_storage_key: None,
                    },
                    &bytes,
                )
                .await
                .map_err(|error| ApiError::Db(error.to_string()))?;
                if let Err(error) = plan_claims::remittance::write(
                    &pg,
                    firm,
                    actor,
                    timezone,
                    project,
                    filed.asset_id,
                    &mut matching,
                )
                .await
                {
                    return Ok(response::<()>(Err(error)));
                }
            }
        }
        matched.push(matching);
    }
    let review = plan_claims::remittance::review(&matched);
    Ok(
        Json(serde_json::json!({ "written": body.write, "payments": matched, "review": review }))
            .into_response(),
    )
}

/// `GET .../legal-plan-disengagement` — the sent letter, delivery evidence,
/// claims, and closure status, each read on its own.
pub(super) async fn disengagement(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(project): Path<Uuid>,
) -> Result<Response, ApiError> {
    let (_, firm) = scope(&state, &lawyer, project).await?;
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    Ok(response(
        store::plan_disengagement::read(&pg, project, firm).await,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FiledFile {
    filename: String,
    content_type: String,
    content_base64: String,
}

impl FiledFile {
    fn decode(&self, allowed: &[&str]) -> Option<Vec<u8>> {
        use base64::Engine as _;
        let name = self.filename.trim();
        if name.is_empty()
            || name.contains(['/', '\\'])
            || !allowed.contains(&self.content_type.as_str())
        {
            return None;
        }
        base64::engine::general_purpose::STANDARD
            .decode(&self.content_base64)
            .ok()
            .filter(|bytes| !bytes.is_empty())
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DisengagementBody {
    sent_message_id: String,
    delivered_on: chrono::NaiveDate,
    letter: FiledFile,
    delivery: FiledFile,
}

/// `POST .../legal-plan-disengagement` — file the disengagement letter
/// exactly as sent and its delivery evidence. The lawyer's delivery date is
/// the confirmation. A retry with the same sent message files nothing new.
pub(super) async fn file_disengagement(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    Path(project): Path<Uuid>,
    Json(body): Json<DisengagementBody>,
) -> Result<Response, ApiError> {
    use store::plan_disengagement::{self as disengagement, METADATA_KEY};
    let (_, firm) = scope(&state, &lawyer, project).await?;
    let pg = match legal_plans_api::plan_store().await {
        Ok(pg) => pg,
        Err(unavailable) => return Ok(unavailable),
    };
    let message = body.sent_message_id.trim();
    if message.is_empty() || message.chars().any(char::is_control) || message.len() > 256 {
        return Ok(packet_refusal("enter the sent message's id"));
    }
    if body.delivered_on > chrono::Utc::now().date_naive() {
        return Ok(packet_refusal("the delivery date is in the future"));
    }
    let current = match disengagement::read(&pg, project, firm).await {
        Ok(current) => current,
        Err(error) => return Ok(response::<()>(Err(error))),
    };
    if let Some(filed) = current.sent_message_id.as_deref() {
        if current.delivered && filed == message {
            return Ok(Json(current).into_response());
        }
        if filed != message {
            return Ok((
                StatusCode::CONFLICT,
                Json(serde_json::json!({"error": "a different sent disengagement letter is already filed"})),
            )
                .into_response());
        }
    }
    let Some(letter) = body.letter.decode(&["application/pdf"]) else {
        return Ok(packet_refusal(
            "attach the sent letter as the PDF that was sent",
        ));
    };
    let Some(delivery) = body.delivery.decode(&RECEIPT_TYPES) else {
        return Ok(packet_refusal(
            "attach delivery evidence as a PDF, image, saved email, or saved page",
        ));
    };
    let files = [
        (
            &body.letter,
            letter,
            "offboarding",
            serde_json::json!({"role": disengagement::SENT_LETTER, "sent_message_id": message}),
            format!("Legal Plan disengagement letter as sent in message {message}"),
        ),
        (
            &body.delivery,
            delivery,
            "letter",
            serde_json::json!({
                "role": disengagement::DELIVERY_EVIDENCE, "sent_message_id": message,
                "delivered_on": body.delivered_on,
            }),
            format!("Delivery evidence for the disengagement letter in message {message}"),
        ),
    ];
    for (file, bytes, kind, block, description) in files {
        store::documents::ingest_bytes_exactly_once_as(
            &state.application_store,
            &state.storage,
            &store::documents::IngestArgs {
                project_id: project,
                source: store::documents::source::UPLOAD,
                filename: file.filename.trim(),
                kind,
                content_type: &file.content_type,
                description: Some(&description),
                visibility: store::documents::visibility::INTERNAL,
                secondary_storage_key: None,
            },
            &store::documents::DocumentIdentity {
                metadata: Some(serde_json::json!({ METADATA_KEY: block })),
                ..store::documents::DocumentIdentity::default()
            },
            &bytes,
        )
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    }
    Ok(response(disengagement::read(&pg, project, firm).await))
}
