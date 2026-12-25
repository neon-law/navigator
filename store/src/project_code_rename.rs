//! Rename a Project code and record the installation follow-up.
//!
//! The code is unique within its Firm. It is also unique across Firms, because
//! `/app/projects/{code}` addresses one Project. [`plan`] names the coordinates
//! that still use the previous spelling: the Forgejo repository, the Project
//! Folder names, the documents and finance prefixes, and the repository URL.
//! A direct `UPDATE` of `project.code` stays refused. The rename transaction
//! is the only writer the immutability trigger admits.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::finance_aggregate;
use crate::postgres::PostgresDb;
use crate::project_folders;
use crate::projects::{self, Project};

/// One coordinate the DevOps follow-up still has to move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeRenameFollowUp {
    pub target: String,
    pub from: String,
    pub to: String,
}

/// The recorded rename and the follow-ups it still owes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCodeRename {
    pub id: Uuid,
    pub project_id: Uuid,
    pub firm_id: Option<Uuid>,
    pub old_code: String,
    pub new_code: String,
    pub follow_ups: Vec<CodeRenameFollowUp>,
    pub completed_targets: Vec<String>,
    pub completed_at: Option<DateTime<Utc>>,
}

impl ProjectCodeRename {
    /// Follow-ups not yet marked done.
    #[must_use]
    pub fn pending(&self) -> Vec<&CodeRenameFollowUp> {
        self.follow_ups
            .iter()
            .filter(|follow_up| {
                !self
                    .completed_targets
                    .iter()
                    .any(|done| done == &follow_up.target)
            })
            .collect()
    }
}

/// The Project after its code change, plus the follow-up job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenamedProject {
    pub project: Project,
    pub job: ProjectCodeRename,
}

/// Why a code rename did not commit.
#[derive(Debug, thiserror::Error)]
pub enum RenameCodeError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("no matter with that id")]
    NotFound,
    #[error("that project code is already in use")]
    CodeTaken,
    #[error("a Project code rename is already waiting on its follow-up")]
    Pending,
    #[error("that follow-up is not open on this rename")]
    UnknownFollowUp,
    #[error("the repository URL no longer matches the recorded rename")]
    RepositoryUrlChanged,
    #[error("PostgreSQL Project operation failed: {0}")]
    Db(String),
}

const CODE_REQUIRED: &str = "Code is required.";
const CODE_SHAPE: &str = "Project code must use lowercase letters, digits, and single hyphens; \
     it must start and end with a letter or digit.";
const CODE_UNCHANGED: &str = "The Project already uses that code.";

/// The follow-ups a rename from `old_code` to `new_code` owes.
///
/// `firm_slug` names the Forgejo organization. `repository_url` is rewritten
/// only when its last path segment is the old code.
#[must_use]
pub fn plan(
    firm_slug: Option<&str>,
    old_code: &str,
    new_code: &str,
    repository_url: Option<&str>,
) -> Vec<CodeRenameFollowUp> {
    let mut follow_ups = Vec::new();
    if let Some(slug) = firm_slug.filter(|slug| !slug.is_empty()) {
        follow_ups.push(CodeRenameFollowUp {
            target: "forgejo_repository".into(),
            from: format!("{slug}/{old_code}"),
            to: format!("{slug}/{new_code}"),
        });
    }
    follow_ups.push(CodeRenameFollowUp {
        target: "project_folder_root".into(),
        from: old_code.into(),
        to: new_code.into(),
    });
    follow_ups.push(CodeRenameFollowUp {
        target: "project_folder_client_submissions".into(),
        from: project_folders::client_submissions_folder_name(old_code),
        to: project_folders::client_submissions_folder_name(new_code),
    });
    follow_ups.push(CodeRenameFollowUp {
        target: "documents_prefix".into(),
        from: model::workspace::documents_prefix(old_code),
        to: model::workspace::documents_prefix(new_code),
    });
    follow_ups.push(CodeRenameFollowUp {
        target: "finance_prefix".into(),
        from: finance_aggregate::storage_prefix(old_code),
        to: finance_aggregate::storage_prefix(new_code),
    });
    if let Some(url) = repository_url {
        if let Some(rewritten) = rewrite_repository_url(url, old_code, new_code) {
            follow_ups.push(CodeRenameFollowUp {
                target: "repository_url".into(),
                from: url.to_string(),
                to: rewritten,
            });
        }
    }
    follow_ups
}

