//! `GET /app/api/retainers`: every retainer revision the caller's Firms
//! publish, with its effective date and flat fee, and the open Projects
//! whose engagement pins it (LAW-666). The pin is read from each Notation's
//! compiled Template snapshot, which never resolves the library again, so a
//! later revision leaves an executed engagement listed where it was signed.

use std::collections::{BTreeMap, BTreeSet};

use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use uuid::Uuid;

use super::{ApiError, ApiState, LawyerSession};

/// One Notation pinned to a revision.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) struct ProjectPin {
    pub project: String,
    /// `key@n`, `key@n <variant>`, or `key@n override`.
    pub pin: String,
    pub notation: String,
}

/// One revision of a Brand retainer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RevisionUsage {
    /// `key@n`.
    pub source: String,
    /// `None` when no Firm Library the caller reaches publishes it.
    pub effective: Option<chrono::NaiveDate>,
    pub flat_fee_usd: Option<u64>,
    /// The highest active revision of its key.
    pub current: bool,
    pub retired: bool,
    /// Named variants of this revision.
    pub variants: Vec<String>,
    pub projects: Vec<ProjectPin>,
}

/// The participation-scoped report.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct RetainerUsage {
    pub revisions: Vec<RevisionUsage>,
    /// Templates whose body could not be read, so their pins are unknown.
    pub unreadable_templates: usize,
}

/// Join the published revisions with the pins read from open Projects.
pub(crate) fn report(
    library: &[rules::retainers::Revision],
    pins: Vec<(rules::retainers::Pin, ProjectPin)>,
) -> Vec<RevisionUsage> {
    let mut revisions = BTreeMap::<(String, i32), RevisionUsage>::new();
    let mut current = BTreeMap::<&str, i32>::new();
    for revision in library {
        if revision.variant.is_none() && revision.retired_at.is_none() {
            let latest = current.entry(&revision.key).or_insert(revision.version);
            *latest = (*latest).max(revision.version);
        }
    }
    for revision in library {
        let entry = revisions
            .entry((revision.key.clone(), revision.version))
            .or_insert_with(|| RevisionUsage {
                source: format!("{}@{}", revision.key, revision.version),
                effective: Some(revision.effective),
                flat_fee_usd: None,
                current: current.get(revision.key.as_str()) == Some(&revision.version),
                retired: revision.retired_at.is_some(),
                variants: Vec::new(),
                projects: Vec::new(),
            });
        match &revision.variant {
            Some(variant) => entry.variants.push(variant.clone()),
            None => entry.flat_fee_usd = Some(revision.terms.flat_fee_usd),
        }
    }
    for (pin, project) in pins {
        let Some((key, version)) = pin
            .source
            .split_once('@')
            .and_then(|(key, version)| Some((key.to_string(), version.parse().ok()?)))
        else {
            continue;
        };
        revisions
            .entry((key, version))
            .or_insert_with(|| RevisionUsage {
                source: pin.source.clone(),
                effective: None,
                flat_fee_usd: None,
                current: false,
                retired: false,
                variants: Vec::new(),
                projects: Vec::new(),
            })
            .projects
            .push(project);
    }
    revisions
        .into_values()
        .map(|mut revision| {
            revision.projects.sort();
            revision.variants.sort();
            revision
        })
        .collect()
}

/// The retainer revisions among a Firm Library's clauses.
fn retainer_revisions(
    clauses: Vec<rules::clauses::LibraryClause>,
) -> Vec<rules::retainers::Revision> {
    clauses
        .into_iter()
        .filter_map(|clause| clause.retainer.map(|revision| *revision))
        .collect()
}

