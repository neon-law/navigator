use super::{
    authority, check_project_deletion_references, probe_failed, ClosureReason, ProjectCommandError,
    PITCH_OFFBOARDING_FILENAME,
};
use crate::postgres::PostgresDb;
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosedPitchDeletion {
    pub code: String,
    pub closed_at: String,
    pub deadlines: i64,
    pub tasks: i64,
}

/// Preview or remove a closed Pitch in a single database transaction.
/// Preview rolls back the same database operations, including constraint checks.
pub async fn delete_closed_pitch(
    application_store: &crate::application_store::ApplicationStore,
    id: Uuid,
    actor: Uuid,
    confirmation: Option<ClosedPitchDeletion>,
) -> Result<ClosedPitchDeletion, ProjectCommandError> {
    // The generated closing document and any other Notation-family records
    // must be visible to the database enforcing their foreign keys.
    crate::postgres::matter::authority_for("asset")
        .await
        .map_err(probe_failed)?;
    check_project_deletion_references(application_store, id).await?;
    let pg = authority().await?;
    delete_on(&pg, id, actor, confirmation).await
}

async fn delete_on(
    pg: &PostgresDb,
    id: Uuid,
    actor: Uuid,
    confirmation: Option<ClosedPitchDeletion>,
) -> Result<ClosedPitchDeletion, ProjectCommandError> {
    use ProjectCommandError::Invalid;
    let mut tx = pg.pool().begin().await.map_err(probe_failed)?;
    let (code, closed_at) = lock_closed_pitch(&mut tx, id, actor).await?;
    if confirmation
        .as_ref()
        .is_some_and(|saved| saved.code != code || saved.closed_at != closed_at)
    {
        return Err(Invalid(
            "The Project changed after preview. Preview it again.",
        ));
    }
    remove_retired_calendar_backups(&mut tx, id).await?;
    sqlx::query(
        "SELECT set_config('navigator.deleting_pitch',$1,true),
                        set_config('navigator.project_task_actor',$2,true),
                        set_config('navigator.project_task_event_kind','deleted',true)",
    )
    .bind(id.to_string())
    .bind(actor.to_string())
    .execute(&mut *tx)
    .await
    .map_err(probe_failed)?;
    let tasks = execute(
        &mut tx,
        id,
        "UPDATE project_task SET deleted_at=now(),assignee_id=NULL,updated_at=now()
         WHERE project_id=$1 AND deleted_at IS NULL",
    )
    .await?;
    // Delete only Project-owned work and derived links. Other domain records
    // remain protected by their foreign keys.
    for sql in [
        "DELETE FROM deadline_proposal WHERE project_id=$1",
        "DELETE FROM matter_page WHERE project_id=$1",
        "DELETE FROM matter_caption WHERE project_id=$1",
        "DELETE FROM project_folder WHERE project_id=$1",
    ] {
        execute(&mut tx, id, sql).await?;
    }
    let deadlines = execute(
        &mut tx,
        id,
        "DELETE FROM project_deadlines WHERE project_id=$1",
    )
    .await?;
    if confirmation
        .as_ref()
        .is_some_and(|saved| saved.deadlines != deadlines || saved.tasks != tasks)
    {
        return Err(Invalid(
            "The Project's Deadlines or Tasks changed after preview. Preview it again.",
        ));
    }
    remove_archived_offboarding(&mut tx, id).await?;
    execute(
        &mut tx,
        id,
        "DELETE FROM person_project_role WHERE project_id=$1",
    )
    .await?;
    execute(&mut tx, id, "DELETE FROM project WHERE id=$1").await?;
    if confirmation.is_some() {
        tx.commit().await.map_err(delete_failed)?;
    } else {
        sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
            .execute(&mut *tx)
            .await
            .map_err(delete_failed)?;
        tx.rollback().await.map_err(probe_failed)?;
    }
    Ok(ClosedPitchDeletion {
        code,
        closed_at,
        deadlines,
        tasks,
    })
}

