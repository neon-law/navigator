//! Move a Document by proposing its Pointer's folder to the owning Project repository.
use super::{
    load_doc_for_project, project_document_lens, project_documents_path, AdminState, SessionData,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
    Extension, Form,
};
use cloud::forgejo_governance::{FileUpdate, GovernedForge, UpdateProposal};
use model::document_pointers::{DocumentPointer, Folder, MatterFolder};
use store::access::ProjectLens;
use uuid::Uuid;

#[derive(serde::Deserialize)]
pub(crate) struct MoveForm {
    from: String,
    folder: String,
}

type Failure = (StatusCode, &'static str);
const CHANGED: Failure = (
    StatusCode::CONFLICT,
    "The Document has changed. Refresh Documents before proposing a move.",
);
const ABSENT: Failure = (StatusCode::NOT_FOUND, "Document unavailable.");
const UNAVAILABLE: Failure = (
    StatusCode::SERVICE_UNAVAILABLE,
    "The Project repository could not complete the proposal. Refresh and try again.",
);

fn replacement(
    raw: &str,
    id: Uuid,
    sha: &str,
    from: &Folder,
    to: &Folder,
) -> Result<Option<String>, Failure> {
    let mut pointer = DocumentPointer::from_yaml(raw).map_err(|_| CHANGED)?;
    if pointer.current_version.asset_id != id
        || pointer.current_version.sha256 != sha
        || pointer.checkout_path.is_some()
    {
        return Err(CHANGED);
    }
    if &pointer.matter_folder() == to {
        return Ok(None);
    }
    if &pointer.matter_folder() != from {
        return Err(CHANGED);
    }
    pointer.folder = (!to.is(MatterFolder::for_kind(&pointer.kind))).then(|| to.clone());
    pointer.to_yaml().map(Some).map_err(|_| CHANGED)
}

pub(crate) async fn submit(
    State(state): State<AdminState>,
    Path((code, id)): Path<(String, Uuid)>,
    session: Option<Extension<SessionData>>,
    Form(form): Form<MoveForm>,
) -> Result<Response, Failure> {
    if !session.as_deref().is_some_and(|s| s.role.is_lawyer_tier()) {
        return Err(ABSENT);
    }
    let db = &state.application_store;
    let project = store::projects::find_by_code(db, &code)
        .await
        .map_err(|_| UNAVAILABLE)?
        .ok_or(ABSENT)?;
    if project_document_lens(&state, session.as_deref(), project.id)
        .await
        .map_err(|_| UNAVAILABLE)?
        != Some(ProjectLens::Lawyer)
    {
        return Err(ABSENT);
    }
    let asset = load_doc_for_project(&state, project.id, id, ProjectLens::Lawyer)
        .await
        .map_err(|_| UNAVAILABLE)?
        .ok_or(ABSENT)?;
    let current = asset.movable_folder().ok_or(CHANGED)?;
    let slug = asset.slug.as_deref().ok_or(CHANGED)?;
    let operative = store::assets::current(db, project.id, slug, store::assets::Lens::Lawyer)
        .await
        .map_err(|_| UNAVAILABLE)?;
    if operative.is_none_or(|row| row.id != id) {
        return Err(CHANGED);
    }
    let from = Folder::parse(&form.from).map_err(|_| CHANGED)?;
    let to = Folder::parse(form.folder.trim())
        .map_err(|_| (StatusCode::UNPROCESSABLE_ENTITY, "Choose a folder."))?;
    if current != from && current != to {
        return Err(CHANGED);
    }
    let forge = store::project_surfaces::forgejo_for_firm(
        db,
        project.firm_id,
        state.runtime_kms.as_ref(),
        |key| std::env::var(key).ok(),
    )
    .await
    .map_err(|_| UNAVAILABLE)?;
    if !project
        .repository_url
        .as_deref()
        .is_some_and(|url| forge.verify_repository_url(&code, url))
    {
        return Err((
            StatusCode::CONFLICT,
            "This Project needs its owning Firm’s Forgejo repository to propose a move.",
        ));
    }
    let message = propose_move(&forge, &code, slug, &asset, &from, &to).await?;
    let page = project_documents_path(db, project.id).await;
    let document_path = asset.documents_path();
    let directory = document_path
        .rsplit_once('/')
        .map_or("", |(directory, _)| directory);
    Ok(Redirect::to(&format!(
        "{page}?folder={}&flash={}",
        crate::admin::encode_query_value(directory),
        crate::admin::encode_query_value(&message)
    ))
    .into_response())
}

async fn propose_move(
    forge: &dyn GovernedForge,
    code: &str,
    slug: &str,
    asset: &store::assets::Asset,
    from: &Folder,
    to: &Folder,
) -> Result<String, Failure> {
    let path = format!("blobs/{slug}.yaml");
    let checkout = format!("Update this Project checkout to the merged main. From its root, run navigator project sync --only {path}");
    let raw = forge
        .read_file(code, &path)
        .await
        .map_err(|_| UNAVAILABLE)?
        .ok_or(CHANGED)?;
    let message = if let Some(content) = replacement(&raw, asset.id, &asset.sha256_hex, from, to)? {
        // An unrelated main commit must not duplicate a pending request. Reconciliation
        // updates the asset timestamp, so a later move can revisit a former folder.
        let key = model::documents::sha256_hex(
            format!("{}\n{path}\n{raw}\n{content}", asset.updated_at).as_bytes(),
        );
        let branch = format!("navigator/move-document/{key}");
        let title = format!("Move {slug} to {}", to.as_str());
        let update = FileUpdate {
            branch: &branch,
            path: &path,
            content: &content,
            expected_content: Some(&raw),
            message: &title,
            title: &title,
            body: &checkout,
        };
        match forge.propose_file_update(code, &update).await {
            Ok(UpdateProposal::Opened | UpdateProposal::Pending) => {
                "Move proposed. Wait for the Project repository to merge it."
            }
            Ok(UpdateProposal::Declined) => {
                return Err((
                    StatusCode::CONFLICT,
                    "The earlier move proposal is closed. Review it in the Project repository.",
                ));
            }
            Err(error) => return Err(proposal_failure(asset.id, &error)),
        }
    } else {
        "The Pointer already names this folder."
    };
    Ok(format!("{message} {checkout}"))
}

/// A Pointer edited on main since it was read is a conflict. Any other failure can be retried.
fn proposal_failure(id: Uuid, error: &anyhow::Error) -> Failure {
    if error.is::<model::forgejo_governance::SourceChanged>() {
        return CHANGED;
    }
    tracing::warn!(%id, %error, "Project Document move proposal failed");
    UNAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pointer_changed_during_the_proposal_is_a_conflict() {
        let changed = anyhow::Error::from(model::forgejo_governance::SourceChanged);
        assert_eq!(proposal_failure(Uuid::nil(), &changed), CHANGED);
        let other = anyhow::anyhow!("synthetic");
        assert_eq!(proposal_failure(Uuid::nil(), &other), UNAVAILABLE);
    }

    #[tokio::test]
    async fn move_form_requires_csrf_and_the_lawyer_side_of_the_documents_project() {
        use axum::{body::Body, http::Request, Router};
        use store::persons::{NewPerson, Role};
        use tower::ServiceExt as _;

        async fn post(app: &Router, code: &str, id: Uuid, token: &str, csrf: &str) -> StatusCode {
            post_move(
                app,
                code,
                id,
                token,
                &format!("_csrf={csrf}&from=Work+Product&folder=..%2FOutside"),
            )
            .await
        }
        async fn post_move(
            app: &Router,
            code: &str,
            id: Uuid,
            token: &str,
            body: &str,
        ) -> StatusCode {
            let request = Request::builder()
                .method("POST")
                .uri(format!("/app/projects/{code}/documents/{id}/move"))
                .header(
                    "cookie",
                    format!("{}={token}", crate::session::SESSION_COOKIE_NAME),
                )
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body.to_owned()))
                .unwrap();
            app.clone().oneshot(request).await.unwrap().status()
        }
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let project = store::test_support::seed_project(&db, "Synthetic Move").await;
            let other = store::test_support::seed_project(&db, "Other Synthetic Project").await;
            let asset = store::test_support::seed_body_asset(&db, b"synthetic memo").await;
            sqlx::query("UPDATE asset SET project_id=$1, slug='memo.pdf', filename='memo.pdf', kind='memo' WHERE id=$2")
                .bind(project.id).bind(asset).execute(pg.pool()).await.unwrap();
            let document = store::assets::find_by_id(&db, asset).await.unwrap().unwrap();
            let forge = cloud::FakeForge::new();
            cloud::ForgeService::ensure_repository(&forge, &project.code).await.unwrap();
            let pointer = format!("kind: memo\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: {asset}\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 14\n", document.sha256_hex);
            forge.set_file(&project.code, "blobs/memo.pdf.yaml", &pointer);
            let (from, to) = (Folder::from(MatterFolder::for_kind("memo")), Folder::from(MatterFolder::Engagement));
            let propose = || propose_move(&forge, &project.code, "memo.pdf", &document, &from, &to);
            for _ in 0..2 {
                assert!(propose().await.unwrap().contains("Move proposed"));
            }
            forge.set_file("unregistered-move", "blobs/memo.pdf.yaml", &pointer);
            assert_eq!(
                propose_move(&forge, "unregistered-move", "memo.pdf", &document, &from, &to).await,
                Err(UNAVAILABLE),
                "a repository that refuses the proposal is a retryable failure"
            );
            let branch = forge.update_pulls(&project.code).into_keys().next().unwrap();
            forge.close_update_pull(&project.code, &branch);
            assert_eq!(propose().await.unwrap_err().0, StatusCode::CONFLICT);
            let pulls = forge.update_pulls(&project.code);
            assert_eq!(pulls.len(), 1);
            let proposed = pulls.values().next().unwrap();
            assert_eq!(proposed.path, "blobs/memo.pdf.yaml");
            let parsed = DocumentPointer::from_yaml(&proposed.content).unwrap();
            assert_eq!(parsed.folder, Some(MatterFolder::Engagement.into()));
            assert_eq!(parsed.current_version.asset_id, asset);
            forge.set_file(&project.code, &proposed.path, &proposed.content);
            assert!(propose().await.unwrap().contains("already names this folder"));
            assert_eq!(forge.update_pulls(&project.code).len(), 1);
            let app = crate::test_support::on_neon_host(crate::router(crate::test_support::app_state(db.clone()).await));
            let sessions = crate::SessionStore::new(crate::test_support::TEST_SESSION_KEY);
            for (role, email, participation, expected) in [
                (Role::Client, "client@example.test", "client", StatusCode::NOT_FOUND),
                (Role::Lawyer, "lawyer-client@example.test", "client", StatusCode::NOT_FOUND),
                (Role::Lawyer, "lawyer@example.test", "lawyer", StatusCode::UNPROCESSABLE_ENTITY),
            ] {
                let person = store::test_support::ensure_person(&db, &NewPerson::with_role("Example", email, role)).await;
                let mut session = SessionData::fresh("document-move-test", role);
                session.person_id = Some(person.id);
                let token = sessions.encode(&session);
                assert_eq!(post(&app, &project.code, asset, &token, &session.csrf_token).await, StatusCode::NOT_FOUND);
                for id in [project.id, other.id] {
                    sqlx::query("INSERT INTO person_project_role(person_id,project_id,participation) VALUES ($1,$2,$3)")
                        .bind(person.id).bind(id).bind(participation).execute(pg.pool()).await.unwrap();
                }
                assert_eq!(post(&app, &project.code, asset, &token, &session.csrf_token).await, expected);
                if expected == StatusCode::UNPROCESSABLE_ENTITY {
                    let csrf = &session.csrf_token;
                    let home = from.as_str().replace(' ', "+");
                    for (body, status) in [
                        (format!("_csrf={csrf}&from=Costs&folder=Engagement"), StatusCode::CONFLICT),
                        (format!("_csrf={csrf}&from={home}&folder=Engagement"), StatusCode::SERVICE_UNAVAILABLE),
                    ] {
                        assert_eq!(post_move(&app, &project.code, asset, &token, &body).await, status, "{body}");
                    }
                }
                assert_eq!(post(&app, &other.code, asset, &token, &session.csrf_token).await, StatusCode::NOT_FOUND);
                assert_eq!(post(&app, &project.code, asset, &token, "invalid").await, StatusCode::FORBIDDEN);
            }
        }).await;
    }

    #[test]
    fn a_move_preserves_the_revision_and_retries_without_rewriting_it() {
        let id = Uuid::from_u128(1);
        let sha = "a".repeat(64);
        let raw = format!("kind: memo\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: {id}\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {sha}\n  size_bytes: 5\n");
        let default_folder = &Folder::from(MatterFolder::for_kind("memo"));
        let destination = &Folder::from(MatterFolder::Engagement);
        let moved = replacement(&raw, id, &sha, default_folder, destination)
            .unwrap()
            .unwrap();
        let mut expected = DocumentPointer::from_yaml(&raw).unwrap();
        expected.folder = Some(destination.clone());
        assert_eq!(DocumentPointer::from_yaml(&moved).unwrap(), expected);
        assert_eq!(
            replacement(&moved, id, &sha, default_folder, destination),
            Ok(None)
        );
        assert_eq!(
            replacement(
                &moved,
                id,
                &sha,
                default_folder,
                &MatterFolder::Costs.into()
            ),
            Err(CHANGED)
        );
        assert_eq!(
            replacement(&raw, Uuid::from_u128(2), &sha, default_folder, destination),
            Err(CHANGED)
        );
        assert_eq!(
            replacement(&raw, id, "obsolete", default_folder, destination),
            Err(CHANGED)
        );
        assert_eq!(
            replacement(
                &format!("{raw}checkout_path: provider/file.pdf\n"),
                id,
                &sha,
                default_folder,
                destination
            ),
            Err(CHANGED)
        );
        let restored = replacement(&moved, id, &sha, destination, default_folder)
            .unwrap()
            .unwrap();
        assert_eq!(
            DocumentPointer::from_yaml(&restored).unwrap(),
            DocumentPointer::from_yaml(&raw).unwrap()
        );
    }

    /// A move is proposed only on the owning Firm's own repository: a Project
    /// with none, or with another Firm's, is refused before any forge call.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One Project walks from no repository to a settled Pointer.
    async fn a_move_needs_the_owning_firms_recorded_repository() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, admin) = store::test_support::seed_firm_with_new_brand(&db, "mover").await;
            let project = store::test_support::seed_project_on_firm(&db, Some(firm), "Move").await;
            store::projects::add_participation(&db, project.id, admin, "lawyer")
                .await
                .unwrap();
            let mut session = SessionData::fresh("synthetic", store::persons::Role::Admin);
            session.person_id = Some(admin);
            let asset = store::test_support::seed_body_asset(&db, b"synthetic memo").await;
            sqlx::query("UPDATE asset SET project_id=$1, slug='memo.pdf', filename='memo.pdf', kind='memo' WHERE id=$2")
                .bind(project.id)
                .bind(asset)
                .execute(pg.pool())
                .await
                .unwrap();
            let slug = store::firms::find_by_id(&db, firm)
                .await
                .unwrap()
                .unwrap()
                .slug;
            let forge = wiremock::MockServer::start().await;
            let identity = tempfile::tempdir().unwrap();
            let directory = identity.path().join(firm.to_string());
            std::fs::create_dir_all(&directory).unwrap();
            let now = crate::session::now_unix_secs();
            let claims = serde_json::json!({
                "iss": "fixture", "sub": "fixture-workload", "aud": "forge-test",
                "iat": now, "exp": now + 600
            });
            let projected = URL_SAFE_NO_PAD.encode(claims.to_string());
            std::fs::write(
                directory.join("token"),
                format!("fixture.{projected}.fixture"),
            )
            .unwrap();
            let binding = serde_json::json!({
                "origin": forge.uri(), "issuer": "fixture", "subject": "fixture-workload",
                "audience": "forge-test"
            });
            std::fs::write(directory.join("binding.json"), binding.to_string()).unwrap();
            // Nextest runs each test in its own process.
            std::env::set_var(
                cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV,
                forge.uri(),
            );
            std::env::set_var(
                cloud::forgejo_organization::FORGEJO_IDENTITY_DIR,
                identity.path(),
            );
            let state = crate::expense_forms::tests::admin_state(db.clone()).await;
            let propose = || {
                submit(
                    State(state.clone()),
                    Path((project.code.clone(), asset)),
                    Some(Extension(session.clone())),
                    Form(MoveForm {
                        from: Folder::from(MatterFolder::for_kind("memo"))
                            .as_str()
                            .to_string(),
                        folder: "Engagement".into(),
                    }),
                )
            };
            for repository in [None, Some(format!("{}/another-firm/x", forge.uri()))] {
                sqlx::query("UPDATE project SET repository_url=$2 WHERE id=$1")
                    .bind(project.id)
                    .bind(repository)
                    .execute(pg.pool())
                    .await
                    .unwrap();
                assert_eq!(propose().await.unwrap_err().0, StatusCode::CONFLICT);
                assert!(forge.received_requests().await.unwrap().is_empty());
            }
            // The Firm's own repository is asked; one that does not answer is a retry.
            sqlx::query("UPDATE project SET repository_url=$2 WHERE id=$1")
                .bind(project.id)
                .bind(format!("{}/{slug}/{}", forge.uri(), project.code))
                .execute(pg.pool())
                .await
                .unwrap();
            // A Pointer the repository no longer holds has changed under the lawyer.
            assert_eq!(propose().await.unwrap_err().0, StatusCode::CONFLICT);
            wiremock::Mock::given(wiremock::matchers::any())
                .respond_with(wiremock::ResponseTemplate::new(500))
                .mount(&forge)
                .await;
            assert_eq!(
                propose().await.unwrap_err().0,
                StatusCode::SERVICE_UNAVAILABLE
            );
            // A Pointer already in the chosen folder opens no proposal.
            forge.reset().await;
            let sha = store::assets::find_by_id(&db, asset)
                .await
                .unwrap()
                .unwrap()
                .sha256_hex;
            let pointer = format!("kind: memo\nfolder: Engagement\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: {asset}\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {sha}\n  size_bytes: 14\n");
            wiremock::Mock::given(wiremock::matchers::method("GET"))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(pointer))
                .mount(&forge)
                .await;
            let moved = propose().await.unwrap();
            assert_eq!(moved.status(), StatusCode::SEE_OTHER);
            let page = crate::expense_forms::tests::location(&moved);
            assert!(page.contains("already%20names") || page.contains("already+names"));
            let requests = forge.received_requests().await.unwrap();
            assert!(requests.iter().all(|request| request.method.as_str() == "GET"));

            // A Document replaced by a later version is no longer the one to move.
            let later = store::test_support::seed_body_asset(&db, b"synthetic revision").await;
            sqlx::query("UPDATE asset SET project_id=$1, slug='memo.pdf', filename='memo.pdf', kind='memo' WHERE id=$2")
                .bind(project.id)
                .bind(later)
                .execute(pg.pool())
                .await
                .unwrap();
            assert_eq!(propose().await.unwrap_err(), CHANGED);
        })
        .await;
    }
}
