//! Firm-authenticated completion intake and reconciliation.

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{DateTime, Duration, Utc};
use store::{
    docusign_completion::{self as journal, Outcome, Receipt},
    postgres::PostgresDb,
    projects::Project,
    signatures::{self, SignatureProvider::DocuSign, SignatureState},
};
use uuid::Uuid;

use crate::{
    esignature_webhook::ConnectPayload,
    signature::{DocuSignSignatureProvider, SignatureProvider},
    AppState,
};

pub(crate) async fn webhook(
    State(state): State<AppState>,
    Path(firm): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, StatusCode> {
    let signature = headers
        .get("x-docusign-signature-1")
        .and_then(|value| value.to_str().ok())
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let account = state
        .signature_provider
        .verify_firm_connect(&state.application_store, firm, signature, &body)
        .await
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let payload: ConnectPayload =
        serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    if payload.data.account_id != Some(account) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let envelope = payload
        .data
        .envelope_id
        .parse()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let db = PostgresDb::from_env()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if payload.is_completed() {
        journal::enqueue(&db, firm, account, &[envelope])
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    } else {
        if payload.reports_progress() {
            observe_progress(&state, firm, account, envelope)
                .await
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        }
        progress(&state, firm, payload, &body).await?;
    }
    journal::mark_connect_received(&db, firm, account)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(StatusCode::OK)
}

async fn observe_progress(
    state: &AppState,
    firm: Uuid,
    account: Uuid,
    id: Uuid,
) -> anyhow::Result<()> {
    let db = &state.application_store;
    let provider = state
        .signature_provider
        .for_firm(db, firm)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Firm connection unavailable"))?;
    anyhow::ensure!(
        provider.account_id() == account.to_string(),
        "Firm connection changed"
    );
    if !unique_account(
        db,
        state.signature_provider.as_ref(),
        firm,
        provider.account_id(),
    )
    .await?
    {
        return Ok(());
    }
    let started = Utc::now();
    let envelope = provider.read_external_envelope(id).await?;
    let project_id = if let Some(signature) =
        signatures::by_provider(db, DocuSign, &id.to_string()).await?
    {
        let notation = store::notations::find_by_id(db, signature.notation_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Missing Notation"))?;
        notation.project_id
    } else if let Some(binding) =
        store::project_envelopes::packet_binding(&PostgresDb::from_env().await?, firm, account, id)
            .await?
    {
        binding.project_id
    } else {
        let (fields, names) = provider.envelope_project_hints(id).await?;
        let Ok(project) = identify_project(db, firm, &envelope, &fields, &names).await? else {
            return Ok(());
        };
        project.id
    };
    let pg = PostgresDb::from_env().await?;
    store::project_envelopes::observe(&pg, firm, account, project_id, started, &envelope).await?;
    Ok(())
}

async fn progress(
    state: &AppState,
    firm: Uuid,
    payload: ConnectPayload,
    body: &[u8],
) -> Result<(), StatusCode> {
    let db = &state.application_store;
    let unavailable = |_| StatusCode::SERVICE_UNAVAILABLE;
    let Some(signature) = signatures::by_provider(db, DocuSign, &payload.data.envelope_id)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    else {
        return Ok(());
    };
    let notation = store::notations::find_by_id(db, signature.notation_id)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let belongs_to_firm = store::projects::find_by_id(db, notation.project_id)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .is_some_and(|project| project.firm_id == Some(firm));
    if !belongs_to_firm {
        return Err(StatusCode::UNAUTHORIZED);
    }
    crate::esignature_webhook::process_known(state, payload, body)
        .await
        .map(|_| ())
        .map_err(unavailable)
}

pub(crate) fn spawn(state: &AppState) {
    if !state.signature_provider.supports_firm_connect() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut poll_at = tokio::time::Instant::now();
        loop {
            interval.tick().await;
            let Ok(db) = PostgresDb::from_env().await else {
                tracing::error!("DocuSign completion worker cannot open PostgreSQL");
                continue;
            };
            if tokio::time::Instant::now() >= poll_at {
                let deadline = std::time::Duration::from_secs(60);
                if tokio::time::timeout(deadline, poll_accounts(&state, &db))
                    .await
                    .is_err()
                {
                    tracing::warn!("DocuSign completion polling exceeded its time limit");
                }
                poll_at = tokio::time::Instant::now() + std::time::Duration::from_secs(300);
            }
            if drain(&state, &db).await.is_err() {
                tracing::error!("DocuSign completion worker could not drain its journal");
            }
            if notify(&state, &db).await.is_err() {
                tracing::error!("DocuSign completion worker could not drain its notices");
            }
        }
    });
}

async fn poll_accounts(state: &AppState, db: &PostgresDb) {
    let Ok(firms) = store::firms::all(&state.application_store).await else {
        tracing::error!("DocuSign completion worker could not list Firms");
        return;
    };
    for firm in firms {
        let Ok(Some(provider)) = state
            .signature_provider
            .for_firm(&state.application_store, firm.id)
            .await
        else {
            continue;
        };
        if poll_account(db, firm.id, &provider).await.is_err() {
            tracing::warn!(firm_id = %firm.id, "DocuSign completion poll failed");
        }
        if let Some(channel) = provider.connect_ops_channel_id.as_deref() {
            if notify_connect_health(state, db, firm.id, &provider, channel)
                .await
                .is_err()
            {
                tracing::warn!(firm_id = %firm.id, "DocuSign Connect health or operations notice failed");
            }
        }
    }
}

