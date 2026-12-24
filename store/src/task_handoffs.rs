//! Reviewed handoff notes use the existing Task's lifecycle and audit trail.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::access::MatterViewer;
use crate::application_store::ApplicationStore;
use crate::postgres::PostgresDb;
use crate::tasks::{self, NewProjectTask, ProjectTask, ProjectTaskError};

#[derive(Debug, Serialize, Deserialize)]
pub struct Handoff {
    pub responsible_role: String,
    pub retry_on_release: Option<String>,
    pub communication_id: Option<Uuid>,
    pub deadline_id: Option<Uuid>,
    pub issue: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SourceLink {
    pub label: String,
    pub href: String,
}

#[derive(Debug, Serialize)]
pub struct PendingHandoff {
    pub title: String,
    pub body: Option<String>,
    pub author: Option<String>,
    pub updated_at: String,
    pub state: &'static str,
    pub responsible_role: String,
    pub due_on: Option<String>,
    pub retry_on_release: Option<String>,
    pub sources: Vec<SourceLink>,
}

pub async fn create(
    application_store: &ApplicationStore,
    pg: &PostgresDb,
    project_id: Uuid,
    actor_id: Uuid,
    task: &NewProjectTask,
    handoff: &Handoff,
) -> Result<ProjectTask, ProjectTaskError> {
    validate(handoff)?;
    if let Some(id) = handoff.communication_id {
        if crate::communications::find(application_store, project_id, id)
            .await
            .map_or(true, |row| {
                row.is_none_or(|row| {
                    row.direction != "internal"
                        || row.channel != crate::communications::channel::NOTE
                })
            })
        {
            return Err(ProjectTaskError::Invalid("internal Communication source"));
        }
    }
    if let Some(id) = handoff.deadline_id {
        if !matches!(
            crate::project_deadlines::find(application_store, project_id, id).await,
            Ok(Some(_))
        ) {
            return Err(ProjectTaskError::Invalid("Deadline source"));
        }
    }
    tasks::create_task(pg, project_id, actor_id, task, Some(handoff)).await
}

fn validate(handoff: &Handoff) -> Result<(), ProjectTaskError> {
    if !matches!(
        crate::persons::Role::parse(&handoff.responsible_role),
        Some(
            crate::persons::Role::Owner
                | crate::persons::Role::Admin
                | crate::persons::Role::Lawyer
                | crate::persons::Role::Clerk
        )
    ) {
        return Err(ProjectTaskError::Invalid("responsible role"));
    }
    if handoff
        .retry_on_release
        .as_deref()
        .is_some_and(|release| release_date(release).is_none())
    {
        return Err(ProjectTaskError::Invalid("release must be YY.M.D"));
    }
    if handoff.issue.as_deref().is_some_and(|issue| {
        !issue.split_once('-').is_some_and(|(team, number)| {
            (2..=10).contains(&team.len())
                && team.bytes().all(|ch| ch.is_ascii_uppercase())
                && (1..=10).contains(&number.len())
                && number.bytes().all(|ch| ch.is_ascii_digit())
        })
    }) {
        return Err(ProjectTaskError::Invalid("engineering issue identifier"));
    }
    Ok(())
}

fn release_date(release: &str) -> Option<NaiveDate> {
    let mut parts = release.split('.');
    let year = parts.next()?;
    if year.len() != 2 || !year.bytes().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    let year: i32 = year.parse().ok()?;
    let date = NaiveDate::from_ymd_opt(
        2000 + year,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    )?;
    parts.next().is_none().then_some(date)
}

fn state(task: &str, target: Option<&str>, installed: &str) -> &'static str {
    if task == "done" {
        return "resolved";
    }
    let Some(target) = target.and_then(release_date) else {
        return "pending";
    };
    let (base, suffix) = installed.split_once('-').unwrap_or((installed, ""));
    if release_date(base).is_some_and(|date| {
        date > target || (date == target && (suffix.is_empty() || suffix.starts_with("hotfix.")))
    }) {
        "ready_to_retry"
    } else {
        "pending"
    }
}

