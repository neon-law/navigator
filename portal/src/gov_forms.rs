//! Blank government forms — logged-in browsing and download.
//!
//! `GET /app/forms` lists every vendored form from the registry;
//! `GET /app/forms/<form_code>.pdf` serves the canonical blank.
//! Both sit inside the `/app` auth + policy stack — the embedded Rego policy rule
//! admits any authenticated person, since the blanks are public
//! records. The bytes live only in the public assets bucket: the
//! download pulls them through `cloud::StorageService` and verifies
//! them against the repo's `.sha256` pin, exactly like the fill path —
//! a missing object or a pin mismatch is a loud error, never a
//! fallback.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};

/// The two seams this surface needs, extracted [`axum::extract::FromRef`]
/// the full [`crate::admin::AdminState`].
#[derive(Clone)]
pub struct GovFormsState {
    /// Public-assets storage the blanks are pulled from.
    pub assets_storage: Arc<dyn cloud::StorageService>,
    /// The vendored-forms registry (metadata + `.sha256` pins).
    pub forms_registry: Arc<Vec<forms::FormMeta>>,
}

impl axum::extract::FromRef<crate::admin::AdminState> for GovFormsState {
    fn from_ref(s: &crate::admin::AdminState) -> Self {
        Self {
            assets_storage: s.assets_storage.clone(),
            forms_registry: s.forms_registry.clone(),
        }
    }
}