async fn notify_connect_health(
    state: &AppState,
    db: &PostgresDb,
    firm: Uuid,
    provider: &DocuSignSignatureProvider,
    channel: &str,
) -> anyhow::Result<()> {
    let health = provider.connect_health(Utc::now()).await?;
    let message = match (health.active, health.recent_failures) {
        (Some(true), 0) if health.require_acknowledgement && health.logging_enabled => return Ok(()),
        (Some(true), 0) => "DocuSign Connect requires acknowledgement and logging for delivery monitoring.",
        (Some(true), _) => "DocuSign Connect reports delivery failures. Check the Connect failure log and reconcile missed completions.",
        _ => "DocuSign Connect is inactive or its configured subscription could not be found. Check the Firm's Connect settings.",
    };
    let account = provider.account_id().parse()?;
    let Some(claimed_at) = journal::claim_connect_notice(db, firm, account).await? else {
        return Ok(());
    };
    let delivered = async {
        let bot = workflows::firm_slack::firm_bot(
            &state.application_store,
            firm,
            state.runtime_kms.as_ref(),
            None,
        )
        .await?;
        workflows::SlackBot::post_message(&bot, channel, message).await?;
        anyhow::Ok(())
    }
    .await;
    if delivered.is_err() {
        journal::release_connect_notice(db, firm, account, claimed_at).await?;
    }
    delivered?;
    Ok(())
}

async fn poll_account(
    db: &PostgresDb,
    firm: Uuid,
    provider: &DocuSignSignatureProvider,
) -> anyhow::Result<()> {
    let account = provider.account_id().parse()?;
    let now = Utc::now();
    let cursor = journal::cursor(db, firm, account)
        .await?
        .unwrap_or(now - Duration::days(1));
    // Overlap the cutoff for completions the provider indexes late. A
    // missed poll resumes from the last slice whose IDs were journaled.
    let from = cursor - Duration::minutes(10);
    let through = (cursor + Duration::days(1)).min(now);
    queue_window(db, firm, provider, from, through).await?;
    journal::checkpoint(db, firm, account, through).await?;
    Ok(())
}

/// Journal a complete requested window before its caller returns or checkpoints it.
pub(crate) async fn queue_window(
    db: &PostgresDb,
    firm: Uuid,
    provider: &DocuSignSignatureProvider,
    from: DateTime<Utc>,
    through: DateTime<Utc>,
) -> anyhow::Result<(usize, u64)> {
    let account = provider.account_id().parse()?;
    let ids = provider.completed_envelopes(from, through).await?;
    let added = journal::enqueue(db, firm, account, &ids).await?;
    Ok((ids.len(), added))
}

async fn drain(state: &AppState, db: &PostgresDb) -> anyhow::Result<()> {
    for _ in 0..30 {
        let mut tx = db.pool().begin().await?;
        let Some(receipt) = journal::claim(&mut tx).await? else {
            return Ok(());
        };
        let deadline = std::time::Duration::from_secs(45);
        let outcome = if let Ok(Ok(outcome)) =
            tokio::time::timeout(deadline, reconcile(state, &receipt)).await
        {
            outcome
        } else {
            tracing::warn!(firm_id = %receipt.firm_id, envelope_id = %receipt.envelope_id,
                "DocuSign filing will retry");
            Outcome::Retry
        };
        journal::finish(&mut tx, &receipt, outcome).await?;
        tx.commit().await?;
    }
    Ok(())
}

async fn notify(state: &AppState, db: &PostgresDb) -> anyhow::Result<()> {
    for _ in 0..20 {
        let mut tx = db.pool().begin().await?;
        let Some((firm, account, envelope, project)) = journal::claim_notice(&mut tx).await? else {
            return Ok(());
        };
        let sent = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            notify_project(state, firm, project),
        )
        .await
        .is_ok_and(|result| result.is_ok());
        journal::finish_notice(&mut tx, firm, account, envelope, sent).await?;
        tx.commit().await?;
    }
    Ok(())
}

