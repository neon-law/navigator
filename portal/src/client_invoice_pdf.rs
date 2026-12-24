//! Client-side invoice downloads resolve the same Project, invoice and exact PDF on every read.

use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Extension,
};
use store::matter_invoices::{self, MatterInvoice, Source};
use uuid::Uuid;
use webapp::portal_project_detail::InvoicePdfLookup;

use crate::{admin::AdminState, SessionData};

pub(crate) fn lookup(state: AdminState) -> InvoicePdfLookup {
    let state = Arc::new(state);
    InvoicePdfLookup(Arc::new(move |invoice| {
        let state = state.clone();
        Box::pin(async move {
            resolve(&state, &invoice, false)
                .await
                .ok()
                .flatten()
                .map(|pdf| pdf.number)
        })
    }))
}

pub(crate) async fn download(
    State(state): State<AdminState>,
    Path((code, invoice_id)): Path<(String, Uuid)>,
    Extension(session): Extension<SessionData>,
) -> Response {
    let mut response = match load(&state, &session, &code, invoice_id).await {
        Ok(Some(Pdf {
            number,
            bytes: Some(bytes),
        })) => {
            let safe_number: String = number
                .chars()
                .map(|ch| {
                    if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                        ch
                    } else {
                        '-'
                    }
                })
                .collect();
            crate::project_documents::attachment_bytes_response(
                bytes,
                "application/pdf",
                &format!("Invoice-{safe_number}.pdf"),
            )
        }
        Ok(_) => (StatusCode::NOT_FOUND, "Invoice PDF unavailable.").into_response(),
        Err(error) => {
            tracing::warn!(%invoice_id, %error, "client invoice PDF lookup failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Invoice PDF is temporarily unavailable.",
            )
                .into_response()
        }
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

async fn load(
    state: &AdminState,
    session: &SessionData,
    code: &str,
    invoice_id: Uuid,
) -> Result<Option<Pdf>, &'static str> {
    let store = &state.application_store;
    let Some(project) = store::projects::find_by_code(store, code)
        .await
        .map_err(|_| "project lookup")?
        .filter(|project| project.brand == views::brand::brand_key().as_str())
    else {
        return Ok(None);
    };
    let viewer = store::access::matter_viewer(store, session.person_id, session.role, project.id)
        .await
        .map_err(|_| "participation lookup")?;
    if !matches!(
        viewer,
        Some(store::access::MatterViewer::Client | store::access::MatterViewer::ClientDri)
    ) {
        return Ok(None);
    }
    let Some(invoice) = matter_invoices::find(project.id, invoice_id)
        .await
        .map_err(|_| "invoice lookup")?
        .filter(MatterInvoice::visible_to_client)
    else {
        return Ok(None);
    };
    resolve(state, &invoice, true).await
}

pub(crate) struct Pdf {
    number: String,
    bytes: Option<Vec<u8>>,
}

pub(crate) async fn resolve(
    state: &AdminState,
    invoice: &MatterInvoice,
    read: bool,
) -> Result<Option<Pdf>, &'static str> {
    if !invoice.visible_to_client() {
        return Ok(None);
    }
    if invoice.source == Source::Stripe {
        return stripe_pdf(state, invoice, read).await;
    }
    let Some(number) = invoice.invoice_number.clone() else {
        return Ok(None);
    };
    let Some(storage_key) = matter_invoices::invoice_pdf_storage_key(invoice)
        .await
        .map_err(|_| "invoice document lookup")?
    else {
        return Ok(None);
    };
    let bytes = if read {
        match state.storage.get(&storage_key).await {
            Ok(object) if object.bytes.starts_with(b"%PDF-") => Some(object.bytes),
            Ok(_) | Err(cloud::StorageError::NotFound(_)) => return Ok(None),
            Err(_) => return Err("invoice document storage"),
        }
    } else {
        if !state
            .storage
            .exists(&storage_key)
            .await
            .map_err(|_| "invoice storage lookup")?
        {
            return Ok(None);
        }
        None
    };
    Ok(Some(Pdf { number, bytes }))
}