async fn lock_closed_pitch(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    actor: Uuid,
) -> Result<(String, String), ProjectCommandError> {
    use ProjectCommandError::{Invalid, NotFound};
    let row = sqlx::query(
        "SELECT p.code, p.status, p.closed_at, p.closure_reason, p.calendar_id
         FROM project p
         JOIN person_project_role r ON (r.project_id,r.person_id)=(p.id,$2)
         JOIN person a ON a.id=r.person_id
         WHERE p.id=$1 AND a.role IN ('owner','admin','lawyer') AND a.is_admitted
           AND a.deactivated_at IS NULL AND r.participation IN ('owner','admin','lawyer')
           AND (a.role <> 'admin' OR EXISTS (SELECT FROM person_firm_role f
               WHERE f.person_id=a.id AND f.firm_id=p.firm_id AND f.membership='admin' FOR SHARE))
         FOR UPDATE OF p,r FOR SHARE OF a",
    )
    .bind(id)
    .bind(actor)
    .fetch_optional(&mut **tx)
    .await
    .map_err(probe_failed)?
    .ok_or(NotFound)?;
    let status: String = row.try_get("status").map_err(probe_failed)?;
    let code: String = row.try_get("code").map_err(probe_failed)?;
    let reason: Option<String> = row.try_get("closure_reason").map_err(probe_failed)?;
    let closed_at: Option<String> = row.try_get("closed_at").map_err(probe_failed)?;
    let calendar_id: Option<String> = row.try_get("calendar_id").map_err(probe_failed)?;
    let Some(closed_at) = closed_at.filter(|_| {
        status == "closed"
            && reason
                .as_deref()
                .and_then(|reason| reason.parse::<ClosureReason>().ok())
                .is_some_and(ClosureReason::is_pitch)
    }) else {
        return Err(Invalid("Only a closed pitch Project can be deleted."));
    };
    if calendar_id.is_some_and(|id| !id.trim().is_empty()) {
        return Err(Invalid(
            "The Project Calendar must complete retirement before deletion.",
        ));
    }

    Ok((code, closed_at))
}