pub(super) async fn retainer_usage(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
) -> Result<Response, ApiError> {
    if lawyer.0.scope.is_some() {
        return Ok(axum::http::StatusCode::FORBIDDEN.into_response());
    }
    let db = &state.application_store;
    let projects = store::access::visible_projects_as_lawyer(db, lawyer.0.person_id, lawyer.0.role)
        .await
        .map_err(ApiError::Db)?
        .into_iter()
        .filter(|project| project.status == "open")
        .map(|project| (project.id, project))
        .collect::<BTreeMap<_, _>>();
    let mut library = Vec::new();
    for firm in projects
        .values()
        .filter_map(|project| project.firm_id)
        .collect::<BTreeSet<Uuid>>()
    {
        match store::firm_library::clauses_from_forgejo(db, firm).await {
            Ok(clauses) => library.extend(retainer_revisions(clauses)),
            Err(error) => tracing::warn!(%firm, %error, "retainer usage: Firm Library unreadable"),
        }
    }
    let ids: Vec<_> = projects.keys().copied().collect();
    let notations = if ids.is_empty() {
        Vec::new()
    } else {
        store::notations::list_by_projects(db, &ids)
            .await
            .map_err(|error| ApiError::Db(error.to_string()))?
    };
    let mut snapshots = BTreeMap::<Uuid, Option<rules::retainers::Pin>>::new();
    let mut unreadable_templates = 0;
    let mut pins = Vec::new();
    for notation in notations {
        if let std::collections::btree_map::Entry::Vacant(slot) =
            snapshots.entry(notation.template_id)
        {
            let template = store::templates::find_by_id(db, notation.template_id)
                .await
                .map_err(|error| ApiError::Db(error.to_string()))?;
            let body = match template {
                Some(template) => store::templates::body(db, &state.storage, &template)
                    .await
                    .map_err(|_| unreadable_templates += 1)
                    .ok(),
                None => None,
            };
            slot.insert(body.as_deref().and_then(rules::retainers::pinned));
        }
        let (Some(Some(pin)), Some(project)) = (
            snapshots.get(&notation.template_id),
            projects.get(&notation.project_id),
        ) else {
            continue;
        };
        pins.push((
            pin.clone(),
            ProjectPin {
                project: project.code.clone(),
                pin: pin.label(),
                notation: notation.id.to_string(),
            },
        ));
    }
    let usage = RetainerUsage {
        revisions: report(&library, pins),
        unreadable_templates,
    };
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(usage)).into_response())
}

#[cfg(test)]
mod tests {
    use super::{report, ProjectPin};

    const LIBRARY: &str = r"
sample_divorce_retainer@1:
  effective: 2026-01-01
  flat_fee_usd: 1500
  installments: [{amount_usd: 1500, due: on signing}]
  scope: An uncontested dissolution.
  refund: Any unearned part of the fee is refunded.
  body: 'The flat fee is {{flat_fee}}. {{refund}}'
sample_divorce_retainer@2:
  effective: 2026-06-01
  flat_fee_usd: 2500
  installments: [{amount_usd: 2500, due: on signing}]
  scope: An uncontested dissolution.
  refund: Any unearned part of the fee is refunded.
  variants:
    negotiation:
      flat_fee_usd: 1
      installments: [{amount_usd: 1, due: on signing}]
  body: 'The flat fee is {{flat_fee}}. {{refund}}'
";

    fn pin(source: &str, project: &str) -> (rules::retainers::Pin, ProjectPin) {
        let pin = rules::retainers::Pin {
            source: source.into(),
            ..rules::retainers::Pin::default()
        };
        let label = pin.label();
        (
            pin,
            ProjectPin {
                project: project.into(),
                pin: label,
                notation: format!("{project}-notation"),
            },
        )
    }

    #[test]
    fn a_published_revision_leaves_the_signed_project_on_its_own_revision() {
        let second = rules::retainers::parse_library(LIBRARY).unwrap();
        let usage = report(
            &second,
            vec![pin("sample_divorce_retainer@2", "sample-matter")],
        );
        assert_eq!(usage.len(), 2);
        assert!(usage[1].current);
        assert_eq!(usage[1].variants, ["negotiation"]);
        assert_eq!(usage[1].flat_fee_usd, Some(2500));

        let third = rules::retainers::parse_library(&format!(
            "{LIBRARY}sample_divorce_retainer@3:\n  effective: 2027-01-01\n  flat_fee_usd: 3000\n  \
             installments: [{{amount_usd: 3000, due: on signing}}]\n  scope: An uncontested dissolution.\n  \
             refund: Any unearned part of the fee is refunded.\n  body: 'The flat fee is {{{{flat_fee}}}}. {{{{refund}}}}'\n"
        ))
        .unwrap();
        let usage = report(
            &third,
            vec![pin("sample_divorce_retainer@2", "sample-matter")],
        );
        let sources: Vec<_> = usage
            .iter()
            .map(|revision| revision.source.as_str())
            .collect();
        assert_eq!(
            sources,
            [
                "sample_divorce_retainer@1",
                "sample_divorce_retainer@2",
                "sample_divorce_retainer@3"
            ]
        );
        assert!(!usage[1].current && usage[2].current);
        assert_eq!(usage[1].projects[0].project, "sample-matter");
        assert!(usage[2].projects.is_empty());
    }

    async fn api_state(db: store::application_store::ApplicationStore) -> super::ApiState {
        let app = crate::test_support::app_state(db).await;
        super::ApiState {
            jev: None,
            application_store: app.application_store,
            email: app.email,
            bootstrap_owner_email: app.bootstrap_owner_email,
            bootstrap_company: "Synthetic Firm".into(),
            questionnaire_runtime: app.questionnaire_runtime,
            storage: app.storage,
            workflow_runtime: app.workflow_runtime,
            assets_storage: app.assets_storage,
            forms_registry: app.forms_registry,
            signature_provider: app.signature_provider,
            contract_reviewer: app.contract_reviewer,
            integration_providers: app.integration_providers,
            billing_provider: app.billing_provider,
            canonical_base_url: None,
        }
    }