async fn stripe_pdf(
    state: &AdminState,
    invoice: &MatterInvoice,
    read: bool,
) -> Result<Option<Pdf>, &'static str> {
    let (Some(id), Some(_)) = (&invoice.external_id, &invoice.stripe_account_id) else {
        return Ok(None);
    };
    let mut key = None;
    let stripe = crate::matter_invoice_api::client_for(
        &state.application_store,
        state.runtime_kms.as_ref(),
        &mut key,
        invoice.project_id,
        invoice,
    )
    .await
    .map_err(|_| "Stripe invoice account unavailable")?;
    let snapshot = stripe
        .invoice_snapshot(id)
        .await
        .map_err(|_| "Stripe invoice lookup")?;
    if snapshot.total != invoice.amount_cents
        || !snapshot.currency.eq_ignore_ascii_case(&invoice.currency)
    {
        return Ok(None);
    }
    let Some(pdf) = snapshot.finalized_pdf() else {
        return Ok(None);
    };
    let bytes = if read {
        Some(
            stripe
                .download_invoice_pdf(&pdf)
                .await
                .map_err(|_| "Stripe invoice PDF lookup")?,
        )
    } else {
        None
    };
    Ok(Some(Pdf {
        number: pdf.number().into(),
        bytes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header;
    use store::persons::{NewPerson, Role};

    fn session(person_id: Uuid, role: Role) -> Extension<SessionData> {
        let mut session = SessionData::fresh("invoice-pdf", role);
        session.person_id = Some(person_id);
        Extension(session)
    }

    async fn admin_state(
        application_store: store::application_store::ApplicationStore,
    ) -> AdminState {
        let crate::AppState {
            application_store,
            workflow_runtime,
            signature_provider,
            questionnaire_runtime,
            storage,
            assets_storage,
            forms_registry,
            email,
            billing_provider,
            contract_reviewer,
            bootstrap_owner_email,
            on_call_lawyer_email,
            sessions,
            attachment_scanner,
            runtime_kms,
            ..
        } = crate::test_support::app_state(application_store).await;
        AdminState {
            application_store,
            workflow_runtime,
            signature_provider,
            retainer_intake_questionnaire: workflows::retainer_intake_questionnaire(),
            questionnaire_runtime,
            storage,
            assets_storage,
            forms_registry,
            email,
            billing_provider,
            contract_reviewer,
            bootstrap_owner_email,
            on_call_lawyer_email,
            bootstrap_company: "Test Firm".into(),
            sessions,
            secure_cookies: false,
            attachment_scanner,
            runtime_kms,
            twilio_registry: None,
        }
    }

    #[tokio::test]
    async fn an_unreachable_store_answers_unavailable_and_is_never_cached() {
        let state = admin_state(store::application_store::ApplicationStore::uninitialized()).await;
        let response = download(
            State(state),
            Path(("synthetic-matter".into(), Uuid::new_v4())),
            session(Uuid::new_v4(), Role::Client),
        )
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One matter carries every visibility case the download refuses.
    async fn a_client_downloads_the_shared_issued_pdf_and_everyone_else_gets_not_found() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let project = store::test_support::seed_project(&db, "invoice-pdf").await;
            let client = store::persons::create(
                &db,
                &NewPerson::with_role("Client", "invoice-pdf-client@example.test", Role::Client),
            )
            .await
            .unwrap();
            let lawyer = store::persons::create(
                &db,
                &NewPerson::with_role("Lawyer", "invoice-pdf-lawyer@example.test", Role::Lawyer),
            )
            .await
            .unwrap();
            store::projects::add_participation(&db, project.id, client.id, "client")
                .await
                .unwrap();
            let state = admin_state(db).await;
            let paid = matter_invoices::record(
                project.id,
                Some(lawyer.id),
                &serde_json::from_value(serde_json::json!({
                    "source": "check", "external_id": "check-pdf", "amount_cents": 12500,
                    "currency": "CAD", "status": "paid", "client_visible": true,
                }))
                .unwrap(),
            )
            .await
            .unwrap();
            let draft = matter_invoices::record(
                project.id,
                Some(lawyer.id),
                &serde_json::from_value(serde_json::json!({
                    "source": "check", "external_id": "check-draft", "amount_cents": 500,
                    "status": "draft", "client_visible": true,
                }))
                .unwrap(),
            )
            .await
            .unwrap();
            let stripe = matter_invoices::record(
                project.id,
                Some(lawyer.id),
                &serde_json::from_value(serde_json::json!({
                    "source": "stripe", "external_id": "in_missing_account", "amount_cents": 9900,
                    "status": "sent", "client_visible": true,
                }))
                .unwrap(),
            )
            .await
            .unwrap();
            let pdf = store::documents::ingest_bytes(
                &state.application_store,
                &state.storage,
                &store::documents::IngestArgs {
                    project_id: project.id,
                    kind: "invoice",
                    visibility: "client",
                    source: "upload",
                    filename: "INV 42.pdf",
                    content_type: "application/pdf",
                    description: None,
                    secondary_storage_key: None,
                },
                b"%PDF-1.7\nInvoice INV 42\nCAD 125.00",
            )
            .await
            .unwrap();
            matter_invoices::attach_invoice_pdf(
                project.id,
                paid.id,
                &matter_invoices::AttachInvoicePdf {
                    document_id: pdf.asset_id,
                    invoice_number: "INV 42/CAD".into(),
                    amount_cents: 12500,
                    currency: "CAD".into(),
                },
            )
            .await
            .unwrap();

            let get = |code: &str, invoice: Uuid, person: Uuid, role: Role| {
                download(
                    State(state.clone()),
                    Path((code.into(), invoice)),
                    session(person, role),
                )
            };
            let missing = get("not-a-matter", paid.id, client.id, Role::Client).await;
            assert_eq!(missing.status(), StatusCode::NOT_FOUND);
            let lawyer_view = get(&project.code, paid.id, lawyer.id, Role::Lawyer).await;
            assert_eq!(lawyer_view.status(), StatusCode::NOT_FOUND);
            let hidden_draft = get(&project.code, draft.id, client.id, Role::Client).await;
            assert_eq!(hidden_draft.status(), StatusCode::NOT_FOUND);
            let stripe_blank = get(&project.code, stripe.id, client.id, Role::Client).await;
            assert_eq!(stripe_blank.status(), StatusCode::NOT_FOUND);

            let ok = get(&project.code, paid.id, client.id, Role::Client).await;
            assert_eq!(ok.status(), StatusCode::OK);
            assert_eq!(
                ok.headers().get(header::CACHE_CONTROL).unwrap(),
                "private, no-store"
            );
            assert!(ok
                .headers()
                .get(header::CONTENT_DISPOSITION)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("Invoice-INV-42-CAD.pdf"));
            let body = axum::body::to_bytes(ok.into_body(), usize::MAX)
                .await
                .unwrap();
            assert!(body.starts_with(b"%PDF-"));

            let paid = matter_invoices::find(project.id, paid.id)
                .await
                .unwrap()
                .unwrap();
            let InvoicePdfLookup(resolve) = lookup(state.clone());
            assert_eq!(resolve(paid.clone()).await.as_deref(), Some("INV 42/CAD"));
            assert!(resolve(draft).await.is_none());
            assert!(resolve(stripe).await.is_none());
        })
        .await;
    }

    /// A shared invoice offers its PDF only while the stored object is there
    /// and is a PDF; an unreadable bucket is an outage, not a missing file.
    #[tokio::test]
    async fn an_invoice_pdf_is_offered_only_while_its_stored_object_reads_as_a_pdf() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let project = store::test_support::seed_project(&db, "invoice-object").await;
            let state = admin_state(db).await;
            let record = |external: &'static str| async move {
                matter_invoices::record(
                    project.id,
                    None,
                    &serde_json::from_value(serde_json::json!({
                        "source": "check", "external_id": external, "amount_cents": 700,
                        "status": "paid", "client_visible": true,
                    }))
                    .unwrap(),
                )
                .await
                .unwrap()
            };
            let mut unnumbered = record("check-unnumbered").await;
            unnumbered.invoice_number = None;
            assert!(matches!(resolve(&state, &unnumbered, true).await, Ok(None)));
            unnumbered.invoice_number = Some("INV 7".into());
            assert!(matches!(resolve(&state, &unnumbered, true).await, Ok(None)));

            let invoice = record("check-object").await;
            let pdf = store::documents::ingest_bytes(
                &state.application_store,
                &state.storage,
                &store::documents::IngestArgs {
                    project_id: project.id,
                    kind: "invoice",
                    visibility: "client",
                    source: "upload",
                    filename: "INV 8.pdf",
                    content_type: "application/pdf",
                    description: None,
                    secondary_storage_key: None,
                },
                b"%PDF-1.7\nInvoice INV 8\nUSD 7.00",
            )
            .await
            .unwrap();
            matter_invoices::attach_invoice_pdf(
                project.id,
                invoice.id,
                &matter_invoices::AttachInvoicePdf {
                    document_id: pdf.asset_id,
                    invoice_number: "INV 8".into(),
                    amount_cents: 700,
                    currency: "USD".into(),
                },
            )
            .await
            .unwrap();
            let invoice = matter_invoices::find(project.id, invoice.id)
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(resolve(&state, &invoice, true).await, Ok(Some(_))));
            let key = matter_invoices::invoice_pdf_storage_key(&invoice)
                .await
                .unwrap()
                .unwrap();
            state
                .storage
                .put(&key, b"<html>", "application/pdf")
                .await
                .unwrap();
            assert!(matches!(resolve(&state, &invoice, true).await, Ok(None)));
            state.storage.delete(&key).await.unwrap();
            for read in [true, false] {
                assert!(matches!(resolve(&state, &invoice, read).await, Ok(None)));
            }
            // A folder where the object belongs cannot be read as one.
            state
                .storage
                .put(&format!("{key}.bin/nested"), b"x", "text/plain")
                .await
                .unwrap();
            assert!(resolve(&state, &invoice, true).await.is_err());
        })
        .await;
    }
}
