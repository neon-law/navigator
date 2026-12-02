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

struct Pdf {
    number: String,
    bytes: Option<Vec<u8>>,
}

async fn resolve(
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