/// `GET /app/forms/:file` — download one blank form. `:file` is
/// `<form_code>.pdf`; anything else is a 404.
pub async fn download_get(
    State(state): State<GovFormsState>,
    Path(file): Path<String>,
) -> Response {
    let Some(form_code) = file.strip_suffix(".pdf") else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let Some(form) = state
        .forms_registry
        .iter()
        .find(|f| f.code == form_code)
        .cloned()
    else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let blank = match state.assets_storage.get(form.object_path).await {
        Ok(blank) => blank,
        Err(cloud::StorageError::NotFound(_)) => {
            tracing::error!(
                form_code,
                object_path = form.object_path,
                "gov_forms: blank missing from the assets bucket — run `navigator forms sync`"
            );
            return (StatusCode::BAD_GATEWAY, "blank unavailable").into_response();
        }
        Err(e) => {
            tracing::error!(error = %e, form_code, "gov_forms: assets storage read failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response();
        }
    };
    if let Err(e) = form.verify(&blank.bytes) {
        tracing::error!(error = %e, form_code, "gov_forms: blank fails its sha256 pin");
        return (StatusCode::BAD_GATEWAY, "blank fails integrity pin").into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}.pdf\"", form.code),
            ),
        ],
        blank.bytes,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::{download_get, GovFormsState};
    use axum::extract::{Path, State};
    use axum::http::StatusCode;
    use std::sync::Arc;

    async fn fs_storage(tag: &str) -> Arc<dyn cloud::StorageService> {
        Arc::new(
            cloud::FsStorage::new(std::env::temp_dir().join(format!(
                "navigator-gov-forms-{tag}-{}",
                uuid::Uuid::new_v4()
            )))
            .await
            .unwrap(),
        )
    }

    async fn state_with_staged_blanks() -> GovFormsState {
        let assets_storage = fs_storage("staged").await;
        let forms_registry = crate::test_support::stage_blank_forms(assets_storage.as_ref()).await;
        GovFormsState {
            assets_storage,
            forms_registry,
        }
    }

    #[tokio::test]
    async fn the_admin_state_lends_its_assets_bucket_and_registry() {
        use axum::extract::FromRef as _;
        store::test_support::with_native_application_fixture(|db, _| async move {
            let admin = crate::expense_forms::tests::admin_state(db).await;
            let state = GovFormsState::from_ref(&admin);
            assert!(Arc::ptr_eq(&state.forms_registry, &admin.forms_registry));
            assert!(Arc::ptr_eq(&state.assets_storage, &admin.assets_storage));
        })
        .await;
    }

    #[tokio::test]
    async fn downloads_a_pull_verified_blank_as_pdf() {
        let state = state_with_staged_blanks().await;
        let resp = download_get(State(state), Path("nv__llc_formation.pdf".into())).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let headers = resp.headers();
        assert_eq!(headers["content-type"], "application/pdf");
        assert!(headers["content-disposition"]
            .to_str()
            .unwrap()
            .contains("nv__llc_formation.pdf"));
    }

    #[tokio::test]
    async fn unknown_codes_and_non_pdf_paths_404() {
        let state = state_with_staged_blanks().await;
        for file in ["nv__annual_list.pdf", "nv__llc_formation", "x.exe"] {
            let resp = download_get(State(state.clone()), Path(file.into())).await;
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{file}");
        }
    }

    #[tokio::test]
    async fn a_missing_bucket_object_is_a_loud_502_not_a_fallback() {
        // Registry pins exist, but nothing was staged in the bucket.
        let state = GovFormsState {
            assets_storage: fs_storage("empty").await,
            forms_registry: Arc::new(forms::registry().unwrap()),
        };
        let resp = download_get(State(state), Path("nv__llc_formation.pdf".into())).await;
        assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn bytes_failing_the_pin_are_refused() {
        let assets_storage = fs_storage("tampered").await;
        // Stage bytes at the right key that do NOT match the repo pin —
        // a silent re-vendor. The download must refuse to serve them.
        let form = forms::get("nv__llc_formation").unwrap().unwrap();
        assets_storage
            .put(form.object_path, b"%PDF-1.5 re-vendored", "application/pdf")
            .await
            .unwrap();
        let state = GovFormsState {
            assets_storage,
            forms_registry: Arc::new(forms::registry().unwrap()),
        };
        let resp = download_get(State(state), Path("nv__llc_formation.pdf".into())).await;
        assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn the_forms_page_lists_a_lawyers_notations_and_the_blanks_they_fill() {
        use axum::body::{to_bytes, Body};
        use axum::http::{header, Request};
        use store::persons::{NewPerson, Role};
        use tower::ServiceExt as _;
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let project =
                store::test_support::seed_project_on_firm(&db, None, "Synthetic forms matter")
                    .await;
            let lawyer = store::persons::create(
                &db,
                &NewPerson::with_role(
                    "Synthetic forms lawyer",
                    format!("forms-{}@example.test", uuid::Uuid::new_v4()),
                    Role::Lawyer,
                ),
            )
            .await
            .unwrap();
            store::projects::add_participation(&db, project.id, lawyer.id, "lawyer")
                .await
                .unwrap();
            store::test_support::seed_project_notation(&db, project.id, lawyer.id, Some("memo"))
                .await;
            let app = crate::router(crate::test_support::app_state(db.clone()).await);
            // The renderer reads the application database through the request's own pool.
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let page = |uri: &str, authorization: String| {
                let request = Request::get(uri)
                    .header(header::AUTHORIZATION, authorization)
                    .extension(pg.clone())
                    .body(Body::empty())
                    .unwrap();
                let app = app.clone();
                async move {
                    let response = app.oneshot(request).await.unwrap();
                    let status = response.status();
                    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                    (status, String::from_utf8(body.to_vec()).unwrap())
                }
            };
            let as_lawyer =
                || crate::test_support::bearer_header_with_person(Role::Lawyer, lawyer.id);

            let (status, html) = page("/app/forms", as_lawyer()).await;
            assert_eq!(status, StatusCode::OK, "{html}");
            assert!(html.contains("Estate Plan"), "{html}");
            assert!(html.contains("Shared catalog"), "{html}");
            assert!(
                html.contains(&format!("/app/projects/{}/documents", project.code)),
                "{html}"
            );

            let (status, html) = page("/app/forms?v=blank&j=NV&q=llc", as_lawyer()).await;
            assert_eq!(status, StatusCode::OK, "{html}");
            assert!(html.contains("/app/forms/nv__llc_formation.pdf"), "{html}");
            assert!(!html.contains("Estate Plan"), "{html}");
        })
        .await;
    }

    #[tokio::test]
    async fn an_unreadable_bucket_object_is_a_server_error() {
        let state = GovFormsState {
            assets_storage: fs_storage("unreadable").await,
            forms_registry: Arc::new(forms::registry().unwrap()),
        };
        let form = state
            .forms_registry
            .iter()
            .find(|form| form.code == "nv__llc_formation");
        // A folder where the object belongs cannot be read as one.
        let nested = format!("{}.bin/nested", form.unwrap().object_path);
        state
            .assets_storage
            .put(&nested, b"x", "text/plain")
            .await
            .unwrap();
        let resp = download_get(State(state), Path("nv__llc_formation.pdf".into())).await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