    fn lawyer(person: uuid::Uuid) -> super::LawyerSession {
        let mut session =
            crate::session::SessionData::fresh("lawyer", store::persons::Role::Lawyer);
        session.person_id = Some(person);
        super::LawyerSession(session)
    }

    /// The route reads each open Project's Notation snapshot and lists it under
    /// the revision its letter pinned; a CI-scoped session is refused.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One seeded matter, its pinned letter, and the scoped refusal.
    async fn the_route_lists_an_open_project_under_the_revision_its_letter_pinned() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let seeded = store::test_support::seed_notation(&db).await;
            let seeded = store::notations::find_by_id(&db, seeded)
                .await
                .unwrap()
                .unwrap();
            let state = api_state(db.clone()).await;
            let letter =
                include_str!("../../templates/notations/neon_law/onboarding__letter.md").replacen(
                    "kind: onboarding\n",
                    "kind: onboarding\nretainer: sample_divorce_retainer@2\n",
                    1,
                ) + "\n## Retainer\n\n{{> retainer}}\n";
            let template = store::template_source::persist_with_clauses(
                &db,
                &state.storage,
                store::templates::Scope::Project(seeded.project_id),
                "sample_onboarding",
                letter,
                "a".repeat(40),
                &rules::retainers::library_clauses(LIBRARY).unwrap(),
            )
            .await
            .unwrap()
            .template;
            let notation = store::notations::create(
                &db,
                &store::notations::NewNotation::new(
                    template.id,
                    seeded.person_id,
                    seeded.project_id,
                    "BEGIN",
                ),
            )
            .await
            .unwrap()
            .id;
            let project = store::projects::find_by_id(&db, seeded.project_id)
                .await
                .unwrap()
                .unwrap();
            let person = store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Retainer Lawyer",
                    format!("retainer-usage-{}@example.com", uuid::Uuid::now_v7()),
                    store::persons::Role::Lawyer,
                ),
            )
            .await
            .unwrap()
            .id;
            store::participation::add_participant(
                &db,
                &store::participation::AddParticipantCommand {
                    project_id: project.id,
                    person_id: person,
                    dri: store::participation::DriRequest::Unchanged,
                    actor: store::participation::DriActor::System,
                },
            )
            .await
            .unwrap();

            let response =
                super::retainer_usage(axum::extract::State(state.clone()), lawyer(person))
                    .await
                    .unwrap();
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            assert_eq!(
                response.headers()[axum::http::header::CACHE_CONTROL],
                "private, no-store"
            );
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let usage: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let pinned = usage["revisions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|revision| revision["source"] == "sample_divorce_retainer@2")
                .unwrap();
            assert_eq!(
                pinned["projects"],
                serde_json::json!([{
                    "project": project.code,
                    "pin": "sample_divorce_retainer@2",
                    "notation": notation.to_string(),
                }])
            );

            let mut scoped = lawyer(person);
            scoped.0.scope = Some(crate::session::SessionScope::Document(
                crate::session::DocumentScope {
                    project_id: project.id,
                    project_code: project.code.clone(),
                },
            ));
            let refused = super::retainer_usage(axum::extract::State(state), scoped)
                .await
                .unwrap();
            assert_eq!(refused.status(), axum::http::StatusCode::FORBIDDEN);
        })
        .await;
    }

    #[test]
    fn a_firm_library_answers_its_retainer_revisions_and_no_other_clause() {
        let mut clauses = rules::retainers::library_clauses(LIBRARY).unwrap();
        let mut plain = clauses[0].clone();
        plain.retainer = None;
        clauses.push(plain);
        let revisions = super::retainer_revisions(clauses);
        assert_eq!(revisions, rules::retainers::parse_library(LIBRARY).unwrap());
    }

    #[test]
    fn a_pin_no_reachable_library_publishes_is_still_reported() {
        let usage = report(&[], vec![pin("sample_divorce_retainer@4", "sample-matter")]);
        assert_eq!(usage[0].source, "sample_divorce_retainer@4");
        assert_eq!(usage[0].effective, None);
    }

    #[test]
    fn a_pin_without_a_revision_is_skipped_and_projects_sort() {
        let usage = report(
            &[],
            vec![
                pin("unversioned-source", "later-matter"),
                pin("sample_divorce_retainer@4", "zeta-matter"),
                pin("sample_divorce_retainer@4", "alpha-matter"),
            ],
        );
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].source, "sample_divorce_retainer@4");
        let projects: Vec<_> = usage[0]
            .projects
            .iter()
            .map(|project| project.project.as_str())
            .collect();
        assert_eq!(projects, ["alpha-matter", "zeta-matter"]);
    }

    /// Only a whole browser session reads the report, and a source it cannot
    /// read is reported as unknown rather than as an absent pin.
    #[tokio::test]
    async fn the_report_refuses_a_scoped_session_and_counts_unreadable_drafts() {
        use super::{retainer_usage, LawyerSession, State};
        use axum::http::StatusCode;
        store::test_support::with_native_application_fixture(|db, _| async move {
            let (firm, admin) = store::test_support::seed_firm_with_new_brand(&db, "usage").await;
            let project = store::test_support::seed_project_on_firm(&db, Some(firm), "Usage").await;
            store::projects::add_participation(&db, project.id, admin, "lawyer")
                .await
                .unwrap();
            store::test_support::seed_project_notation(&db, project.id, admin, None).await;
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let mut session =
                crate::session::SessionData::fresh("synthetic", store::persons::Role::Admin);
            session.person_id = Some(admin);
            // A deployment without Forgejo has no Library to read, which is not a failure.
            let logs = crate::test_tracing::capture_text();
            let read = retainer_usage(State(state.clone()), LawyerSession(session.clone())).await;
            assert_eq!(read.unwrap().status(), StatusCode::OK);
            assert!(!logs.text().contains("Firm Library unreadable"));
            drop(logs);
            // Nextest runs each test in its own process.
            let identity = tempfile::tempdir().unwrap();
            for (key, value) in [
                (
                    cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV,
                    "http://127.0.0.1:1",
                ),
                (
                    cloud::forgejo_organization::FORGEJO_IDENTITY_DIR,
                    identity.path().to_str().unwrap(),
                ),
            ] {
                std::env::set_var(key, value);
            }
            let logs = crate::test_tracing::capture_text();
            let read = retainer_usage(State(state.clone()), LawyerSession(session.clone()))
                .await
                .unwrap();
            assert!(logs.text().contains("Firm Library unreadable"));
            assert_eq!(read.status(), StatusCode::OK);
            let body = axum::body::to_bytes(read.into_body(), 4096).await.unwrap();
            let usage: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(usage["revisions"], serde_json::json!([]));
            assert_eq!(usage["unreadable_templates"], 1);

            session.scope = Some(crate::session::SessionScope::Document(
                crate::session::DocumentScope {
                    project_id: project.id,
                    project_code: project.code.clone(),
                },
            ));
            let refused = retainer_usage(State(state), LawyerSession(session))
                .await
                .unwrap();
            assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        })
        .await;
    }

    /// A lawyer with no matter reads an empty report, and a store that cannot
    /// answer is an error, never an empty report.
    #[tokio::test]
    async fn a_lawyer_without_matters_reads_none_and_a_lost_store_is_an_error() {
        use super::{retainer_usage, ApiError, LawyerSession};
        use axum::extract::State;
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Retained matter",
                "usage-lawyer@example.test",
            )
            .await;
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let read = |session| retainer_usage(State(state.clone()), LawyerSession(session));
            let mut stranger = session.clone();
            stranger.person_id = Some(uuid::Uuid::now_v7());
            let empty = read(stranger).await.unwrap();
            let body = axum::body::to_bytes(empty.into_body(), 4096).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["revisions"], serde_json::json!([]));

            let client = store::persons::create(
                &db,
                &store::persons::NewPerson::new("Sample Client", "usage-client@example.test"),
            )
            .await
            .unwrap();
            store::test_support::seed_project_notation(&db, project.id, client.id, None).await;
            assert!(read(session.clone()).await.is_ok());

            // Two letters on one Template read it once, and a Template that is gone pins nothing.
            let second =
                store::test_support::seed_project_notation(&db, project.id, client.id, None).await;
            for template in [
                "(SELECT template_id FROM notation WHERE id<>'{second}' LIMIT 1)".to_owned(),
                format!("'{}'", uuid::Uuid::now_v7()),
            ] {
                let retarget = format!(
                    "BEGIN; SET LOCAL session_replication_role=replica; \
                     UPDATE notation SET template_id={} WHERE id='{second}'; COMMIT",
                    template.replace("{second}", &second.to_string())
                );
                sqlx::raw_sql(sqlx::AssertSqlSafe(retarget))
                    .execute(pg.pool())
                    .await
                    .unwrap();
                let read = read(session.clone()).await.unwrap();
                let body = axum::body::to_bytes(read.into_body(), 4096).await.unwrap();
                let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(body["revisions"], serde_json::json!([]));
                assert_eq!(body["unreadable_templates"], 1);
            }
            for table in ["notation", "template"] {
                store::test_support::hide_table(&pg, table).await;
                let lost = read(session.clone()).await;
                store::test_support::restore_table(&pg, table).await;
                assert!(matches!(lost, Err(ApiError::Db(_))));
            }
        })
        .await;
    }
}
