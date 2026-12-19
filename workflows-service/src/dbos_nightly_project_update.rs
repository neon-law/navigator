//! DBOS entry point for the nightly Project sweep.
//!
//! The existing tag operations remain the business logic. DBOS checkpoints the
//! roster and each (date, Project, tag) operation so a worker restart
//! resumes the same daily run.

use std::sync::Arc;

use chrono::Utc;
use dbos::{StepOptions, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use store::application_store::ApplicationStore;
use uuid::Uuid;
use workflows::SlackBot;

use crate::firm_slack::ProjectSlackBots;
use crate::nightly_project_update::{self as nightly, NightlyProjectUpdateReport, Tag, TagOutcome};

const WORKFLOW: &str = "NightlyProjectUpdate";
const MESSAGE_ATTEMPTS: u32 = 3;

pub type NightlyWorkflow = WorkflowRef<(), NightlyProjectUpdateReport, NightlyError>;
pub type TagWorkflow =
    WorkflowRef<crate::nightly_project_update::ProjectTagRequest, TagOutcome, NightlyError>;

#[derive(Clone)]
pub struct Providers {
    pub repository_forge: crate::nightly_project_update::repository::RepositoryForge,
    pub runtime_version: String,
    pub portal_origin: Option<String>,
}

#[derive(Debug, Clone, thiserror::Error, Serialize, Deserialize)]
pub enum NightlyError {
    #[error("nightly Project roster could not be read")]
    Roster,
    // A persisted delivery failure can still be present in an in-flight run.
    #[error("nightly Project update notice could not be delivered")]
    Notice,
    #[error("Project Calendar reconciliation failed while {0}")]
    Calendar(String),
    #[error("nightly Project workflow step failed")]
    Step,
    #[error("Project repository reconciliation could not complete")]
    RepositoryRetry,
}

fn repository_step_options() -> StepOptions<NightlyError> {
    StepOptions {
        max_attempts: 3,
        should_retry: Some(Arc::new(|error| {
            matches!(
                error,
                dbos::Error::Application(NightlyError::RepositoryRetry)
            )
        })),
        ..StepOptions::default()
    }
}

#[derive(Clone)]
pub struct Context {
    application_store: ApplicationStore,
    bots: Arc<dyn ProjectSlackBots>,
    simulated: bool,
    repository_forge: crate::nightly_project_update::repository::RepositoryForge,
    runtime_version: String,
    portal_origin: Option<String>,
}

impl Context {
    #[must_use]
    pub fn new(
        application_store: ApplicationStore,
        bots: Arc<dyn ProjectSlackBots>,
        simulated: bool,
        providers: Providers,
    ) -> Self {
        Self {
            application_store,
            bots,
            simulated,
            repository_forge: providers.repository_forge,
            runtime_version: providers.runtime_version,
            portal_origin: providers.portal_origin,
        }
    }
}

/// The UTC date suffix is retained from the Restate invocation key while the
/// workflow name is added because DBOS ids share a global namespace.
#[must_use]
pub fn workflow_id(date: &str) -> String {
    format!("{WORKFLOW}:{date}")
}

#[must_use]
pub fn child_workflow_id(tag: Tag, ran_on: &str, project_id: Uuid) -> String {
    format!("{}:{}:{project_id}", tag.service(), ran_on)
}

#[derive(Clone)]
struct ParentContext {
    context: Context,
    calendar: TagWorkflow,
    membership: TagWorkflow,
    slack: TagWorkflow,
    repository: TagWorkflow,
}

#[allow(clippy::too_many_lines)] // One factory keeps parent and child workflow registrations coherent.
pub fn register(dbos: &DBOS, context: Context) -> dbos::Result<NightlyWorkflow> {
    let calendar = register_tag(dbos, context.clone(), Tag::Calendar)?;
    let membership = register_tag(dbos, context.clone(), Tag::Membership)?;
    let slack = register_tag(dbos, context.clone(), Tag::Slack)?;
    let repository = register_tag(dbos, context.clone(), Tag::Repository)?;
    let parent = ParentContext {
        context,
        calendar,
        membership,
        slack,
        repository,
    };
    dbos.register_workflow(WORKFLOW, move |()| {
        let parent = parent.clone();
        async move {
            let workflow_id = dbos::workflow_id().unwrap_or_default();
            let Some(ran_on) = workflow_id.strip_prefix("NightlyProjectUpdate:") else {
                return Err(dbos::Error::Application(NightlyError::Step));
            };
            chrono::NaiveDate::parse_from_str(ran_on, "%Y-%m-%d")
                .map_err(|_| dbos::Error::Application(NightlyError::Step))?;

            let started_at = dbos::step("read-clock", || async {
                Ok::<_, dbos::Error<NightlyError>>(Utc::now().to_rfc3339())
            })
            .await?;
            tracing::info!(%ran_on, %started_at, "DBOS Nightly Project Update started");

            let application_store = parent.context.application_store.clone();
            let roster = dbos::step("discover-projects", move || {
                let application_store = application_store.clone();
                async move {
                    nightly::discover_roster(&application_store)
                        .await
                        .map_err(|_| dbos::Error::Application(NightlyError::Roster))
                }
            })
            .await?;

            // Folder convergence precedes Slack posting and cannot be starved by it.
            let drive_outcomes = store::project_folder_reconcile::visit_nightly_roster(
                roster
                    .iter()
                    .filter(|project| project.open)
                    .map(|project| project.project_id)
                    .collect::<Vec<_>>(),
                |project_id| {
                    let application_store = parent.context.application_store.clone();
                    async move {
                        dbos::step(
                            &format!("converge-project-folders-{project_id}"),
                            move || {
                                let application_store = application_store.clone();
                                async move {
                                    Ok::<_, dbos::Error<NightlyError>>(
                                        store::project_folder_reconcile::nightly_from_env(
                                            &application_store,
                                            project_id,
                                        )
                                        .await,
                                    )
                                }
                            },
                        )
                        .await
                    }
                },
            )
            .await?;

            let drive_folders = drive_outcomes
                .into_iter()
                .collect::<nightly::DriveFolderOutcomes>();

            // Keep the retired delivery slots so in-flight runs replay their children.
            let _ = dbos::step("post-start", || async {
                Ok::<_, dbos::Error<NightlyError>>(())
            })
            .await;

            let tags = if dbos::patch::<NightlyError>("nightly-project-calendar").await? {
                Tag::ALL
            } else {
                Tag::COMPATIBILITY
            };
            let mut report = nightly::sweep_tags(&roster, tags, |tag, project_id| {
                let parent = parent.clone();
                let ran_on = ran_on.to_owned();
                async move {
                    let child = match tag {
                        Tag::Calendar => &parent.calendar,
                        Tag::Membership => &parent.membership,
                        Tag::Slack => &parent.slack,
                        Tag::Repository => &parent.repository,
                    };
                    let child_id = child_workflow_id(tag, &ran_on, project_id);
                    let request =
                        crate::nightly_project_update::ProjectTagRequest { ran_on, project_id };
                    child
                        .run_with(
                            request,
                            dbos::RunOptions {
                                workflow_id: Some(&child_id),
                                ..Default::default()
                            },
                        )
                        .await
                        .map_err(|error| match error {
                            dbos::Error::Application(NightlyError::Calendar(phase)) => {
                                format!("Calendar failed while {phase}")
                            }
                            _ => "DBOS tag child failed".to_owned(),
                        })
                }
            })
            .await;

            let _ = dbos::step("post-outcome", || async {
                Ok::<_, dbos::Error<NightlyError>>(())
            })
            .await;
            tracing::info!(
                %ran_on,
                projects = report.projects,
                failed_projects = report.failed_projects,
                failures = report.failures(),
                drive_verified = drive_folders.verified,
                drive_skipped = drive_folders.skipped,
                drive_blocked = drive_folders.blocked,
                drive_failed = drive_folders.failed,
                "DBOS Nightly Project Update complete"
            );
            report.drive_folders = Some(drive_folders);
            dbos::Result::<_, NightlyError>::Ok(report)
        }
    })
}

#[allow(clippy::too_many_lines)] // The tag definitions share one typed registration path.
fn register_tag(dbos: &DBOS, context: Context, tag: Tag) -> dbos::Result<TagWorkflow> {
    dbos.register_workflow(
        tag.service(),
        move |request: crate::nightly_project_update::ProjectTagRequest| {
            let context = context.clone();
            async move {
                chrono::NaiveDate::parse_from_str(&request.ran_on, "%Y-%m-%d")
                    .map_err(|_| dbos::Error::Application(NightlyError::Step))?;
                let project_id = request.project_id;
                let ran_on = request.ran_on;
                match tag {
                    Tag::Calendar => {
                        dbos::step_with(
                            "reconcile-project-calendar",
                            StepOptions {
                                max_attempts: 3,
                                ..StepOptions::default()
                            },
                            move || {
                                let context = context.clone();
                                async move {
                                    nightly::calendar::reconcile(
                                        &context.application_store,
                                        project_id,
                                        context.portal_origin.as_deref(),
                                    )
                                    .await
                                    .map_err(dbos::Error::Application)
                                }
                            },
                        )
                        .await
                    }
                    Tag::Membership => {
                        let resolution_context = context.clone();
                        let resolution = dbos::step("resolve-membership-channel", move || {
                            let context = resolution_context.clone();
                            async move {
                                let slack = project_bot(&context, project_id).await?;
                                crate::nightly_project_update::membership::resolve_channel(
                                    &context.application_store,
                                    &slack,
                                    context.simulated,
                                    project_id,
                                )
                                .await
                                .map_err(|_| dbos::Error::Application(NightlyError::Step))
                            }
                        })
                        .await?;
                        let mut report = resolution.outcome;
                        if resolution.open {
                            if let Some(channel_id) = resolution.channel_id {
                                let invite_context = context.clone();
                                let invited = dbos::step("invite-missing-members", move || {
                                    let context = invite_context.clone();
                                    let channel_id = channel_id.clone();
                                    async move {
                                        let slack = project_bot(&context, project_id).await?;
                                        crate::nightly_project_update::membership::invite_members(
                                            &context.application_store,
                                            &slack,
                                            project_id,
                                            &channel_id,
                                        )
                                        .await
                                        .map_err(|_| dbos::Error::Application(NightlyError::Step))
                                    }
                                })
                                .await?;
                                report.channels += invited.channels;
                                report.invited += invited.invited;
                                report.removed += invited.removed;
                                report.already_members += invited.already_members;
                                report.unmatched_assignments += invited.unmatched_assignments;
                            } else {
                                report.projects_without_channel += 1;
                            }
                        }
                        Ok(TagOutcome::Membership(report))
                    }
                    Tag::Slack => {
                        let canvas_context = context.clone();
                        let canvas_ran_on = ran_on.clone();
                        let canvas = dbos::step("upsert-canvas", move || {
                            let context = canvas_context.clone();
                            let ran_on = canvas_ran_on.clone();
                            async move {
                                let slack = project_bot(&context, project_id).await?;
                                crate::nightly_project_update::slack::upsert_canvas(
                                    &context.application_store,
                                    slack.as_ref(),
                                    &context.repository_forge,
                                    context.portal_origin.as_deref(),
                                    &ran_on,
                                    project_id,
                                )
                                .await
                                .map_err(|_| dbos::Error::Application(NightlyError::Step))
                            }
                        })
                        .await;
                        let notice_context = context.clone();
                        let notice_ran_on = ran_on.clone();
                        let posted = dbos::step("post-notice", move || {
                            let context = notice_context.clone();
                            let ran_on = notice_ran_on.clone();
                            async move {
                                let slack = project_bot(&context, project_id).await?;
                                crate::nightly_project_update::slack::post_notice(
                                    &context.application_store,
                                    slack.as_ref(),
                                    &context.repository_forge,
                                    context.portal_origin.as_deref(),
                                    &ran_on,
                                    project_id,
                                )
                                .await
                                .map_err(|_| dbos::Error::Application(NightlyError::Step))
                            }
                        })
                        .await;
                        let (canvases_created, canvases_edited, canvas_failures) = match canvas {
                            Ok(crate::nightly_project_update::slack::CanvasStep::Created) => {
                                (1, 0, 0)
                            }
                            Ok(crate::nightly_project_update::slack::CanvasStep::Edited) => {
                                (0, 1, 0)
                            }
                            Ok(crate::nightly_project_update::slack::CanvasStep::Skipped) => {
                                (0, 0, 0)
                            }
                            Err(_) => (0, 0, 1),
                        };
                        let description_failed =
                            if dbos::patch::<NightlyError>("slack-channel-description").await? {
                                dbos::step_with(
                                    "sync-channel-description",
                                    StepOptions {
                                        max_attempts: MESSAGE_ATTEMPTS,
                                        ..StepOptions::default()
                                    },
                                    move || {
                                        let context = context.clone();
                                        async move {
                                            let slack = project_bot(&context, project_id).await?;
                                            nightly::slack::sync_description(
                                                &context.application_store,
                                                slack.as_ref(),
                                                project_id,
                                            )
                                            .await
                                            .map_err(
                                                |_| dbos::Error::Application(NightlyError::Step),
                                            )
                                        }
                                    },
                                )
                                .await
                                .is_err()
                            } else {
                                false
                            };
                        Ok(TagOutcome::Slack(
                            crate::nightly_project_update::slack::SlackOutcome {
                                canvases_created,
                                canvases_edited,
                                notices_posted: usize::from(posted?),
                                canvas_failures,
                                description_failed,
                            },
                        ))
                    }
                    Tag::Repository => {
                        let context = context.clone();
                        dbos::step_with(
                            "reconcile-repository",
                            repository_step_options(),
                            move || {
                                let context = context.clone();
                                async move {
                                    crate::nightly_project_update::repository::reconcile_repository(
                                        &context.application_store,
                                        &context.repository_forge,
                                        project_id,
                                        &context.runtime_version,
                                    )
                                    .await
                                    .map(TagOutcome::Repository)
                                    .map_err(|error| {
                                        use crate::workflow_step_error::WorkflowStepError;

                                        dbos::Error::Application(match error {
                                            WorkflowStepError::Retryable(_) => {
                                                NightlyError::RepositoryRetry
                                            }
                                            WorkflowStepError::Terminal(_) => NightlyError::Step,
                                        })
                                    })
                                }
                            },
                        )
                        .await
                    }
                }
            }
        },
    )
}

/// The owning Firm's bot for one Project-channel step. A Firm that has not
/// connected Slack fails that Project's tag, which the parent counts; the
/// sweep goes on to the next Project.
async fn project_bot(
    context: &Context,
    project_id: Uuid,
) -> Result<Arc<dyn SlackBot>, dbos::Error<NightlyError>> {
    context
        .bots
        .for_project(&context.application_store, project_id)
        .await
        .map_err(|_| dbos::Error::Application(NightlyError::Step))
}

/// A registered parent workflow on a DBOS instance that never launches, so a
/// start fails before reaching PostgreSQL. For route tests only.
#[cfg(test)]
pub(crate) async fn unlaunched_workflow() -> NightlyWorkflow {
    let dbos = DBOS::new(workflows::dbos_engine::config(
        "postgres://localhost/navigator?sslmode=disable",
        "test",
    ));
    register(
        &dbos,
        Context::new(
            // Never launched, so never reads its store.
            store::application_store::ApplicationStore::uninitialized(),
            Arc::new(crate::firm_slack::SharedSlackBot(Arc::new(
                workflows::CapturingSlackBot::new(),
            ))),
            true,
            Providers {
                repository_forge: crate::nightly_project_update::repository::RepositoryForge::None,
                runtime_version: "test".to_owned(),
                portal_origin: None,
            },
        ),
    )
    .expect("register the parent and its tag workflows")
}

#[cfg(test)]
mod tests {
    use super::{
        child_workflow_id, repository_step_options, unlaunched_workflow, workflow_id, NightlyError,
    };
    use crate::nightly_project_update::Tag;
    use uuid::Uuid;

    #[test]
    fn repository_convergence_retries_only_transient_steps() {
        let options = repository_step_options();
        assert_eq!(options.max_attempts, 3);
        let should_retry = options.should_retry.unwrap();
        assert!(should_retry(&dbos::Error::Application(
            NightlyError::RepositoryRetry
        )));
        assert!(!should_retry(&dbos::Error::Application(NightlyError::Step)));
    }

    #[tokio::test]
    async fn native_child_failure_message_needs_no_transport_error() {
        let roster = [true, false].map(|open| crate::nightly_project_update::RosterEntry {
            project_id: Uuid::new_v4(),
            open,
        });
        let mut calls = Vec::new();
        let report = crate::nightly_project_update::sweep_tags(&roster, Tag::ALL, |tag, id| {
            calls.push((id, tag));
            async { Err("DBOS tag child failed".to_owned()) }
        })
        .await;

        assert_eq!(calls.len(), 5, "closed Projects still run membership only");
        assert_eq!(report.failed_projects, 2);
        assert_eq!(report.failures(), 5);
        assert!(report
            .failure_causes
            .iter()
            .all(|cause| cause.example == "DBOS tag child failed"));
    }

    #[test]
    fn parent_and_child_ids_are_namespaced_by_utc_date_and_project() {
        assert_eq!(workflow_id("2026-10-22"), "NightlyProjectUpdate:2026-10-22");
        let project = Uuid::nil();
        let ids: Vec<String> = Tag::ALL
            .iter()
            .map(|tag| child_workflow_id(*tag, "2026-10-22", project))
            .collect();
        for (tag, id) in Tag::ALL.iter().zip(&ids) {
            assert_eq!(
                id,
                &format!("{}:2026-10-22:{project}", tag.service()),
                "each tag keeps its own DBOS id"
            );
        }
        assert_eq!(
            ids.iter().collect::<std::collections::BTreeSet<_>>().len(),
            Tag::ALL.len()
        );
    }

    #[tokio::test]
    async fn an_unlaunched_executor_refuses_to_start_the_parent() {
        let workflow = unlaunched_workflow().await;
        let started = workflow
            .start_with(
                (),
                dbos::StartOptions {
                    workflow_id: Some("NightlyProjectUpdate:2026-10-22"),
                    ..Default::default()
                },
            )
            .await;
        assert!(started.is_err());
    }
}