async fn notify_project(state: &AppState, firm: Uuid, project: Uuid) -> anyhow::Result<()> {
    let row = store::projects::find_by_id(&state.application_store, project)
        .await?
        .filter(|row| row.firm_id == Some(firm))
        .ok_or_else(|| anyhow::anyhow!("Project is outside the Firm"))?;
    let slack = state
        .integration_providers
        .slack(&state.application_store, project)
        .await?;
    let name = workflows::project_channel_name(cloud::labels_slack_from_staging_env(), &row.code);
    let channel = slack
        .find_private_channel(&name)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Private Project channel not found"))?;
    slack
        .post_message(&channel.id, "DocuSign completion filed.")
        .await?;
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn reconcile(state: &AppState, receipt: &Receipt) -> anyhow::Result<Outcome> {
    let db = &state.application_store;
    let provider = state
        .signature_provider
        .for_firm(db, receipt.firm_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Firm connection unavailable"))?;
    if provider.account_id() != receipt.account_id.to_string() {
        return Ok(Outcome::Review("account_changed"));
    }
    if !unique_account(
        db,
        state.signature_provider.as_ref(),
        receipt.firm_id,
        provider.account_id(),
    )
    .await?
    {
        return Ok(Outcome::Review("account_used_by_multiple_firms"));
    }
    let started = Utc::now();
    let envelope = provider.read_external_envelope(receipt.envelope_id).await?;
    if envelope.status != "completed" || envelope.completed_date_time.is_none() {
        return Ok(Outcome::Retry);
    }

    let envelope_key = receipt.envelope_id.to_string();
    if let Some(signature) = signatures::by_provider(db, DocuSign, &envelope_key).await? {
        let notation = store::notations::find_by_id(db, signature.notation_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Missing Notation"))?;
        let project = store::projects::find_by_id(db, notation.project_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Missing Project"))?;
        if project.firm_id != Some(receipt.firm_id)
            || receipt.project_id.is_some_and(|id| id != project.id)
        {
            return Ok(Outcome::Review("envelope_linked_elsewhere"));
        }
        store::project_envelopes::observe(
            &PostgresDb::from_env().await?,
            receipt.firm_id,
            receipt.account_id,
            project.id,
            started,
            &envelope,
        )
        .await?;
        crate::esignature_webhook::consume_receipt(
            state,
            &signature,
            SignatureState::Completed,
            envelope.completed_date_time,
        )
        .await?;
        return Ok(Outcome::Filed(project.id));
    }

    let pg = PostgresDb::from_env().await?;
    if let Some(binding) = store::project_envelopes::packet_binding(
        &pg,
        receipt.firm_id,
        receipt.account_id,
        receipt.envelope_id,
    )
    .await?
    {
        let project = binding.project_id;
        if receipt
            .project_id
            .is_some_and(|assigned| assigned != project)
        {
            return Ok(Outcome::Review("assigned_project_unavailable"));
        }
        store::project_envelopes::observe(
            &pg,
            receipt.firm_id,
            receipt.account_id,
            project,
            started,
            &envelope,
        )
        .await?;
        let docs = provider
            .fetch_completed_documents(&crate::signature::SignatureRequestId(envelope_key))
            .await?;
        let filed = crate::esignature_webhook::file_external_completion(
            db,
            &state.storage,
            project,
            &envelope,
            docs,
            binding.kind(),
            binding.retainer.as_deref(),
        )
        .await?;
        store::project_envelopes::service_proof::queue_filing_task(
            &pg,
            receipt.firm_id,
            receipt.account_id,
            project,
            receipt.envelope_id,
            filed,
        )
        .await?;
        return Ok(Outcome::Filed(project));
    }

    let (fields, names) = provider.envelope_project_hints(receipt.envelope_id).await?;
    let project = match identify_project(db, receipt.firm_id, &envelope, &fields, &names).await? {
        Ok(project) => project,
        Err(reason) => return Ok(Outcome::Review(reason)),
    };
    store::project_envelopes::observe(
        &PostgresDb::from_env().await?,
        receipt.firm_id,
        receipt.account_id,
        project.id,
        started,
        &envelope,
    )
    .await?;
    match receipt.project_id {
        None => return Ok(Outcome::Assigned(project.id)),
        Some(id) if id != project.id => return Ok(Outcome::Review("assigned_project_unavailable")),
        Some(_) => {}
    }
    let client = project
        .client_dri_person_id
        .ok_or_else(|| anyhow::anyhow!("Missing client DRI"))?;

    let lane = crate::signature_adoption::lock()
        .await
        .map_err(|_| anyhow::anyhow!("DocuSign adoption lock unavailable"))?;
    // Manual adoption may have won between discovery and taking the lane.
    if signatures::by_provider(db, DocuSign, &envelope_key)
        .await?
        .is_some()
    {
        return Ok(Outcome::Retry);
    }
    match onboarding_notation(db, &project, client, &names).await? {
        Onboarding::Notation(notation) => {
            crate::signature_adoption::reconcile(
                db,
                &state.storage,
                &provider,
                notation,
                &envelope,
            )
            .await
            .map_err(|_| anyhow::anyhow!("DocuSign adoption failed"))?;
        }
        Onboarding::OtherDocument => {
            let docs = provider
                .fetch_completed_documents(&crate::signature::SignatureRequestId(
                    envelope_key.clone(),
                ))
                .await?;
            crate::esignature_webhook::file_external_completion(
                db,
                &state.storage,
                project.id,
                &envelope,
                docs,
                "unclassified",
                None,
            )
            .await?;
        }
        Onboarding::Review => return Ok(Outcome::Review("onboarding_notation_unresolved")),
    }
    lane.commit().await?;
    Ok(Outcome::Filed(project.id))
}

pub(crate) async fn unique_account(
    db: &store::application_store::ApplicationStore,
    connections: &dyn SignatureProvider,
    firm: Uuid,
    account: &str,
) -> anyhow::Result<bool> {
    for other in store::firms::all(db).await? {
        if other.id == firm {
            continue;
        }
        if let Ok(Some(other)) = connections.for_firm(db, other.id).await {
            if other.account_id() == account {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub(crate) async fn identify_project(
    db: &store::application_store::ApplicationStore,
    firm: Uuid,
    envelope: &crate::signature::ExternalEnvelope,
    fields: &[String],
    names: &[String],
) -> anyhow::Result<Result<Project, &'static str>> {
    identify_chosen_project(db, firm, envelope, fields, names, None).await
}

/// [`identify_project`] where an operator named the Project: the code
/// `chosen` settles a match the client's several open Projects leave
/// ambiguous, and changes nothing else (ENG-1447).
pub(crate) async fn identify_chosen_project(
    db: &store::application_store::ApplicationStore,
    firm: Uuid,
    envelope: &crate::signature::ExternalEnvelope,
    fields: &[String],
    names: &[String],
    chosen: Option<&str>,
) -> anyhow::Result<Result<Project, &'static str>> {
    let mut projects = store::projects::all(db).await?;
    let roles = store::projects::all_participations(db).await?;
    resolve_designated_clients(&mut projects, roles);
    let mut signer_ids = Vec::new();
    for signer in &envelope.signers {
        if let Some(person) = store::persons::find_by_any_email(db, &signer.email).await? {
            signer_ids.push(person.id);
        }
    }
    Ok(match_project(firm, &projects, &signer_ids, fields, names, chosen).cloned())
}

fn resolve_designated_clients(
    projects: &mut [Project],
    roles: Vec<store::projects::PersonProjectRole>,
) {
    let mut designated = std::collections::HashMap::<_, Vec<_>>::new();
    for role in roles.into_iter().filter(|role| role.is_client_dri) {
        designated.entry(role.project_id).or_default().push(role);
    }
    for project in projects {
        project.client_dri_person_id = crate::api::project_client_dri(
            project.client_dri_person_id,
            designated.get(&project.id).map_or(&[], Vec::as_slice),
        );
    }
}

fn match_project<'a>(
    firm: Uuid,
    projects: &'a [Project],
    signers: &[Uuid],
    fields: &[String],
    names: &[String],
    chosen: Option<&str>,
) -> Result<&'a Project, &'static str> {
    let filename_codes: Vec<_> = names
        .iter()
        .filter_map(|name| name.split_once("__"))
        .map(|(code, _)| code)
        .filter(|code| projects.iter().any(|p| p.code.eq_ignore_ascii_case(code)))
        .collect();
    let hints: Vec<_> = if fields.is_empty() {
        filename_codes
    } else {
        fields.iter().map(String::as_str).collect()
    };
    if let Some(first) = hints.first() {
        if hints.iter().any(|hint| !hint.eq_ignore_ascii_case(first)) {
            return Err("ambiguous_project_hint");
        }
    }
    let matches: Vec<_> = projects
        .iter()
        .filter(|project| {
            project.firm_id == Some(firm)
                && matches!(project.status.as_str(), "pitch" | "open")
                && match hints.first() {
                    Some(code) => project.code.eq_ignore_ascii_case(code),
                    None => project
                        .client_dri_person_id
                        .is_some_and(|id| signers.contains(&id)),
                }
        })
        .collect();
    let project = match matches.as_slice() {
        [] => return Err("no_project_match"),
        [project] => *project,
        several => *chosen
            .and_then(|code| several.iter().find(|p| p.code.eq_ignore_ascii_case(code)))
            .ok_or("ambiguous_project_match")?,
    };
    // A code disambiguates the Project. A signer still has to be its
    // client before the signed document can be shared with the Project.
    if !project
        .client_dri_person_id
        .is_some_and(|id| signers.contains(&id))
    {
        return Err("client_not_signer");
    }
    Ok(project)
}

enum Onboarding {
    Notation(Uuid),
    OtherDocument,
    Review,
}

async fn onboarding_notation(
    db: &store::application_store::ApplicationStore,
    project: &Project,
    client: Uuid,
    names: &[String],
) -> anyhow::Result<Onboarding> {
    // An unrelated agreement must not promote a pitch just because its
    // signer appears on the same Project.
    if !names.iter().any(|name| {
        let name = name.to_ascii_lowercase();
        name.starts_with("onboarding")
            || name.contains("__onboarding")
            || name.starts_with("engagement")
            || name.contains("__engagement")
    }) {
        return Ok(Onboarding::OtherDocument);
    }
    let mut selected = None;
    for notation in store::notations::list_by_project(db, project.id).await? {
        if notation.person_id != client || notation.state == store::notations::RETIRED {
            continue;
        }
        let template = store::templates::find_by_id(db, notation.template_id).await?;
        if !template.is_some_and(|template| {
            store::projects::template_opens_a_matter(template.kind.as_deref())
        }) {
            continue;
        }
        if signatures::latest_for_notation(db, notation.id)
            .await?
            .is_some()
        {
            continue;
        }
        if selected.replace(notation.id).is_some() {
            return Ok(Onboarding::Review);
        }
    }
    if let Some(notation) = selected {
        return Ok(Onboarding::Notation(notation));
    }
    let template = store::templates::resolve(db, Some(project.id), "onboarding__letter").await?;
    let Some(template) =
        template.filter(|t| store::projects::template_opens_a_matter(t.kind.as_deref()))
    else {
        return Ok(Onboarding::Review);
    };
    let new = store::notations::NewNotation::new(template.id, client, project.id, "END")
        .with_entity(project.entity_id);
    let notation = store::notations::create(db, &new).await?;
    Ok(Onboarding::Notation(notation.id))
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::signature::{
        CompletedDocuments, RecipientView, SendMode, SignatureError, SignatureManifest,
        SignatureRequestId,
    };
    use store::application_store::ApplicationStore;

    pub(crate) struct RecoveryConnection {
        pub(crate) firm: Uuid,
        /// A second Firm answering with the same account.
        pub(crate) shared_with: Option<Uuid>,
        pub(crate) account: Uuid,
        pub(crate) provider: super::DocuSignSignatureProvider,
    }

    #[async_trait::async_trait]
    impl super::SignatureProvider for RecoveryConnection {
        async fn for_firm(
            &self,
            _: &ApplicationStore,
            firm: Uuid,
        ) -> Result<Option<super::DocuSignSignatureProvider>, SignatureError> {
            Ok(
                (firm == self.firm || Some(firm) == self.shared_with)
                    .then(|| self.provider.clone()),
            )
        }

        async fn for_project(
            &self,
            _: &ApplicationStore,
            _: Uuid,
        ) -> Result<Option<super::DocuSignSignatureProvider>, SignatureError> {
            Ok(Some(self.provider.clone()))
        }

        async fn verify_firm_connect(
            &self,
            _: &ApplicationStore,
            firm: Uuid,
            signature: &str,
            _: &[u8],
        ) -> Option<Uuid> {
            (firm == self.firm && signature == "synthetic").then_some(self.account)
        }

        async fn send_for_signature(
            &self,
            _: Uuid,
            _: &[u8],
            _: &SignatureManifest,
            _: SendMode,
        ) -> Result<SignatureRequestId, SignatureError> {
            panic!("recovery must not prepare or send")
        }

        async fn dispatch_prepared(&self, _: &SignatureRequestId) -> Result<(), SignatureError> {
            panic!("recovery must not dispatch")
        }

        async fn create_recipient_view(
            &self,
            _: &SignatureRequestId,
            _: &RecipientView,
        ) -> Result<String, SignatureError> {
            panic!("recovery must not open a recipient view")
        }

        async fn create_sender_view(
            &self,
            _: &SignatureRequestId,
            _: &str,
        ) -> Result<String, SignatureError> {
            panic!("recovery must not open a sender view")
        }

        async fn fetch_completed_documents(
            &self,
            _: &SignatureRequestId,
        ) -> Result<CompletedDocuments, SignatureError> {
            panic!("recovery must use the resolved Firm adapter")
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One callback and recovery sequence against the same Firm provider.
    async fn docusign_recovery_files_three_missed_completions_once() {
        use super::{
            drain, journal, queue_window, webhook, DocuSignSignatureProvider, PostgresDb, Utc,
        };
        use axum::{
            body::Bytes,
            extract::{Path, State},
            http::{HeaderMap, StatusCode},
        };
        use serde_json::json;
        use std::sync::Arc;
        use wiremock::{
            matchers::{header, method, path, query_param},
            Mock, MockServer, ResponseTemplate,
        };

        store::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm, _) =
                store::test_support::seed_firm_with_new_brand(&db, "docusign-example").await;
            let project = store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic recovery").await;
            let client = store::persons::create(
                &db, &store::persons::NewPerson::new("Synthetic Client", "recovery-client@example.test"),
            ).await.unwrap();
            store::projects::add_participation(&db, project.id, client.id, "client").await.unwrap();
            store::projects::designate_dri(&db, project.id, client.id, store::projects::DriSide::Client)
                .await.unwrap();
            let pg = PostgresDb::application().await.unwrap();
            let server = MockServer::start().await;
            let account = Uuid::new_v4();
            let mut provider = DocuSignSignatureProvider::new(
                server.uri(), account.to_string(), "synthetic-token",
                "signer@example.test", "Example Signer",
            );
            provider.connect_configuration_id = Some(42);
            let mut state = crate::test_support::app_state(db.clone()).await;
            let directory = tempfile::tempdir().unwrap();
            state.storage = Arc::new(cloud::FsStorage::new(directory.path()).await.unwrap());
            state.signature_provider = Arc::new(RecoveryConnection { firm, shared_with: None, account, provider: provider.clone() });
            let through = Utc::now();
            let from = through - chrono::Duration::days(2);
            let missed = [Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7()];
            let api = format!("/v2.1/accounts/{account}");
            let callback = |envelope: Uuid, event: &'static str| {
                Bytes::from(serde_json::to_vec(&json!({
                    "event": event,
                    "data": {"accountId": account, "envelopeId": envelope}
                })).unwrap())
            };
            for envelope in missed {
                assert_eq!(
                    webhook(State(state.clone()), Path(firm), HeaderMap::new(), callback(envelope, "envelope-completed")).await,
                    Err(StatusCode::UNAUTHORIZED)
                );
            }
            assert!(journal::last_connect_received(&pg, firm, account).await.unwrap().is_none());
            let before_success: chrono::DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
                .fetch_one(pg.pool()).await.unwrap();
            let mut headers = HeaderMap::new();
            headers.insert("x-docusign-signature-1", "synthetic".parse().unwrap());
            assert_eq!(
                webhook(State(state.clone()), Path(firm), headers, callback(Uuid::now_v7(), "envelope-created")).await,
                Ok(StatusCode::OK)
            );
            let last_success = journal::last_connect_received(&pg, firm, account)
                .await.unwrap().unwrap();
            assert!(last_success >= before_success);
            for (suffix, response) in [
                ("connect", json!({"configurations": [{"connectId": "42", "allowEnvelopePublish": "true"}]})),
                ("connect/failures", json!({"failures": missed.map(|id| json!({"connectId": "42", "envelopeId": id}))})),
            ] {
                Mock::given(method("GET")).and(path(format!("{api}/{suffix}")))
                    .and(header("authorization", "Bearer synthetic-token"))
                    .respond_with(ResponseTemplate::new(200).set_body_json(response))
                    .expect(1).mount(&server).await;
            }
            assert_eq!(provider.connect_health(through).await.unwrap().recent_failures, 3);
            Mock::given(method("GET"))
                .and(path(format!("{api}/envelopes")))
                .and(query_param("from_date", from.to_rfc3339()))
                .and(query_param("to_date", through.to_rfc3339()))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "envelopes": missed.map(|id| json!({"envelopeId": id, "status": "completed"}))
                }))).expect(2).mount(&server).await;
            let signed = pdf::render("Synthetic signed document").unwrap();
            let certificate = pdf::render("Synthetic certificate").unwrap();
            for envelope in missed {
                let base = format!("{api}/envelopes/{envelope}");
                let names = json!([{"name": "Synthetic form.pdf"}]);
                for (suffix, response) in [
                    ("", json!({"envelopeId":envelope, "status":"completed", "completedDateTime":through, "envelopeDocuments":names})),
                    ("/recipients", json!({"signers":[{"name":"Synthetic Client","email":client.email,"status":"completed","routingOrder":"1"}]})),
                    ("/custom_fields", json!({"textCustomFields":[{"name":"project_code","value":project.code}]})),
                    ("/documents", json!({"envelopeDocuments": names})),
                ] {
                    Mock::given(method("GET")).and(path(format!("{base}{suffix}")))
                        .respond_with(ResponseTemplate::new(200).set_body_json(response))
                        .expect(2).mount(&server).await;
                }
                for (suffix, bytes) in [("combined", &signed), ("certificate", &certificate)] {
                    Mock::given(method("GET")).and(path(format!("{base}/documents/{suffix}")))
                        .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.clone()))
                        .expect(1).mount(&server).await;
                }
            }
            assert_eq!(queue_window(&pg, firm, &provider, from, through).await.unwrap(), (3, 3));
            drain(&state, &pg).await.unwrap();
            assert_eq!(queue_window(&pg, firm, &provider, from, through).await.unwrap(), (3, 0));
            drain(&state, &pg).await.unwrap();
            let recorded = store::project_envelopes::for_project(&pg, project.id).await.unwrap();
            assert_eq!(recorded.len(), 3);
            for envelope in missed {
                assert!(recorded.iter().any(|row| row.envelope_id == envelope));
                let files = store::assets::for_docusign_envelope(&db, project.id, envelope).await.unwrap();
                assert_eq!(files.len(), 2);
                assert!(files.iter().all(|asset| asset.slug.is_some()));
            }
            assert_eq!(journal::cursor(&pg, firm, account).await.unwrap(), None);
        })
        .await;
    }

    #[tokio::test]
    async fn project_pdf_filing_keeps_two_internal_documents_on_completion_replay() {
        packet_completion_replay(PacketCompletion::Filing).await;
    }

    #[tokio::test]
    async fn approved_service_proof_completion_replay_preserves_the_dri_filing_task() {
        packet_completion_replay(PacketCompletion::ServiceProof {
            designate_dri: true,
        })
        .await;
    }

    #[tokio::test]
    async fn approved_service_proof_completion_replay_leaves_the_task_unassigned_without_a_dri() {
        packet_completion_replay(PacketCompletion::ServiceProof {
            designate_dri: false,
        })
        .await;
    }

    enum PacketCompletion {
        Filing,
        ServiceProof { designate_dri: bool },
    }

    async fn seed_approved_service_proof(
        db: &ApplicationStore,
        pg: &super::PostgresDb,
        project: Uuid,
        account: Uuid,
        envelope: Uuid,
        is_dri: bool,
    ) -> Uuid {
        use store::persons::{NewPerson, Role};
        use store::project_envelopes::service_proof::{self, Approval, Review};
        use store::projects::{designate_dri, DriSide};

        let person = NewPerson::with_role(
            "Sample Filing Lawyer",
            "filing-lawyer@example.test",
            Role::Lawyer,
        );
        let dri = store::test_support::ensure_person(db, &person).await.id;
        if is_dri {
            designate_dri(db, project, dri, DriSide::Lawyer)
                .await
                .unwrap();
        } else {
            store::postgres::participation::add_on(pg, project, dri)
                .await
                .unwrap();
        }
        let review = Review {
            pdf_sha256: "0".repeat(64),
            document_name: "Document.pdf".into(),
            recipients: serde_json::json!({}),
        };
        assert!(
            service_proof::record_review(pg, project, account, envelope, &review)
                .await
                .unwrap()
        );
        let approval = Approval {
            lawyer_id: dri,
            approved_at: super::Utc::now(),
        };
        assert!(
            service_proof::claim(pg, project, account, envelope, &review, &approval)
                .await
                .unwrap()
        );
        dri
    }

    async fn packet_completion_replay(completion: PacketCompletion) {
        use super::{reconcile, DocuSignSignatureProvider, Outcome, PostgresDb, Receipt, Utc};
        use serde_json::json;
        use std::sync::Arc;
        use store::project_envelopes::{observe, packet_binding, record_packet_draft};
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };

        store::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, "filing-example").await;
            let project = store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic filing").await;
            let pg = PostgresDb::application().await.unwrap();
            let account = Uuid::new_v4();
            let id = Uuid::now_v7();
            assert!(record_packet_draft(&pg, firm, account, project.id, id, true).await.unwrap());
            assert!(!record_packet_draft(&pg, firm, account, project.id, id, false).await.unwrap());
            let reviewer = if let PacketCompletion::ServiceProof { designate_dri } = completion {
                Some((seed_approved_service_proof(&db, &pg, project.id, account, id, designate_dri).await, designate_dri))
            } else {
                None
            };
            let sent = serde_json::from_value(json!({"envelopeId":id,"status":"sent","navigatorFiling":false})).unwrap();
            observe(&pg, firm, account, project.id, Utc::now(), &sent).await.unwrap();
            assert!(packet_binding(&pg, firm, account, id).await.unwrap().unwrap().filing);
            assert!(packet_binding(&pg, firm, Uuid::new_v4(), id).await.unwrap().is_none());

            let server = MockServer::start().await;
            let provider = DocuSignSignatureProvider::new(
                server.uri(), account.to_string(), "synthetic-token",
                "signer@example.test", "Example Signer",
            );
            let mut state = crate::test_support::app_state(db.clone()).await;
            let directory = tempfile::tempdir().unwrap();
            state.storage = Arc::new(cloud::FsStorage::new(directory.path()).await.unwrap());
            state.signature_provider = Arc::new(RecoveryConnection { firm, shared_with: None, account, provider });
            let endpoint = format!("/v2.1/accounts/{account}/envelopes/{id}");
            for (suffix, response) in [
                ("", json!({"envelopeId":id,"status":"completed","completedDateTime":"2026-11-02T18:00:00Z",
                    "envelopeDocuments":[{"name":"Document.pdf"}], "navigatorFiling":false})),
                ("/recipients", json!({"signers":[]})),
            ] {
                Mock::given(method("GET")).and(path(format!("{endpoint}{suffix}")))
                    .respond_with(ResponseTemplate::new(200).set_body_json(response))
                    .expect(2).mount(&server).await;
            }
            for (suffix, label) in [("combined","Synthetic signed filing"),("certificate","Synthetic certificate")] {
                Mock::given(method("GET")).and(path(format!("{endpoint}/documents/{suffix}")))
                    .respond_with(ResponseTemplate::new(200).set_body_bytes(pdf::render(label).unwrap()))
                    .expect(2).mount(&server).await;
            }

            let receipt = Receipt { firm_id:firm, account_id:account, envelope_id:id, project_id:None };
            let mut previous_ids = Vec::new();
            let mut previous_task = None;
            for pass in 0..2 {
                assert!(matches!(reconcile(&state, &receipt).await.unwrap(), Outcome::Filed(filed) if filed == project.id));
                let files = store::assets::for_docusign_envelope(&db, project.id, id).await.unwrap();
                assert_eq!(files.len(), 2);
                for suffix in ["_certificate.pdf", "_signed.pdf"] {
                    let file = files.iter().find(|file| file.slug.as_deref().is_some_and(|slug| slug.ends_with(suffix))).unwrap();
                    assert_eq!(file.kind.as_deref(), Some("filing"));
                    assert_eq!(file.visibility, "internal");
                    assert_eq!(file.signing.is_some(), suffix == "_signed.pdf");
                }
                let mut ids: Vec<_> = files.iter().map(|file| file.id).collect();
                ids.sort_unstable();
                let tasks = store::tasks::list_for_project(&pg, project.id).await.unwrap();
                if let Some((lawyer, is_dri)) = reviewer {
                    let [task] = tasks.as_slice() else { panic!("expected one filing Task"); };
                    assert_eq!(task.assignee_id, is_dri.then_some(lawyer));
                    assert_eq!(task.state, store::tasks::TaskState::Todo);
                    let details = task.body.as_deref().unwrap();
                    assert!(details.contains(&id.to_string()));
                    assert!(ids.iter().all(|id| details.contains(&id.to_string())));
                    assert_eq!(details.contains("Assign a lawyer DRI"), !is_dri);
                    if let Some(previous) = previous_task {
                        assert_eq!(task.id, previous);
                        assert_eq!(task.title, "File signed proof through the court portal");
                    } else {
                        previous_task = Some(task.id);
                        let patch = store::tasks::TaskUpdate {
                            title: Some("File signed proof through the court portal".into()),
                            ..Default::default()
                        };
                        store::tasks::update(&pg, project.id, task.id, lawyer, &patch).await.unwrap();
                    }
                } else {
                    assert!(tasks.is_empty());
                }
                if pass == 0 {
                    previous_ids = ids;
                } else {
                    assert_eq!(ids, previous_ids);
                }
            }
            assert!(packet_binding(&pg, firm, account, id).await.unwrap().unwrap().filing);
            assert!(server.received_requests().await.unwrap().iter().all(|request| request.method.as_str() == "GET"));
        }).await;
    }

    use super::match_project;
    use uuid::Uuid;

    #[test]
    fn signer_is_scoped_to_the_firm_and_a_project_code_disambiguates() {
        let firm = Uuid::new_v4();
        let client = Uuid::new_v4();
        let first: store::projects::Project = serde_json::from_value(serde_json::json!({
            "id": Uuid::new_v4(),
            "code": "completion-example",
            "name": "Completion Example",
            "status": "open",
            "brand": "neon",
            "entity_id": Uuid::new_v4(),
            "firm_id": firm,
            "client_dri_person_id": client,
            "inserted_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap();

        let mut second = first.clone();
        second.id = Uuid::new_v4();
        second.code = "second-example".into();
        second.firm_id = Some(Uuid::new_v4());
        let mut candidates = [first.clone(), second];
        assert_eq!(
            match_project(firm, &candidates, &[client], &[], &[], None)
                .unwrap()
                .id,
            first.id
        );

        candidates[1].firm_id = Some(firm);
        assert_eq!(
            match_project(firm, &candidates, &[client], &[], &[], None).unwrap_err(),
            "ambiguous_project_match"
        );
        assert_eq!(
            match_project(
                firm,
                &candidates,
                &[client],
                std::slice::from_ref(&first.code),
                &[],
                None,
            )
            .unwrap()
            .id,
            first.id
        );
        // The operator's named Project settles the client's ambiguity, and
        // only among the Projects the client signed for (ENG-1447).
        let second_code = candidates[1].code.clone();
        assert_eq!(
            match_project(firm, &candidates, &[client], &[], &[], Some(&second_code))
                .unwrap()
                .id,
            candidates[1].id
        );
        assert_eq!(
            match_project(firm, &candidates, &[client], &[], &[], Some("unrelated")).unwrap_err(),
            "ambiguous_project_match"
        );
        assert_eq!(
            match_project(firm, &candidates, &[], &[], &[], Some(&second_code)).unwrap_err(),
            "no_project_match"
        );
        assert_eq!(
            match_project(firm, &candidates, &[], &[first.code], &[], None).unwrap_err(),
            "client_not_signer"
        );
    }

    /// A fresh open matter the webhook can attach a completed envelope to.
    fn open_project(firm: Uuid, client: Uuid, code: &str) -> store::projects::Project {
        serde_json::from_value(serde_json::json!({
            "id": Uuid::new_v4(),
            "code": code,
            "name": "Completion Example",
            "status": "open",
            "brand": "neon",
            "entity_id": Uuid::new_v4(),
            "firm_id": firm,
            "client_dri_person_id": client,
            "inserted_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn a_pitch_can_receive_its_first_completed_envelope() {
        let firm = Uuid::new_v4();
        let client = Uuid::new_v4();
        let mut project = open_project(firm, client, "new-pitch");
        project.status = "pitch".into();
        let matched = match_project(
            firm,
            std::slice::from_ref(&project),
            &[client],
            &[],
            &[],
            None,
        );
        assert_eq!(matched.unwrap().id, project.id);
    }

    #[test]
    fn differing_hints_refuse_rather_than_guessing() {
        let firm = Uuid::new_v4();
        let client = Uuid::new_v4();
        let candidates = [
            open_project(firm, client, "completion-example"),
            open_project(firm, client, "second-example"),
        ];
        assert_eq!(
            match_project(
                firm,
                &candidates,
                &[client],
                &["completion-example".into(), "second-example".into()],
                &[],
                None,
            )
            .unwrap_err(),
            "ambiguous_project_hint"
        );
    }

    #[test]
    fn an_unpinned_client_designation_matches_the_signer_only_on_its_own_project() {
        let firm = Uuid::new_v4();
        let client = Uuid::new_v4();
        let mut projects = [
            open_project(firm, client, "first"),
            open_project(firm, client, "second"),
        ];
        projects[0].client_dri_person_id = None;
        let role = |project_id, person_id| store::projects::PersonProjectRole {
            id: Uuid::new_v4(),
            project_id,
            person_id,
            participation: "client".into(),
            is_client_dri: true,
            is_lawyer_dri: false,
            role_label: None,
            inserted_at: String::new(),
            updated_at: String::new(),
        };
        let first = projects[0].id;
        let second = projects[1].id;
        super::resolve_designated_clients(
            &mut projects,
            vec![role(first, client), role(second, Uuid::new_v4())],
        );
        assert_eq!(
            match_project(firm, &projects, &[client], &[], &[], None)
                .unwrap()
                .id,
            first
        );
        projects[0].client_dri_person_id = None;
        super::resolve_designated_clients(
            &mut projects,
            vec![role(first, client), role(first, Uuid::new_v4())],
        );
        assert!(match_project(firm, &projects, &[client], &[], &[], None).is_err());
    }

    #[test]
    fn a_filename_code_drives_the_match_when_no_field_hint_exists() {
        let firm = Uuid::new_v4();
        let client = Uuid::new_v4();
        let first = open_project(firm, client, "completion-example");
        let second = open_project(firm, client, "second-example");
        let first_id = first.id;
        // Both projects share the signer as their client, so only the
        // filename's code can pick one.
        assert_eq!(
            match_project(
                firm,
                &[first, second],
                &[client],
                &[],
                &["completion-example__nda.pdf".into()],
                None,
            )
            .unwrap()
            .id,
            first_id
        );
    }

    #[test]
    fn an_unknown_code_or_a_closed_matter_matches_nothing() {
        let firm = Uuid::new_v4();
        let client = Uuid::new_v4();
        let mut project = open_project(firm, client, "completion-example");
        assert_eq!(
            match_project(
                firm,
                &[project.clone()],
                &[client],
                &["ghost-project".into()],
                &[],
                None,
            )
            .unwrap_err(),
            "no_project_match"
        );
        project.status = "closed".into();
        // Even the signer match is scoped to open matters.
        assert_eq!(
            match_project(firm, &[project], &[client], &[], &[], None).unwrap_err(),
            "no_project_match"
        );
    }

    #[test]
    fn a_hint_matches_case_insensitively_and_beats_the_signer_ambiguity() {
        let firm = Uuid::new_v4();
        let client = Uuid::new_v4();
        let first = open_project(firm, client, "completion-example");
        let second = open_project(firm, client, "second-example");
        assert_eq!(
            match_project(
                firm,
                &[first, second],
                &[client],
                &["COMPLETION-EXAMPLE".into()],
                &[],
                None,
            )
            .unwrap()
            .code,
            "completion-example"
        );
    }
}
