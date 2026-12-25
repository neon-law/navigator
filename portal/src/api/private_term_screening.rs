//! Blinded publication check for a firm-role Navigator CLI session.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use axum::{extract::State, http::StatusCode, Extension, Json};
use model::private_term_screening::{self as screening, Request, Response};
use uuid::Uuid;

use super::{private_terms_for_project, ApiError, ApiState, AuthedSession};
use crate::session::SessionSource;

const WINDOW: Duration = Duration::from_mins(5);
const POINTS_PER_WINDOW: usize = screening::MAX_CHECK_CANDIDATES;
static BUDGET: LazyLock<Budget> = LazyLock::new(Budget::default);

#[derive(Default)]
struct Budget(Mutex<HashMap<Uuid, (Instant, usize)>>);

impl Budget {
    fn consume(&self, person: Uuid, points: usize, now: Instant) -> bool {
        let Ok(mut buckets) = self.0.lock() else {
            return false;
        };
        buckets.retain(|_, (started, _)| now.duration_since(*started) < WINDOW);
        let (_, used) = buckets.entry(person).or_insert((now, 0));
        let total = used.saturating_add(points);
        if total > POINTS_PER_WINDOW {
            return false;
        }
        *used = total;
        true
    }
}

fn has_screening_role(role: store::persons::Role) -> bool {
    use store::persons::Role::{Admin, Clerk, Lawyer, Owner};
    matches!(role, Clerk | Lawyer | Admin | Owner)
}

pub(super) async fn screen(
    State(state): State<ApiState>,
    AuthedSession(session): AuthedSession,
    brand: Option<Extension<views::brand::BrandKey>>,
    Json(request): Json<Request>,
) -> Result<(StatusCode, Json<Option<Response>>), ApiError> {
    screen_at(&state, &session, brand, request).await
}

async fn screen_at(
    state: &ApiState,
    session: &crate::session::SessionData,
    brand: Option<Extension<views::brand::BrandKey>>,
    request: Request,
) -> Result<(StatusCode, Json<Option<Response>>), ApiError> {
    let person = session.person_id.ok_or(ApiError::Forbidden)?;
    if session.source != SessionSource::Cli
        || session.scope.is_some()
        || !has_screening_role(session.role)
    {
        return Err(ApiError::Forbidden);
    }
    let current = store::persons::find_by_id(&state.application_store, person)
        .await
        .map_err(|_| ApiError::Forbidden)?
        .ok_or(ApiError::Forbidden)?;
    if current.role != session.role {
        return Err(ApiError::Forbidden);
    }
    if !(1..=screening::BATCH_SIZE).contains(&request.candidates.len())
        || request.projects.len() > 256
    {
        return Ok((StatusCode::BAD_REQUEST, Json(None)));
    }
    if !BUDGET.consume(person, request.candidates.len().max(1024), Instant::now()) {
        return Ok((StatusCode::TOO_MANY_REQUESTS, Json(None)));
    }
    let mut visible = crate::client_portal::access()
        .visible_projects(&state.application_store, Some(person), current.role)
        .await
        .map_err(|_| ApiError::Forbidden)?;
    if !request.projects.is_empty() {
        for code in &request.projects {
            if visible
                .iter()
                .filter(|project| project.code == code.trim())
                .count()
                != 1
            {
                return Err(ApiError::NotFound);
            }
        }
        visible.retain(|project| {
            request
                .projects
                .iter()
                .any(|code| project.code == code.trim())
        });
    }
    let public_host = brand.is_some_and(|Extension(brand)| brand.is_guieb_shook());
    let mut terms = std::collections::HashSet::new();
    let mut unresolved = 0;
    for project in visible {
        let result = private_terms_for_project(&state.application_store, project)
            .await
            .map_err(|_| ())
            .and_then(|terms| terms.screening_terms(public_host).map_err(|_| ()));
        match result {
            Ok(resolved) => terms.extend(resolved),
            Err(()) => unresolved += 1,
        }
    }
    let evaluated = tokio::task::spawn_blocking(move || {
        screening::evaluate(&request.candidates, &terms, unresolved).ok()
    });
    Ok(evaluation(evaluated.await))
}

