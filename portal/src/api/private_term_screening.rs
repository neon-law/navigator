//! Blinded publication check for authenticated Navigator source contributors.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    Extension, Json,
};
use model::private_term_screening::{self as screening, Request, Response};
use serde::Deserialize;
use uuid::Uuid;

use super::{private_terms_for_project, ApiError, ApiState, AuthedSession};
use crate::session::SessionSource;

const REPOSITORY: &str = "neon-law/navigator";
const WINDOW: Duration = Duration::from_mins(5);
const POINTS_PER_WINDOW: usize = screening::MAX_CHECK_CANDIDATES;

#[derive(Deserialize)]
struct Repository {
    full_name: String,
    archived: bool,
    permissions: Option<Permissions>,
}

#[derive(Deserialize)]
struct Permissions {
    push: bool,
}

impl Repository {
    fn permits_push(&self) -> bool {
        self.full_name == REPOSITORY
            && !self.archived
            && self
                .permissions
                .as_ref()
                .is_some_and(|permissions| permissions.push)
    }
}

async fn verify_push_access(headers: &HeaderMap, github_api: &str) -> Result<(), ApiError> {
    let credential = headers
        .get("x-navigator-screening-github-token")
        .and_then(|value| value.to_str().ok())
        .ok_or(ApiError::Forbidden)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| ApiError::Forbidden)?;
    let response = client
        .get(format!("{github_api}/repos/{REPOSITORY}"))
        .header(reqwest::header::USER_AGENT, "Navigator pre-filing check")
        .bearer_auth(credential)
        .send()
        .await
        .map_err(|_| ApiError::Forbidden)?;
    if !response.status().is_success() {
        return Err(ApiError::Forbidden);
    }
    let repository: Repository = response.json().await.map_err(|_| ApiError::Forbidden)?;
    if !repository.permits_push() {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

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
    headers: HeaderMap,
    brand: Option<Extension<views::brand::BrandKey>>,
    Json(request): Json<Request>,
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
    static BUDGET: LazyLock<Budget> = LazyLock::new(Budget::default);
    if !BUDGET.consume(person, request.candidates.len().max(1024), Instant::now()) {
        return Ok((StatusCode::TOO_MANY_REQUESTS, Json(None)));
    }
    verify_push_access(&headers, "https://api.github.com").await?;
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
    match tokio::task::spawn_blocking(move || {
        screening::evaluate(&request.candidates, &terms, unresolved)
    })
    .await
    {
        Ok(Ok(response)) => Ok((StatusCode::OK, Json(Some(response)))),
        Ok(Err(_)) => Ok((StatusCode::BAD_REQUEST, Json(None))),
        Err(_) => Ok((StatusCode::SERVICE_UNAVAILABLE, Json(None))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requires_source_repository_push_permission_for_every_firm_role() {
        use store::persons::Role::{Admin, Clerk, Client, Lawyer, Owner};
        for role in [Admin, Clerk, Lawyer, Owner] {
            assert!(has_screening_role(role));
        }
        assert!(!has_screening_role(Client));
        for (repo, archived, permissions, allowed) in [
            (REPOSITORY, false, json!({"push": true}), true),
            (REPOSITORY, true, json!({"push": true}), false),
            (REPOSITORY, false, json!({"push": false}), false),
            (REPOSITORY, false, json!(null), false),
            ("other/navigator", false, json!({"push": true}), false),
        ] {
            let repository: Repository = serde_json::from_value(json!({
                "full_name": repo, "archived": archived, "permissions": permissions
            }))
            .unwrap();
            assert_eq!(repository.permits_push(), allowed);
        }
    }

    #[tokio::test]
    async fn verifies_the_bearer_credential_at_the_source_repository() {
        use wiremock::{
            matchers::{header, method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let github = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/repos/{REPOSITORY}")))
            .and(header("authorization", "Bearer synthetic-source-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "full_name": REPOSITORY, "archived": false, "permissions": {"push": true}
            })))
            .expect(1)
            .mount(&github)
            .await;
        let mut headers = HeaderMap::new();
        assert!(verify_push_access(&headers, &github.uri()).await.is_err());
        headers.insert(
            "x-navigator-screening-github-token",
            "synthetic-source-token".parse().unwrap(),
        );
        assert!(verify_push_access(&headers, &github.uri()).await.is_ok());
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
    }
}