/// Read the same pending context for the workbench and the signed-in agent.
/// The caller resolves the viewer for this Project before opening the store.
pub async fn for_project(
    pg: Option<&PostgresDb>,
    viewer: MatterViewer,
    project_id: Uuid,
    code: &str,
    include_resolved: bool,
) -> Result<Vec<PendingHandoff>, ProjectTaskError> {
    let Some(pg) = pg.filter(|_| viewer.is_firm_side()) else {
        return Ok(Vec::new());
    };
    let installed = std::env::var("NAVIGATOR_RELEASE_TAG").unwrap_or_default();
    let rows = sqlx::query(
        "SELECT t.id,t.title,t.body,t.state,t.due_on,t.updated_at,t.handoff,p.name AS author
         FROM project_task t
         JOIN project_task_events e ON e.project_task_id=t.id AND e.event_kind='created'
         JOIN person p ON p.id=e.actor_person_id
         WHERE t.project_id=$1 AND t.deleted_at IS NULL AND t.handoff IS NOT NULL AND ($2 OR t.state <> 'done')
         ORDER BY t.updated_at DESC,t.id",
    )
    .bind(project_id)
    .bind(include_resolved)
    .fetch_all(pg.pool())
    .await?;
    let root = format!("/app/projects/{code}");
    rows.iter()
        .map(|row| {
            let sqlx::types::Json(handoff) =
                row.try_get::<sqlx::types::Json<Handoff>, _>("handoff")?;
            let id: Uuid = row.try_get("id")?;
            let mut sources = vec![SourceLink {
                label: "Task and status".into(),
                href: format!("{root}/tasks#task-{id}"),
            }];
            if let Some(id) = handoff.communication_id {
                sources.push(SourceLink {
                    label: "Internal Communication".into(),
                    href: format!("{root}/communications#communication-{id}"),
                });
            }
            if let Some(id) = handoff.deadline_id {
                sources.push(SourceLink {
                    label: "Deadline".into(),
                    href: format!("{root}/deadlines#deadline-{id}"),
                });
            }
            if let Some(issue) = handoff.issue {
                sources.push(SourceLink {
                    href: format!("https://linear.app/neon-law/issue/{issue}"),
                    label: issue,
                });
            }
            let task: String = row.try_get("state")?;
            Ok(PendingHandoff {
                title: row.try_get("title")?,
                body: row.try_get("body")?,
                author: row.try_get("author")?,
                updated_at: row
                    .try_get::<chrono::DateTime<chrono::Utc>, _>("updated_at")?
                    .to_rfc3339(),
                state: state(&task, handoff.retry_on_release.as_deref(), &installed),
                responsible_role: handoff.responsible_role,
                due_on: row
                    .try_get::<Option<NaiveDate>, _>("due_on")?
                    .map(|date| date.to_string()),
                retry_on_release: handoff.retry_on_release,
                sources,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{release_date, state, validate, Handoff};
    use crate::tasks::{NewProjectTask, ProjectTaskError};
    use chrono::NaiveDate;

    fn handoff() -> Handoff {
        Handoff {
            responsible_role: "lawyer".into(),
            retry_on_release: None,
            communication_id: None,
            deadline_id: None,
            issue: None,
        }
    }

    fn task() -> NewProjectTask {
        NewProjectTask {
            title: "Retry synthetic Calendar provisioning".into(),
            body: Some("Confirm the Calendar ID belongs to this Project.".into()),
            assignee_id: None,
            due_on: None,
            filing: None,
        }
    }

    #[test]
    fn only_an_installed_release_meeting_the_trigger_makes_a_handoff_ready() {
        assert_eq!(state("todo", Some("26.11.17"), ""), "pending");
        assert_eq!(state("todo", Some("26.11.17"), "26.11.17-rc.1"), "pending");
        assert_eq!(
            state("todo", Some("26.11.17"), "26.11.17"),
            "ready_to_retry"
        );
        assert_eq!(
            state("todo", Some("26.11.17"), "26.11.18"),
            "ready_to_retry"
        );
        assert_eq!(
            state("todo", Some("26.11.17"), "26.11.17-hotfix.1"),
            "ready_to_retry"
        );
        assert_eq!(state("todo", None, "26.11.17"), "pending");
        assert_eq!(state("todo", Some("not-a-release"), "26.11.17"), "pending");
        assert_eq!(state("done", Some("26.11.17"), "26.11.18"), "resolved");
    }

    #[test]
    fn a_handoff_names_a_firm_role_a_release_date_and_an_issue_id() {
        for role in ["owner", "admin", "lawyer", "clerk"] {
            let mut row = handoff();
            row.responsible_role = role.into();
            assert!(validate(&row).is_ok(), "{role}");
        }
        let mut row = handoff();
        row.responsible_role = "client".into();
        assert!(matches!(
            validate(&row),
            Err(ProjectTaskError::Invalid("responsible role"))
        ));
        row.responsible_role = "paralegal".into();
        assert!(matches!(
            validate(&row),
            Err(ProjectTaskError::Invalid("responsible role"))
        ));

        row = handoff();
        row.retry_on_release = Some("26.8.22".into());
        assert!(validate(&row).is_ok());
        row.retry_on_release = Some("2026.11.17".into());
        assert!(matches!(
            validate(&row),
            Err(ProjectTaskError::Invalid("release must be YY.M.D"))
        ));

        row = handoff();
        row.issue = Some("ENG-12".into());
        assert!(validate(&row).is_ok());
        row.issue = Some("eng-12".into());
        assert!(matches!(
            validate(&row),
            Err(ProjectTaskError::Invalid("engineering issue identifier"))
        ));
        row.issue = Some("ENG".into());
        assert!(matches!(
            validate(&row),
            Err(ProjectTaskError::Invalid("engineering issue identifier"))
        ));
    }

    #[test]
    fn a_release_date_is_two_digit_year_unpadded_month_and_day() {
        assert_eq!(
            release_date("26.8.22"),
            NaiveDate::from_ymd_opt(2026, 8, 22)
        );
        assert_eq!(
            release_date("26.11.17"),
            NaiveDate::from_ymd_opt(2026, 11, 17)
        );
        assert_eq!(release_date("26.11.17.1"), None);
        assert_eq!(release_date("26.11.17-rc.1"), None);
        assert_eq!(release_date("ab.1.1"), None);
        assert_eq!(release_date("26.13.40"), None);
        assert_eq!(release_date(""), None);
    }

    mod database {
        use super::super::{create, for_project};
        use super::{handoff, task};
        use crate::access::MatterViewer;
        use crate::application_store::ApplicationStore;
        use crate::postgres::fixtures::{connect, fresh_schema};
        use crate::postgres::PostgresDb;
        use crate::tasks::ProjectTaskError;
        use sqlx::Row;
        use uuid::Uuid;

        struct Seed {
            project_id: Uuid,
            code: String,
            actor: Uuid,
        }

        async fn seed(pg: &PostgresDb) -> Seed {
            let unique = Uuid::new_v4().simple().to_string();
            let jurisdiction: Uuid = sqlx::query(
                "INSERT INTO jurisdiction (id,name,code) VALUES ($1,'Synthetic Handoff Jurisdiction','HOF') RETURNING id",
            )
            .bind(Uuid::new_v4())
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            let entity_type: Uuid = sqlx::query(
                "INSERT INTO entity_type (id,name) VALUES ($1,'Synthetic Handoff Entity Type') RETURNING id",
            )
            .bind(Uuid::new_v4())
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            let entity: Uuid = sqlx::query(
                "INSERT INTO entity (id,name,entity_type_id,jurisdiction_id) VALUES ($1,'Synthetic Handoff Entity',$2,$3) RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(entity_type)
            .bind(jurisdiction)
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            let code = format!("handoff-{unique}");
            let project_id: Uuid = sqlx::query(
                "INSERT INTO project (id,code,name,status,entity_id) VALUES ($1,$2,'Synthetic Handoff Matter','open',$3) RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(&code)
            .bind(entity)
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            let actor: Uuid = sqlx::query(
                "INSERT INTO person (id,name,email,role) VALUES ($1,$2,$3,'lawyer') RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind("Synthetic Handoff Actor")
            .bind(format!("{unique}@example.com"))
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            Seed {
                project_id,
                code,
                actor,
            }
        }

        #[tokio::test]
        async fn create_persists_a_reviewed_handoff_the_workbench_can_list() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let store = ApplicationStore::uninitialized();
            let mut row = handoff();
            row.issue = Some("ENG-12".into());
            row.retry_on_release = Some("26.11.17".into());

            let mut due = task();
            due.due_on = chrono::NaiveDate::from_ymd_opt(2030, 1, 2);
            create(&store, &pg, seed.project_id, seed.actor, &due, &row)
                .await
                .unwrap();

            let pending = for_project(
                Some(&pg),
                MatterViewer::Lawyer,
                seed.project_id,
                &seed.code,
                false,
            )
            .await
            .unwrap();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].due_on.as_deref(), Some("2030-01-02"));
            assert_eq!(pending[0].title, "Retry synthetic Calendar provisioning");
            assert_eq!(pending[0].state, "pending");
            assert_eq!(pending[0].responsible_role, "lawyer");
            assert_eq!(pending[0].retry_on_release.as_deref(), Some("26.11.17"));
            assert!(pending[0]
                .sources
                .iter()
                .any(|source| source.label == "ENG-12"
                    && source.href == "https://linear.app/neon-law/issue/ENG-12"));
            assert!(pending[0].sources.iter().any(|source| source
                .href
                .starts_with(&format!("/app/projects/{}/tasks#task-", seed.code))));

            let hidden = for_project(
                Some(&pg),
                MatterViewer::Client,
                seed.project_id,
                &seed.code,
                false,
            )
            .await
            .unwrap();
            assert!(hidden.is_empty());
            assert!(for_project(
                None,
                MatterViewer::Lawyer,
                seed.project_id,
                &seed.code,
                false
            )
            .await
            .unwrap()
            .is_empty());
        }

        #[tokio::test]
        async fn create_refuses_a_missing_communication_or_deadline_source() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let seed = seed(&pg).await;
            let store = ApplicationStore::uninitialized();

            let mut missing_note = handoff();
            missing_note.communication_id = Some(Uuid::new_v4());
            assert!(matches!(
                create(
                    &store,
                    &pg,
                    seed.project_id,
                    seed.actor,
                    &task(),
                    &missing_note
                )
                .await,
                Err(ProjectTaskError::Invalid("internal Communication source"))
            ));

            let mut missing_deadline = handoff();
            missing_deadline.deadline_id = Some(Uuid::new_v4());
            assert!(matches!(
                create(
                    &store,
                    &pg,
                    seed.project_id,
                    seed.actor,
                    &task(),
                    &missing_deadline
                )
                .await,
                Err(ProjectTaskError::Invalid("Deadline source"))
            ));
        }

        #[tokio::test]
        async fn a_handoff_links_its_internal_note_and_deadline_sources() {
            crate::test_support::with_postgres(async {
                let store = ApplicationStore::uninitialized();
                let pg = PostgresDb::application().await.unwrap();
                let (project_id, _) = crate::test_support::seed_calendar_project().await;
                let actor = Uuid::now_v7();
                sqlx::query("INSERT INTO person (id,name,email,role) VALUES ($1,'Synthetic Handoff Actor',$2,'lawyer')")
                    .bind(actor)
                    .bind(format!("{actor}@example.com"))
                    .execute(pg.pool())
                    .await
                    .unwrap();
                let (note, email) = (Uuid::now_v7(), Uuid::now_v7());
                for (id, channel, direction) in [
                    (note, "note", "internal"),
                    (email, "email_inbound", "inbound"),
                ] {
                    sqlx::query(
                        "INSERT INTO communication (id,project_id,channel,direction,body,occurred_at,inserted_at,updated_at)
                         VALUES ($1,$2,$3,$4,'Synthetic body',now(),now(),now())",
                    )
                    .bind(id)
                    .bind(project_id)
                    .bind(channel)
                    .bind(direction)
                    .execute(pg.pool())
                    .await
                    .unwrap();
                }
                let deadline = crate::project_deadlines::create(
                    &store,
                    &crate::project_deadlines::NewDeadline {
                        project_id,
                        title: Some("Synthetic handoff deadline".into()),
                        description: None,
                        due_at: "2099-11-02T17:00:00-08:00".into(),
                        due_on: None,
                        hearing: None,
                        effort_minutes: None,
                        filing: None,
                        authority_kind: "internal".into(),
                        authority: "Synthetic checklist".into(),
                        source: "lawyer".into(),
                        source_document_id: None,
                        owner_person_id: None,
                        calendar_role: "firm".into(),
                        category: Some("internal".into()),
                        internal_lead_days: None,
                        client_lead_days: None,
                        replay_key: None,
                    },
                )
                .await
                .unwrap();

                let mut from_email = handoff();
                from_email.communication_id = Some(email);
                let refused = create(&store, &pg, project_id, actor, &task(), &from_email).await;
                assert!(matches!(
                    refused,
                    Err(ProjectTaskError::Invalid("internal Communication source"))
                ));

                let mut sourced = handoff();
                sourced.communication_id = Some(note);
                sourced.deadline_id = Some(deadline.id);
                create(&store, &pg, project_id, actor, &task(), &sourced)
                    .await
                    .unwrap();
                let pending = for_project(
                    Some(&pg),
                    MatterViewer::Lawyer,
                    project_id,
                    "calendar-test",
                    false,
                )
                .await
                .unwrap();
                assert_eq!(pending.len(), 1);
                let hrefs: Vec<&str> = pending[0]
                    .sources
                    .iter()
                    .map(|source| source.href.as_str())
                    .collect();
                assert!(hrefs.contains(
                    &format!("/app/projects/calendar-test/communications#communication-{note}")
                        .as_str()
                ));
                assert!(hrefs.contains(
                    &format!("/app/projects/calendar-test/deadlines#deadline-{}", deadline.id)
                        .as_str()
                ));
            })
            .await;
        }
    }
}