/// The answer to a finished batch: `400` when a candidate is not a valid point, `503` when the evaluation stopped.
fn evaluation(
    evaluated: Result<Option<Response>, tokio::task::JoinError>,
) -> (StatusCode, Json<Option<Response>>) {
    match evaluated {
        Ok(Some(response)) => (StatusCode::OK, Json(Some(response))),
        Ok(None) => (StatusCode::BAD_REQUEST, Json(None)),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, Json(None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_for_every_firm_role_and_never_a_client() {
        use store::persons::Role::{Admin, Clerk, Client, Lawyer, Owner};
        for role in [Admin, Clerk, Lawyer, Owner] {
            assert!(has_screening_role(role));
        }
        assert!(!has_screening_role(Client));
    }

    #[test]
    fn budgets_evaluated_points_by_person() {
        let budget = Budget::default();
        let first = Uuid::new_v4();
        let other = Uuid::new_v4();
        let now = Instant::now();
        assert!(budget.consume(first, POINTS_PER_WINDOW, now));
        assert!(!budget.consume(first, 1, now));
        assert!(budget.consume(other, 1, now));
        assert!(budget.consume(first, 1, now + WINDOW));

        // A budget a stopped thread left unreadable admits no one.
        let broken = std::sync::Arc::new(Budget::default());
        let holder = broken.clone();
        std::thread::spawn(move || {
            let _held = holder.0.lock();
            panic!("synthetic stop");
        })
        .join()
        .unwrap_err();
        assert!(!broken.consume(first, 1, now));
    }

    #[tokio::test]
    async fn a_stopped_evaluation_is_unavailable_and_screens_nothing() {
        let stopped = tokio::spawn(std::future::pending());
        stopped.abort();
        let (status, Json(body)) = evaluation(stopped.await);
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(body.is_none());
    }

    #[tokio::test]
    async fn screens_a_cli_batch_against_only_the_named_visible_projects() {
        use base64::Engine as _;
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (project, mut session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "screening matter",
                "screening-lawyer@example.com",
            )
            .await;
            let state = crate::expense_forms::tests::api_state(db).await;
            // The Ristretto255 base point is a valid blinded element.
            let point = base64::engine::general_purpose::STANDARD.encode(
                hex::decode("e2f2ae0a6abc4e71a884a961c500515f58e30b6aa582dd8db6a65945e08d2d76")
                    .unwrap(),
            );
            let request = |projects: &[&str], candidates: &[&str]| Request {
                projects: projects.iter().map(ToString::to_string).collect(),
                candidates: candidates.iter().map(ToString::to_string).collect(),
            };
            let screen = |session: crate::session::SessionData, request: Request| {
                let state = &state;
                async move { screen_at(state, &session, None, request).await }
            };

            let browser = screen(session.clone(), request(&[], &[&point])).await;
            assert!(matches!(browser, Err(ApiError::Forbidden)));
            let mounted = super::screen(
                State(state.clone()),
                AuthedSession(session.clone()),
                None,
                Json(request(&[], &[&point])),
            )
            .await;
            assert!(matches!(mounted, Err(ApiError::Forbidden)));
            session.source = SessionSource::Cli;
            let mut elevated = session.clone();
            elevated.role = store::persons::Role::Admin;
            assert!(matches!(
                screen(elevated, request(&[], &[&point])).await,
                Err(ApiError::Forbidden)
            ));
            let (status, Json(body)) = screen(session.clone(), request(&[], &[])).await.unwrap();
            assert_eq!((status, body.is_none()), (StatusCode::BAD_REQUEST, true));
            assert!(matches!(
                screen(session.clone(), request(&["no-such-matter"], &[&point])).await,
                Err(ApiError::NotFound)
            ));
            let (status, Json(body)) = screen(session.clone(), request(&[], &["not-a-point"]))
                .await
                .unwrap();
            assert_eq!((status, body.is_none()), (StatusCode::BAD_REQUEST, true));

            let named = format!(" {} ", project.code);
            let (status, Json(body)) = screen(session.clone(), request(&[&named], &[&point]))
                .await
                .unwrap();
            assert_eq!(status, StatusCode::OK);
            let body = body.expect("an evaluated batch");
            assert_eq!(body.evaluations.len(), 1);
            assert!(!body.term_outputs.is_empty() || body.unresolved_projects == 1);

            // A matter whose terms cannot be read is counted, never passed over.
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            store::test_support::hide_table(&pg, "project_reference").await;
            let unread = screen(session.clone(), request(&[&named], &[&point])).await;
            store::test_support::restore_table(&pg, "project_reference").await;
            let (status, Json(body)) = unread.unwrap();
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body.map(|body| body.unresolved_projects), Some(1));

            let person = session.person_id.unwrap();
            while BUDGET.consume(person, 1, Instant::now()) {}
            let (status, Json(body)) = screen(session.clone(), request(&[], &[&point]))
                .await
                .unwrap();
            assert_eq!(
                (status, body.is_none()),
                (StatusCode::TOO_MANY_REQUESTS, true)
            );
        })
        .await;
    }
}