async fn remove_archived_offboarding(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<(), ProjectCommandError> {
    let rows = sqlx::query(
        "SELECT a.id, a.kind, a.filename, a.source, a.legal_hold_at IS NOT NULL AS held,
             EXISTS (SELECT FROM project_archive_generation g
                 JOIN project_archive_item i ON i.generation_id=g.id
                 JOIN project p ON (p.id,p.firm_id)=(g.project_id,g.firm_id)
                 WHERE g.project_id=a.project_id AND g.state='committed' AND g.cutoff_at >= a.updated_at
                   AND i.asset_id=a.id AND i.kind='document_revision' AND i.sha256=a.sha256_hex
                   AND i.source_key=a.storage_key AND i.verified_at IS NOT NULL) AS archived
         FROM asset a WHERE a.project_id=$1 FOR UPDATE OF a",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await
    .map_err(probe_failed)?;
    for asset in rows {
        let kind: Option<String> = asset.try_get("kind").map_err(probe_failed)?;
        let filename: Option<String> = asset.try_get("filename").map_err(probe_failed)?;
        let source: Option<String> = asset.try_get("source").map_err(probe_failed)?;
        let held: bool = asset.try_get("held").map_err(probe_failed)?;
        if kind.as_deref() != Some("offboarding")
            || filename.as_deref() != Some(PITCH_OFFBOARDING_FILENAME)
            || source.as_deref() != Some(crate::documents::source::GENERATED)
            || held
        {
            return Err(ProjectCommandError::Referenced(
                "protected Documents".into(),
            ));
        }
        if !asset.try_get::<bool, _>("archived").map_err(probe_failed)? {
            return Err(ProjectCommandError::Invalid(
                "Preserve the pitch offboarding letter in a Project Recovery Archive before deletion.",
            ));
        }
        execute(
            tx,
            asset.try_get("id").map_err(probe_failed)?,
            "DELETE FROM asset WHERE id=$1",
        )
        .await?;
    }
    Ok(())
}

async fn remove_retired_calendar_backups(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<(), ProjectCommandError> {
    let unretired: bool = sqlx::query_scalar(
        "WITH recorded_calendars AS (
             SELECT firm_id, calendar_id FROM project_calendar_retirement WHERE project_id=$1
             UNION SELECT firm_id, calendar_id FROM project_calendar_event_backup WHERE project_id=$1
             UNION SELECT firm_id, calendar_id FROM project_calendar_grant WHERE project_id=$1
             UNION SELECT p.firm_id, l.calendar_id FROM project_calendar_event_link l
               JOIN project p ON p.id=l.project_id WHERE p.id=$1
         )
         SELECT EXISTS (
             SELECT FROM recorded_calendars c WHERE NOT EXISTS (
                 SELECT FROM project_calendar_retirement r
                 WHERE (r.project_id,r.firm_id,r.calendar_id)=($1,c.firm_id,c.calendar_id)
                   AND r.deleted_at IS NOT NULL AND r.archive_generation IS NOT NULL
             )
         )",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .map_err(probe_failed)?;
    if unretired {
        return Err(ProjectCommandError::Invalid(
            "The Project Calendar must complete retirement before deletion.",
        ));
    }
    execute(
        tx,
        id,
        "DELETE FROM project_calendar_event_backup WHERE project_id=$1",
    )
    .await?;
    execute(
        tx,
        id,
        "DELETE FROM project_calendar_retirement WHERE project_id=$1",
    )
    .await?;
    Ok(())
}

async fn execute(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    sql: &'static str,
) -> Result<i64, ProjectCommandError> {
    let rows = sqlx::query(sql)
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(delete_failed)?
        .rows_affected();
    i64::try_from(rows).map_err(probe_failed)
}

fn delete_failed(error: sqlx::Error) -> ProjectCommandError {
    if let Some(db) = error
        .as_database_error()
        .filter(|db| db.is_foreign_key_violation())
    {
        return ProjectCommandError::Referenced(db.table().unwrap_or("retained records").into());
    }
    probe_failed(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deletion_the_database_cannot_run_is_not_a_retained_record() {
        assert!(!matches!(
            delete_failed(sqlx::Error::PoolClosed),
            ProjectCommandError::Referenced(_)
        ));
    }

    async fn assert_stale_counts_and_unretired_calendars_refuse(
        pg: &PostgresDb,
        project: Uuid,
        firm: Uuid,
        actor: Uuid,
        preview: &ClosedPitchDeletion,
    ) {
        let recounted = ClosedPitchDeletion {
            code: preview.code.clone(),
            closed_at: preview.closed_at.clone(),
            deadlines: preview.deadlines + 1,
            tasks: preview.tasks,
        };
        assert!(matches!(
            delete_on(pg, project, actor, Some(recounted)).await,
            Err(ProjectCommandError::Invalid(_))
        ));
        sqlx::query("UPDATE project SET calendar_id='synthetic-calendar' WHERE id=$1")
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
        assert!(matches!(
            delete_on(pg, project, actor, None).await,
            Err(ProjectCommandError::Invalid(_))
        ));
        sqlx::query("UPDATE project SET calendar_id=NULL WHERE id=$1")
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query(
                "INSERT INTO project_calendar_retirement(project_id,firm_id,calendar_id,owner_mailbox,event_versions,content_sha256)
                 VALUES ($1,$2,'synthetic-calendar','calendar@example.com','{}'::jsonb,repeat('0',64))",
            ).bind(project).bind(firm).execute(pg.pool()).await.unwrap();
        assert!(matches!(
            delete_on(pg, project, actor, None).await,
            Err(ProjectCommandError::Invalid(_))
        ));
        sqlx::query("DELETE FROM project_calendar_retirement WHERE project_id=$1")
            .bind(project)
            .execute(pg.pool())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn closed_pitch_preview_rolls_back_and_delete_retains_task_audit() {
        crate::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let (actor, notation, _) = crate::postgres::fixtures::workflow_fixture(&pg).await;
            let (firm, project) = crate::postgres::fixtures::firm_for_notation(&pg, notation).await;
            let task = Uuid::new_v4();
            let closed_at = "2026-11-01T12:00:00Z";
            let mut seed = pg.pool().begin().await.unwrap();
            for query in [
                "UPDATE person SET role='lawyer',is_admitted=true WHERE id=$1",
                "SELECT set_config('navigator.project_task_actor',$1::text,true)",
            ] {
                sqlx::query(query).bind(actor).execute(&mut *seed).await.unwrap();
            }
            sqlx::query("SELECT set_config('navigator.project_task_event_kind','created',true)")
                .execute(&mut *seed).await.unwrap();
            sqlx::query("INSERT INTO person_project_role(person_id,project_id,participation)
                         VALUES($1,$2,'lawyer')")
                .bind(actor).bind(project).execute(&mut *seed).await.unwrap();
            sqlx::query("INSERT INTO project_task(id,project_id,title,assignee_id,state,inserted_at,updated_at)
                         VALUES($1,$2,'Review synthetic pitch',$3,'todo',now(),now())")
                .bind(task).bind(project).bind(actor).execute(&mut *seed).await.unwrap();
            sqlx::query("INSERT INTO project_deadlines(id,project_id,due_at,authority_kind,authority,source,status,calendar_role,inserted_at,updated_at)
                         VALUES(gen_random_uuid(),$1,now(),'internal','Synthetic','manual','cancelled','firm',now(),now())")
                .bind(project).execute(&mut *seed).await.unwrap();
            seed.commit().await.unwrap();

            assert!(matches!(delete_on(&pg, project, actor, None).await, Err(ProjectCommandError::Invalid(_))));
            sqlx::query("UPDATE project SET status='closed',closed_at=$2,closure_reason='pitch_withdrawn' WHERE id=$1")
                .bind(project).bind(closed_at).execute(pg.pool()).await.unwrap();
            assert!(matches!(delete_on(&pg, project, Uuid::new_v4(), None).await, Err(ProjectCommandError::NotFound)));
            assert!(matches!(delete_on(&pg, project, actor, None).await, Err(ProjectCommandError::Referenced(_))));
            sqlx::query("DELETE FROM notation WHERE id=$1").bind(notation).execute(pg.pool()).await.unwrap();

            let document: Uuid = sqlx::query_scalar(
                "INSERT INTO asset(project_id,filename,kind,source,storage_key,content_type,byte_size,sha256_hex)
                 VALUES ($1,$2,'offboarding','generated','synthetic','application/pdf',1,repeat('0',64))
                 RETURNING id",
            ).bind(project).bind(PITCH_OFFBOARDING_FILENAME).fetch_one(pg.pool()).await.unwrap();
            assert!(matches!(delete_on(&pg, project, actor, None).await, Err(ProjectCommandError::Invalid(_))));
            let generation: Uuid = sqlx::query_scalar(
                "INSERT INTO project_archive_generation(id,firm_id,project_id,operation_key,state,requested_by_person_id,requested_at)
                 VALUES (gen_random_uuid(),$1,$2,$2::text,'copying',$3,now()) RETURNING id",
            ).bind(firm).bind(project).bind(actor).fetch_one(pg.pool()).await.unwrap();
            sqlx::query(
                "INSERT INTO project_archive_item(generation_id,path,kind,asset_id,source_key,object_key,sha256,size_bytes,verified_at)
                 VALUES ($1,'synthetic','document_revision',$2,'synthetic','archived',repeat('0',64),1,now())",
            ).bind(generation).bind(document).execute(pg.pool()).await.unwrap();
            sqlx::query(
                "UPDATE project_archive_generation
                 SET state='committed',cutoff_at=now(),committed_at=now(),inventory_sha256=repeat('0',64),
                     manifest_sha256=repeat('0',64),manifest_key='synthetic',manifest_size_bytes=1,item_count=1 WHERE id=$1",
            ).bind(generation).execute(pg.pool()).await.unwrap();
            sqlx::query("UPDATE asset SET legal_hold_at=now() WHERE id=$1")
                .bind(document).execute(pg.pool()).await.unwrap();
            assert!(matches!(delete_on(&pg, project, actor, None).await, Err(ProjectCommandError::Referenced(_))));
            sqlx::query("UPDATE asset SET legal_hold_at=NULL WHERE id=$1")
                .bind(document).execute(pg.pool()).await.unwrap();

            let preview = delete_on(&pg, project, actor, None).await.unwrap();
            assert_eq!((preview.deadlines, preview.tasks), (1, 1));
            let retained: (Option<Uuid>, bool) = sqlx::query_as(
                "SELECT project_id,deleted_at IS NULL FROM project_task WHERE id=$1",
            ).bind(task).fetch_one(pg.pool()).await.unwrap();
            assert_eq!(retained, (Some(project), true));
            let stale = ClosedPitchDeletion {
                code: preview.code.clone(),
                closed_at: "stale".into(),
                deadlines: preview.deadlines,
                tasks: preview.tasks,
            };
            assert!(matches!(delete_on(&pg, project, actor, Some(stale)).await, Err(ProjectCommandError::Invalid(_))));
            assert_stale_counts_and_unretired_calendars_refuse(&pg, project, firm, actor, &preview).await;
            let application_store = crate::application_store::ApplicationStore::uninitialized();
            delete_closed_pitch(&application_store, project, actor, Some(preview)).await.unwrap();

            let live: (i64, i64, i64) = sqlx::query_as(
                "SELECT (SELECT count(*) FROM project WHERE id=$1),
                        (SELECT count(*) FROM project_deadlines WHERE project_id=$1),
                        (SELECT count(*) FROM project_task WHERE project_id=$1)",
            ).bind(project).fetch_one(pg.pool()).await.unwrap();
            assert_eq!(live, (0, 0, 0));
            let retained: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM project_archive_item WHERE generation_id=$1 AND asset_id=$2)
                        AND NOT EXISTS (SELECT FROM asset WHERE id=$2)",
            ).bind(generation).bind(document).fetch_one(pg.pool()).await.unwrap();
            assert!(retained);

            let events: Vec<String> = sqlx::query_scalar(
                "SELECT event_kind FROM project_task_events WHERE project_task_id=$1 ORDER BY occurred_at",
            ).bind(task).fetch_all(pg.pool()).await.unwrap();
            assert_eq!(events, ["created", "deleted"]);
        }).await;
    }

    #[tokio::test]
    async fn closed_pitch_with_working_log_refuses_deletion_and_keeps_log() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let pg = PostgresDb::application().await.unwrap();
            let (firm, _) =
                crate::test_support::seed_firm_with_new_brand(&db, "synthetic-wl-pitch").await;
            let project =
                crate::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic WL pitch")
                    .await;
            let actor = crate::persons::create(
                &db,
                &crate::persons::NewPerson::with_role(
                    "Pitch Lawyer",
                    "pitch-wl-lawyer@example.test",
                    crate::persons::Role::Lawyer,
                ),
            )
            .await
            .unwrap()
            .id;
            sqlx::query("UPDATE person SET is_admitted = true WHERE id = $1")
                .bind(actor)
                .execute(pg.pool())
                .await
                .unwrap();
            crate::projects::add_participation(&db, project.id, actor, "lawyer")
                .await
                .unwrap();
            let closed_at = "2026-11-01T12:00:00Z";
            sqlx::query(
                "UPDATE project SET status='closed', closed_at=$2, closure_reason='pitch_withdrawn'
                 WHERE id=$1",
            )
            .bind(project.id)
            .bind(closed_at)
            .execute(pg.pool())
            .await
            .unwrap();

            let entry = crate::working_log::append(
                &pg,
                project.id,
                Some(actor),
                "Privileged pitch session log that must survive deletion attempts.",
            )
            .await
            .unwrap();

            // Both the command guard and the database FK refuse pitch deletion clearly.
            let command_refusal = delete_closed_pitch(&db, project.id, actor, None)
                .await
                .unwrap_err();
            assert!(
                matches!(command_refusal, ProjectCommandError::Referenced(ref r) if r == "working_log"),
                "expected Referenced(\"working_log\"), got {command_refusal:?}"
            );
            let db_refusal = delete_on(&pg, project.id, actor, None).await.unwrap_err();
            assert!(
                matches!(db_refusal, ProjectCommandError::Referenced(ref r) if r == "working_log"),
                "expected DB FK Referenced(\"working_log\"), got {db_refusal:?}"
            );

            // Both the Project row and the privileged Working Log entry remain intact.
            assert!(crate::working_log::exists_for_project(&db, project.id)
                .await
                .unwrap());
            let entries = crate::working_log::latest(&pg, project.id, None)
                .await
                .unwrap();
            assert_eq!(entries, vec![entry]);
        })
        .await;
    }
}