/// Replace a repository URL's last path segment when it is `old_code`.
#[must_use]
pub fn rewrite_repository_url(url: &str, old_code: &str, new_code: &str) -> Option<String> {
    let trimmed = url.trim_end_matches('/');
    let (prefix, segment) = trimmed.rsplit_once('/')?;
    let (name, git) = segment
        .strip_suffix(".git")
        .map_or((segment, ""), |name| (name, ".git"));
    (name == old_code).then(|| format!("{prefix}/{new_code}{git}"))
}

/// Rename `project_id` to `new_code` and insert its pending follow-up.
///
/// # Errors
/// [`RenameCodeError::Invalid`] for a blank, unchanged, or ill-formed code,
/// [`RenameCodeError::CodeTaken`] when the code is already in use,
/// [`RenameCodeError::Pending`] when a follow-up is still open,
/// [`RenameCodeError::NotFound`] when the Project is gone, or a database error.
pub async fn rename_project_code(
    _application_store: &crate::application_store::ApplicationStore,
    project_id: Uuid,
    new_code: &str,
) -> Result<RenamedProject, RenameCodeError> {
    let pg = crate::postgres::tenancy::db()
        .await
        .map_err(|error| RenameCodeError::Db(error.to_string()))?;
    rename_on(&pg, project_id, new_code).await
}

pub(crate) async fn rename_on(
    pg: &PostgresDb,
    project_id: Uuid,
    new_code: &str,
) -> Result<RenamedProject, RenameCodeError> {
    let new_code =
        projects::normalize_code(new_code).ok_or(RenameCodeError::Invalid(CODE_REQUIRED))?;
    if !projects::is_valid_code(&new_code) {
        return Err(RenameCodeError::Invalid(CODE_SHAPE));
    }
    let mut tx = pg.pool().begin().await.map_err(db)?;
    let current =
        sqlx::query("SELECT code, firm_id, repository_url FROM project WHERE id=$1 FOR UPDATE")
            .bind(project_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?
            .ok_or(RenameCodeError::NotFound)?;
    let old_code: String = current.try_get("code").map_err(db)?;
    if old_code == new_code {
        return Err(RenameCodeError::Invalid(CODE_UNCHANGED));
    }
    let firm_id: Option<Uuid> = current.try_get("firm_id").map_err(db)?;
    let repository_url: Option<String> = current.try_get("repository_url").map_err(db)?;
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM project_code_rename WHERE project_id=$1 AND completed_at IS NULL)",
    )
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    if pending {
        return Err(RenameCodeError::Pending);
    }
    let available: bool = sqlx::query_scalar("SELECT project_code_available($1, $2, $3)")
        .bind(firm_id)
        .bind(&new_code)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    if !available {
        return Err(RenameCodeError::CodeTaken);
    }
    let slug: Option<String> = match firm_id {
        Some(firm_id) => sqlx::query_scalar("SELECT slug FROM firm WHERE id=$1")
            .bind(firm_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?,
        None => None,
    };
    let follow_ups = plan(
        slug.as_deref(),
        &old_code,
        &new_code,
        repository_url.as_deref(),
    );
    let follow_ups_json = serde_json::to_value(&follow_ups)
        .expect("invariant: a follow-up has only string field names");
    let job_id: Uuid = sqlx::query_scalar(
        "INSERT INTO project_code_rename (project_id, firm_id, old_code, new_code, follow_ups) \
         VALUES ($1,$2,$3,$4,$5) RETURNING id",
    )
    .bind(project_id)
    .bind(firm_id)
    .bind(&old_code)
    .bind(&new_code)
    .bind(&follow_ups_json)
    .fetch_one(&mut *tx)
    .await
    .map_err(rename_write)?;
    sqlx::query("SELECT set_config('navigator.project_code_rename', $1, true)")
        .bind(job_id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    sqlx::query("UPDATE project SET code=$2, updated_at=now() WHERE id=$1")
        .bind(project_id)
        .bind(&new_code)
        .execute(&mut *tx)
        .await
        .map_err(rename_write)?;
    tx.commit().await.map_err(db)?;
    let project = crate::postgres::projects::find_by_id_on(pg, project_id)
        .await
        .map_err(|error| RenameCodeError::Db(error.to_string()))?
        .ok_or(RenameCodeError::NotFound)?;
    Ok(RenamedProject {
        project,
        job: ProjectCodeRename {
            id: job_id,
            project_id,
            firm_id,
            old_code,
            new_code,
            follow_ups,
            completed_targets: Vec::new(),
            completed_at: None,
        },
    })
}

/// Write the recorded repository URL and mark that follow-up done.
///
/// # Errors
/// [`RenameCodeError::NotFound`] when the job is missing,
/// [`RenameCodeError::UnknownFollowUp`] when the job has no repository URL to
/// move, [`RenameCodeError::RepositoryUrlChanged`] when the live URL is neither
/// the recorded source nor the recorded destination, or a database error.
pub async fn apply_repository_url(
    pg: &PostgresDb,
    job_id: Uuid,
) -> Result<ProjectCodeRename, RenameCodeError> {
    let mut tx = pg.pool().begin().await.map_err(db)?;
    let job = lock_job(&mut tx, job_id).await?;
    let follow_up = job
        .follow_ups
        .iter()
        .find(|follow_up| follow_up.target == "repository_url")
        .ok_or(RenameCodeError::UnknownFollowUp)?;
    if !job
        .completed_targets
        .iter()
        .any(|done| done == "repository_url")
    {
        let updated = sqlx::query(
            "UPDATE project SET repository_url=$2, updated_at=now() \
             WHERE id=$1 AND repository_url IS NOT DISTINCT FROM $3",
        )
        .bind(job.project_id)
        .bind(&follow_up.to)
        .bind(&follow_up.from)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if updated.rows_affected() != 1 {
            let current: Option<String> =
                sqlx::query_scalar("SELECT repository_url FROM project WHERE id=$1")
                    .bind(job.project_id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db)?;
            if current.as_deref() != Some(follow_up.to.as_str()) {
                return Err(RenameCodeError::RepositoryUrlChanged);
            }
        }
    }
    let job = mark_done(&mut tx, job, "repository_url").await?;
    tx.commit().await.map_err(db)?;
    Ok(job)
}

/// Mark one follow-up done. The job completes when every target is done.
///
/// # Errors
/// [`RenameCodeError::NotFound`] when the job is missing,
/// [`RenameCodeError::UnknownFollowUp`] when `target` is not on the job, or a
/// database error.
pub async fn complete_follow_up(
    pg: &PostgresDb,
    job_id: Uuid,
    target: &str,
) -> Result<ProjectCodeRename, RenameCodeError> {
    let mut tx = pg.pool().begin().await.map_err(db)?;
    let job = lock_job(&mut tx, job_id).await?;
    let job = mark_done(&mut tx, job, target).await?;
    tx.commit().await.map_err(db)?;
    Ok(job)
}

/// Read one rename job.
///
/// # Errors
/// [`RenameCodeError::NotFound`] when the job is missing, or a database error.
pub async fn load(pg: &PostgresDb, job_id: Uuid) -> Result<ProjectCodeRename, RenameCodeError> {
    let row = sqlx::query(
        "SELECT id, project_id, firm_id, old_code, new_code, follow_ups, completed_targets, completed_at \
         FROM project_code_rename WHERE id=$1",
    )
    .bind(job_id)
    .fetch_optional(pg.pool())
    .await
    .map_err(db)?
    .ok_or(RenameCodeError::NotFound)?;
    job_from_row(&row)
}

async fn lock_job(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    job_id: Uuid,
) -> Result<ProjectCodeRename, RenameCodeError> {
    let row = sqlx::query(
        "SELECT id, project_id, firm_id, old_code, new_code, follow_ups, completed_targets, completed_at \
         FROM project_code_rename WHERE id=$1 FOR UPDATE",
    )
    .bind(job_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    .ok_or(RenameCodeError::NotFound)?;
    job_from_row(&row)
}

async fn mark_done(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    mut job: ProjectCodeRename,
    target: &str,
) -> Result<ProjectCodeRename, RenameCodeError> {
    if !job
        .follow_ups
        .iter()
        .any(|follow_up| follow_up.target == target)
    {
        return Err(RenameCodeError::UnknownFollowUp);
    }
    if job.completed_targets.iter().any(|done| done == target) {
        return Ok(job);
    }
    job.completed_targets.push(target.to_string());
    job.completed_targets.sort();
    let finished = job.pending().is_empty();
    sqlx::query(
        "UPDATE project_code_rename \
         SET completed_targets=$2, completed_at=CASE WHEN $3 THEN now() ELSE completed_at END \
         WHERE id=$1",
    )
    .bind(job.id)
    .bind(&job.completed_targets)
    .bind(finished)
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    if finished {
        job.completed_at = Some(Utc::now());
    }
    Ok(job)
}

fn job_from_row(row: &sqlx::postgres::PgRow) -> Result<ProjectCodeRename, RenameCodeError> {
    let follow_ups: serde_json::Value = row.try_get("follow_ups").map_err(db)?;
    let follow_ups = serde_json::from_value(follow_ups)
        .map_err(|error| RenameCodeError::Db(error.to_string()))?;
    Ok(ProjectCodeRename {
        id: row.try_get("id").map_err(db)?,
        project_id: row.try_get("project_id").map_err(db)?,
        firm_id: row.try_get("firm_id").map_err(db)?,
        old_code: row.try_get("old_code").map_err(db)?,
        new_code: row.try_get("new_code").map_err(db)?,
        follow_ups,
        completed_targets: row.try_get("completed_targets").map_err(db)?,
        completed_at: row.try_get("completed_at").map_err(db)?,
    })
}

// `map_err` hands over the owned error. The body only reads it.
#[allow(clippy::needless_pass_by_value)]
fn db(error: sqlx::Error) -> RenameCodeError {
    RenameCodeError::Db(error.to_string())
}

// `map_err` hands over the owned error. The body only reads it.
#[allow(clippy::needless_pass_by_value)]
fn rename_write(error: sqlx::Error) -> RenameCodeError {
    if let sqlx::Error::Database(ref database) = error {
        if database.constraint() == Some("project_code_rename_pending") {
            return RenameCodeError::Pending;
        }
        if database.is_unique_violation() {
            return RenameCodeError::CodeTaken;
        }
    }
    RenameCodeError::Db(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        db, plan, rename_project_code, rename_write, rewrite_repository_url, RenameCodeError,
    };

    #[tokio::test]
    async fn a_rename_waits_on_its_follow_up_and_write_failures_keep_their_meaning() {
        crate::test_support::with_postgres(async {
            let store = crate::application_store::ApplicationStore::uninitialized();
            let project =
                crate::test_support::seed_project_on_firm(&store, None, "Synthetic rename").await;
            let renamed = rename_project_code(&store, project.id, "synthetic-renamed")
                .await
                .unwrap();
            assert_eq!(renamed.project.code, "synthetic-renamed");
            assert_eq!(renamed.job.old_code, project.code);
            assert!(matches!(
                rename_project_code(&store, project.id, "synthetic-again").await,
                Err(RenameCodeError::Pending)
            ));

            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            // Someone already pointed the Project at its renamed repository;
            // any other address is left for a person to resolve.
            let address = |code: &str| format!("https://forge.example/synthetic-firm/{code}");
            let follow_ups = serde_json::json!([{
                "target": "repository_url",
                "from": address(&project.code),
                "to": address("synthetic-renamed"),
            }]);
            sqlx::query("UPDATE project_code_rename SET follow_ups=$2 WHERE id=$1")
                .bind(renamed.job.id)
                .bind(follow_ups)
                .execute(pg.pool())
                .await
                .unwrap();
            let apply = async |current: String| {
                sqlx::query("UPDATE project SET repository_url=$2 WHERE id=$1")
                    .bind(project.id)
                    .bind(current)
                    .execute(pg.pool())
                    .await
                    .unwrap();
                super::apply_repository_url(&pg, renamed.job.id).await
            };
            assert!(matches!(
                apply(address("elsewhere")).await,
                Err(RenameCodeError::RepositoryUrlChanged)
            ));
            for current in [address(&project.code), address("synthetic-renamed")] {
                sqlx::query("UPDATE project_code_rename SET completed_targets=DEFAULT")
                    .execute(pg.pool())
                    .await
                    .unwrap();
                let done = apply(current).await.unwrap();
                assert!(done.pending().is_empty());
                let moved = crate::projects::find_by_id(&store, project.id).await.unwrap();
                assert_eq!(
                    moved.unwrap().repository_url,
                    Some(address("synthetic-renamed"))
                );
            }
            // A second press on a finished follow-up finishes it again.
            super::apply_repository_url(&pg, renamed.job.id).await.unwrap();
            sqlx::query("UPDATE project_code_rename SET completed_at=NULL")
                .execute(pg.pool())
                .await
                .unwrap();
            let second_open_job = sqlx::query(
                "INSERT INTO project_code_rename (project_id, firm_id, old_code, new_code, follow_ups)
                 SELECT project_id, firm_id, new_code, 'synthetic-third', follow_ups
                 FROM project_code_rename WHERE id=$1",
            )
            .bind(renamed.job.id)
            .execute(pg.pool())
            .await
            .unwrap_err();
            assert!(matches!(
                rename_write(second_open_job),
                RenameCodeError::Pending
            ));
            let firm = "INSERT INTO firm (name, slug, status) VALUES ('Synthetic Firm', 'synthetic-taken', 'active')";
            sqlx::query(firm).execute(pg.pool()).await.unwrap();
            let taken = sqlx::query(firm).execute(pg.pool()).await.unwrap_err();
            assert!(matches!(rename_write(taken), RenameCodeError::CodeTaken));
            let missing = sqlx::query("SELECT missing").execute(pg.pool()).await.unwrap_err();
            assert!(matches!(rename_write(missing), RenameCodeError::Db(_)));
            assert!(matches!(
                rename_write(sqlx::Error::PoolClosed),
                RenameCodeError::Db(_)
            ));
            assert!(matches!(db(sqlx::Error::PoolClosed), RenameCodeError::Db(_)));
        })
        .await;
    }

    #[test]
    fn the_plan_names_forgejo_the_folder_and_the_storage_prefixes() {
        let follow_ups = plan(
            Some("synthetic-firm"),
            "synthetic-project",
            "renamed-project",
            Some("https://forge.example/synthetic-firm/synthetic-project.git"),
        );
        let targets: Vec<_> = follow_ups
            .iter()
            .map(|follow_up| follow_up.target.as_str())
            .collect();
        assert_eq!(
            targets,
            [
                "forgejo_repository",
                "project_folder_root",
                "project_folder_client_submissions",
                "documents_prefix",
                "finance_prefix",
                "repository_url",
            ]
        );
        assert_eq!(follow_ups[0].from, "synthetic-firm/synthetic-project");
        assert_eq!(follow_ups[0].to, "synthetic-firm/renamed-project");
        assert_eq!(follow_ups[2].from, "synthetic-project - Client Submissions");
        assert_eq!(follow_ups[3].to, "projects/renamed-project/documents");
        assert_eq!(follow_ups[4].to, "finance/renamed-project");
        assert_eq!(
            follow_ups[5].to,
            "https://forge.example/synthetic-firm/renamed-project.git"
        );
    }

    #[test]
    fn a_repository_url_keeps_its_git_suffix_only_when_the_code_is_the_name() {
        assert_eq!(
            rewrite_repository_url(
                "https://forge.example/synthetic-firm/synthetic-project/",
                "synthetic-project",
                "renamed-project"
            )
            .as_deref(),
            Some("https://forge.example/synthetic-firm/renamed-project")
        );
        assert_eq!(
            rewrite_repository_url(
                "https://forge.example/other/synthetic-project",
                "missing",
                "renamed-project"
            ),
            None
        );
    }
}
