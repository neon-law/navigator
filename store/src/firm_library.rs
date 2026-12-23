//! A Firm's [Firm Library](../../docs/glossary/firm-library.md): the
//! Drafts and defaults every matter of that Firm starts from.
//!
//! The library is one repository in the Firm's organization, named
//! [`REPOSITORY`] — `<firm-slug>/library`, the same path shape as a Project
//! repository, which is why `library` is a reserved Project code. It holds:
//!
//! - `drafts/*.md` — Drafts in exactly the Project repository format,
//!   validated by the same rules and persisted by the same engine
//!   ([`crate::template_source::persist_contents_in`]) into the Firm's own
//!   version line ([`crate::templates::Scope::Firm`]), each pinned to its
//!   commit SHA and body digest.
//! - [`MANIFEST_FILE`] — a closed [`Manifest`] naming the Firm's default
//!   `retainer`.
//! - `clauses/library.yaml` and `retainers/library.yaml` — the Firm's own
//!   Clauses and its Brands' versioned retainer terms
//!   ([`rules::retainers`]), composed into its Drafts.
//!
//! The library is read the way a Project repository is: from the bare
//! repository store at `main`'s HEAD, when a door needs it. A Firm with no
//! library repository, or one with no commits, has no library — every
//! caller then behaves exactly as it does without one.

use std::sync::Arc;

use cloud::forge::ForgeService as _;
use cloud::StorageService;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::template_source::{Persisted, TemplateSourceError};
use crate::templates::{Scope, Template, TemplateError};

/// The library's repository name inside the Firm's organization. Reserved
/// as a Project code (`cloud::workspace::RESERVED_PROJECT_CODES`).
pub const REPOSITORY: &str = "library";

/// The library's root manifest.
pub const MANIFEST_FILE: &str = "library.yaml";

const CLAUSES_FILE: &str = "clauses/library.yaml";

/// `library.yaml`. Closed: an unknown key is refused, so a misspelt
/// `retainer` cannot silently leave the Firm on the shared default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// The Template code every new matter of this Firm opens on: a Draft in
    /// the library, or a shared-catalog code. Its `kind` must open a matter.
    #[serde(default)]
    pub retainer: Option<String>,
}

/// Errors reading or syncing a Firm Library.
#[derive(Debug, thiserror::Error)]
pub enum FirmLibraryError {
    #[error("firm `{0}` does not exist")]
    FirmNotFound(Uuid),
    #[error("`library.yaml` is invalid: {0}")]
    Manifest(String),
    #[error("library retainer `{0}` names no Draft in the library or the shared catalog")]
    RetainerNotFound(String),
    #[error("library retainer `{code}` is kind `{kind}`, which does not open a matter")]
    RetainerDoesNotOpenAMatter { code: String, kind: String },
    #[error(transparent)]
    Source(#[from] TemplateSourceError),
    #[error("template: {0}")]
    Template(#[from] TemplateError),
    #[error("repo: {0}")]
    Repo(#[from] repos::RepoError),
    #[error("{0}")]
    Store(String),
}

/// The library's name in the bare repository store: `<firm-slug>/library`,
/// its path on the forge. No Project code contains `/`, so it cannot
/// collide with a Project repository.
#[must_use]
pub fn repository_name(firm_slug: &str) -> String {
    format!("{firm_slug}/{REPOSITORY}")
}

/// Ensure the Firm's private Library has a verified `main` commit.
pub(crate) async fn provision_on_forgejo(
    forge: &cloud::ForgejoForge,
) -> Result<String, cloud::forge::ForgeError> {
    use cloud::forge::ForgeError;

    let repository = if let Some(repository) = forge.lookup(REPOSITORY, true).await? {
        repository
    } else {
        forge.ensure_repository(REPOSITORY).await?;
        forge
            .lookup(REPOSITORY, true)
            .await?
            .ok_or(ForgeError::Api {
                action: "verifying the Firm Library",
                status: 404,
            })?
    };
    if !forge.verify_repository_url(REPOSITORY, &repository.url) {
        return Err(ForgeError::ForeignRepository {
            name: repository.name,
        });
    }
    let head = if let Some(head) = forge.head_commit_sha(REPOSITORY).await? {
        head
    } else {
        if forge.repository_is_empty(REPOSITORY).await? != Some(true) {
            return Err(ForgeError::RepositoryNotEmpty {
                name: repository.name,
            });
        }
        let files = [(MANIFEST_FILE.into(), "{}\n".into())];
        let digest = project_scaffold::source_tree_digest(&files);
        forge
            .initialize_source(
                REPOSITORY,
                &files.into_iter().collect(),
                &digest,
                "Initialize Firm Library",
            )
            .await?
    };
    if !matches!(head.len(), 40 | 64) || !head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(ForgeError::Unsupported(
            "Forgejo did not return an exact Firm Library main commit",
        ));
    }
    Ok(head)
}

/// Parse `library.yaml`.
///
/// # Errors
/// [`FirmLibraryError::Manifest`] for malformed YAML or an unknown key.
pub fn parse_manifest(raw: &str) -> Result<Manifest, FirmLibraryError> {
    if raw.trim().is_empty() {
        return Ok(Manifest::default());
    }
    let mut manifest: Manifest =
        serde_yaml::from_str(raw).map_err(|error| FirmLibraryError::Manifest(error.to_string()))?;
    manifest.retainer = manifest
        .retainer
        .map(|code| code.trim().to_string())
        .filter(|code| !code.is_empty());
    Ok(manifest)
}

/// One read of the library at `main`'s HEAD.
struct Snapshot {
    commit_sha: String,
    tree: Vec<(String, Vec<u8>)>,
}

/// Read the library at HEAD, or `None` when the Firm has no library
/// repository or it has no commits. Reading never creates the repository.
async fn snapshot(
    repo: &repos::RepoStore,
    firm_slug: &str,
) -> Result<Option<Snapshot>, FirmLibraryError> {
    let name = repository_name(firm_slug);
    let repo = repo.clone();
    tokio::task::spawn_blocking(move || {
        if !repo.exists_code(&name) {
            return Ok(None);
        }
        let Some(commit_sha) = repo.head_oid_code(&name)? else {
            return Ok(None);
        };
        let tree = repo.read_head_tree_code(&name)?;
        Ok(Some(Snapshot { commit_sha, tree }))
    })
    .await
    .map_err(|error| FirmLibraryError::Store(error.to_string()))?
}

fn manifest_of(tree: &[(String, Vec<u8>)]) -> Result<Manifest, FirmLibraryError> {
    let Some((_, bytes)) = tree.iter().find(|(path, _)| path == MANIFEST_FILE) else {
        return Ok(Manifest::default());
    };
    let raw = std::str::from_utf8(bytes)
        .map_err(|_| FirmLibraryError::Manifest("not UTF-8".to_string()))?;
    parse_manifest(raw)
}

fn clauses_of(
    tree: &[(String, Vec<u8>)],
) -> Result<Vec<rules::clauses::LibraryClause>, FirmLibraryError> {
    let file = |name: &str| {
        tree.iter()
            .find(|(path, _)| path == name)
            .map(|(_, bytes)| {
                std::str::from_utf8(bytes).map_err(|_| {
                    TemplateSourceError::Composition(format!("Firm Library `{name}` must be UTF-8"))
                })
            })
            .transpose()
    };
    Ok(
        rules::retainers::firm_library(file(CLAUSES_FILE)?, file(rules::retainers::LIBRARY_FILE)?)
            .map_err(TemplateSourceError::Composition)?,
    )
}

pub(crate) async fn clauses_from_repo(
    application_store: &ApplicationStore,
    repo: &repos::RepoStore,
    firm_id: Uuid,
) -> Result<Option<Vec<rules::clauses::LibraryClause>>, FirmLibraryError> {
    let slug = firm_slug(application_store, firm_id).await?;
    snapshot(repo, &slug)
        .await?
        .map(|snapshot| clauses_of(&snapshot.tree))
        .transpose()
}

/// The Firm Library's Clauses and retainer revisions at the Forgejo
/// repository's HEAD, or none when Forgejo is not configured.
///
/// # Errors
/// An unreachable forge or a malformed library.
pub async fn clauses_from_forgejo(
    application_store: &ApplicationStore,
    firm_id: Uuid,
) -> Result<Vec<rules::clauses::LibraryClause>, TemplateSourceError> {
    if std::env::var(cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV).is_err()
        || std::env::var(cloud::forgejo_organization::FORGEJO_IDENTITY_DIR).is_err()
    {
        return Ok(Vec::new());
    }
    let forge = crate::project_surfaces::forgejo_for_firm_from_projection(
        application_store,
        Some(firm_id),
        |key| std::env::var(key).ok(),
    )
    .await
    .map_err(|_| TemplateSourceError::PublicationUnavailable)?;
    let repo = forge
        .lookup(REPOSITORY, false)
        .await
        .map_err(|_| TemplateSourceError::PublicationUnavailable)?;
    let Some(repo) = repo else {
        return Ok(Vec::new());
    };
    if !forge.verify_repository_url(REPOSITORY, &repo.url) {
        return Err(TemplateSourceError::PublicationUnavailable);
    }
    let Some(head) = forge
        .head_commit_sha(REPOSITORY)
        .await
        .map_err(|_| TemplateSourceError::PublicationUnavailable)?
    else {
        return Ok(Vec::new());
    };
    let mut sources = Vec::new();
    for file in [CLAUSES_FILE, rules::retainers::LIBRARY_FILE] {
        sources.push(
            forge
                .read_file_at(REPOSITORY, file, Some(&head))
                .await
                .map_err(|_| TemplateSourceError::PublicationUnavailable)?,
        );
    }
    rules::retainers::firm_library(sources[0].as_deref(), sources[1].as_deref())
        .map_err(TemplateSourceError::Composition)
}

/// Every Draft code directly under the blueprint directory.
fn draft_codes(tree: &[(String, Vec<u8>)]) -> Vec<String> {
    let mut codes: Vec<String> = tree
        .iter()
        .filter_map(|(path, _)| {
            let relative = path
                .strip_prefix("drafts/")
                .or_else(|| path.strip_prefix("templates/"))?;
            if relative.contains('/') {
                return None;
            }
            relative.strip_suffix(".md").map(ToOwned::to_owned)
        })
        .collect();
    codes.sort();
    codes.dedup();
    codes
}

async fn firm_slug(
    application_store: &ApplicationStore,
    firm_id: Uuid,
) -> Result<String, FirmLibraryError> {
    Ok(crate::firms::find_by_id(application_store, firm_id)
        .await
        .map_err(|error| FirmLibraryError::Store(error.to_string()))?
        .ok_or(FirmLibraryError::FirmNotFound(firm_id))?
        .slug)
}

/// What one [`sync`] persisted.
#[derive(Debug)]
pub struct Synced {
    /// The library commit read.
    pub commit_sha: String,
    /// The now-current Firm version of every library Draft, by code.
    pub templates: Vec<Template>,
    /// The Template the manifest's `retainer` names, when it names one.
    pub retainer: Option<Template>,
}

/// Read the Firm's library at HEAD and persist every Draft as the Firm's
/// current version, then resolve the manifest's retainer. `Ok(None)` when
/// the Firm has no library.
///
/// Idempotent: byte-identical Drafts re-read at a later commit write
/// nothing. Fails closed: one invalid Draft, an invalid manifest, or a
/// retainer that names nothing (or a kind that does not open a matter)
/// refuses the whole sync, and callers fall back to the shared defaults.
///
/// # Errors
/// [`FirmLibraryError`] for any of the refusals above, or a store fault.
pub async fn sync(
    application_store: &ApplicationStore,
    storage: &Arc<dyn StorageService>,
    repo: &repos::RepoStore,
    firm_id: Uuid,
) -> Result<Option<Synced>, FirmLibraryError> {
    let slug = firm_slug(application_store, firm_id).await?;
    let Some(snapshot) = snapshot(repo, &slug).await? else {
        return Ok(None);
    };
    let manifest = manifest_of(&snapshot.tree)?;
    let clauses = clauses_of(&snapshot.tree)?;
    let mut templates = Vec::new();
    for code in draft_codes(&snapshot.tree) {
        let contents = crate::template_source::selected_blueprint(snapshot.tree.clone(), &code)?;
        let persisted = crate::template_source::persist_with_clauses(
            application_store,
            storage,
            Scope::Firm(firm_id),
            &code,
            contents,
            snapshot.commit_sha.clone(),
            &clauses,
        )
        .await?;
        templates.push(persisted.template);
    }
    let retainer = match manifest.retainer {
        Some(code) => Some(retainer_template(application_store, firm_id, &code).await?),
        None => None,
    };
    Ok(Some(Synced {
        commit_sha: snapshot.commit_sha,
        templates,
        retainer,
    }))
}

async fn retainer_template(
    application_store: &ApplicationStore,
    firm_id: Uuid,
    code: &str,
) -> Result<Template, FirmLibraryError> {
    let template = crate::templates::resolve_for_firm(application_store, firm_id, code)
        .await?
        .ok_or_else(|| FirmLibraryError::RetainerNotFound(code.to_string()))?;
    let opens = template
        .kind
        .as_deref()
        .and_then(rules::kind::Kind::parse)
        .is_some_and(rules::kind::Kind::opens_a_matter);
    if !opens {
        return Err(FirmLibraryError::RetainerDoesNotOpenAMatter {
            code: code.to_string(),
            kind: template.kind.unwrap_or_else(|| "none".to_string()),
        });
    }
    Ok(template)
}

/// Persist one library Draft as the Firm's current version of `code` — the
/// notation-create step after a Project repository miss. `Ok(None)` when
/// the Firm has no library or the library has no such Draft.
///
/// # Errors
/// [`FirmLibraryError`] for an invalid Draft (it is in the library, so it
/// refuses rather than falling through) or a store fault.
pub async fn persist_draft(
    application_store: &ApplicationStore,
    storage: &Arc<dyn StorageService>,
    repo: &repos::RepoStore,
    firm_id: Uuid,
    code: &str,
) -> Result<Option<Persisted>, FirmLibraryError> {
    let slug = firm_slug(application_store, firm_id).await?;
    let Some(snapshot) = snapshot(repo, &slug).await? else {
        return Ok(None);
    };
    let clauses = clauses_of(&snapshot.tree)?;
    let contents = match crate::template_source::selected_blueprint(snapshot.tree, code) {
        Ok(contents) => contents,
        Err(TemplateSourceError::TemplateNotFound { .. }) => return Ok(None),
        Err(other) => return Err(other.into()),
    };
    Ok(Some(
        crate::template_source::persist_with_clauses(
            application_store,
            storage,
            Scope::Firm(firm_id),
            code,
            contents,
            snapshot.commit_sha,
            &clauses,
        )
        .await?,
    ))
}

/// Where one Firm's library lives, as a Person who belongs to that Firm
/// reads it: the Firm's name and slug and the `https` clone URL of
/// `<organization>/library` on this deployment's Forgejo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Location {
    pub firm_id: Uuid,
    pub name: String,
    pub slug: String,
    /// `None` when the Firm has no recorded Forgejo organization or the
    /// deployment has no Forgejo.
    pub repository_url: Option<String>,
    /// Supplemental Firm rules, visible only to the Firm's own team and Owners.
    pub rules_repository_url: Option<String>,
    /// The Google shared drive that holds the Firm's Project repositories on a
    /// Mac, visible only to the Firm's own team and Owners.
    pub shared_folder: Option<String>,
}

fn forgejo_repository_url(root: &str, organization: &str, name: &str) -> Option<String> {
    let mut url = url::Url::parse(root.trim()).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || matches!(organization, "" | "." | "..")
        || organization.contains(['/', '\\'])
    {
        return None;
    }
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .extend([organization, name]);
    Some(url.into())
}

/// Browser URL for the rules repository of an already authorized Firm.
pub async fn rules_repository_url(
    pg: &crate::postgres::PostgresDb,
    firm_id: Uuid,
    forgejo_root: &str,
) -> Result<Option<String>, sqlx::Error> {
    let binding: Option<(String, String)> = sqlx::query_as(
        "SELECT o.organization, f.rules_repository FROM firm f
         JOIN firm_forgejo_organization o ON o.firm_id = f.id
         WHERE f.id = $1 AND f.rules_repository IS NOT NULL",
    )
    .bind(firm_id)
    .fetch_optional(pg.pool())
    .await?;
    Ok(binding.and_then(|(organization, name)| {
        forgejo_repository_url(forgejo_root, &organization, &name)
    }))
}

/// Every Firm `person_id` belongs to — a Firm role (`person_firm_role`),
/// participation in a Project the Firm owns (`project.firm_id`), or the
/// deployment-wide Owner tier (`person.role = 'owner'`, which is never a
/// per-Firm row; see `store::firms`) — with its library's [`Location`],
/// sorted by slug. No other Firm is ever listed.
///
/// `forgejo_root` is the deployment's Forgejo root URL
/// (`NAVIGATOR_FORGEJO_ROOT_URL`); the organization is the Firm's own
/// `firm_forgejo_organization` row.
///
/// # Errors
/// A PostgreSQL failure.
pub async fn locations_for_person(
    pg: &crate::postgres::PostgresDb,
    person_id: Uuid,
    forgejo_root: Option<&str>,
) -> Result<Vec<Location>, sqlx::Error> {
    type LocationRow = (
        Uuid,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let rows: Vec<LocationRow> = sqlx::query_as(
        "SELECT f.id, f.name, f.slug, o.organization,
           CASE WHEN team.member THEN f.rules_repository END,
           CASE WHEN team.member THEN d.shared_folder END
         FROM firm f \
         CROSS JOIN LATERAL (SELECT \
           EXISTS (SELECT 1 FROM person_firm_role r WHERE r.firm_id = f.id AND r.person_id = $1) \
           OR EXISTS (SELECT 1 FROM person p WHERE p.id = $1 AND p.role = 'owner') AS member) team \
         LEFT JOIN firm_drive_settings d ON d.firm_id = f.id \
         LEFT JOIN firm_forgejo_organization o ON o.firm_id = f.id \
         WHERE f.slug IS NOT NULL AND ( \
           EXISTS (SELECT 1 FROM person_firm_role r WHERE r.firm_id = f.id AND r.person_id = $1) \
           OR EXISTS (SELECT 1 FROM person_project_role pr JOIN project p ON p.id = pr.project_id \
                      WHERE p.firm_id = f.id AND pr.person_id = $1) \
           OR EXISTS (SELECT 1 FROM person p WHERE p.id = $1 AND p.role = 'owner')) \
         ORDER BY f.slug",
    )
    .bind(person_id)
    .fetch_all(pg.pool())
    .await?;
    let root = forgejo_root
        .map(|root| root.trim().trim_end_matches('/'))
        .filter(|root| !root.is_empty());
    Ok(rows
        .into_iter()
        .map(
            |(firm_id, name, slug, organization, rules, shared_folder)| Location {
                firm_id,
                name,
                slug,
                repository_url: root
                    .zip(organization.as_deref())
                    .map(|(root, organization)| format!("{root}/{organization}/{REPOSITORY}.git")),
                rules_repository_url: root
                    .zip(organization.as_deref())
                    .zip(rules.as_deref())
                    .and_then(|((root, organization), name)| {
                        forgejo_repository_url(root, organization, &format!("{name}.git"))
                    }),
                shared_folder,
            },
        )
        .collect())
}

/// [`sync`] against the process's configured repository store, for the
/// matter-opening doors. Never an error: a process with no repository
/// store yields `None`, as [`sync_or_default`] does for the rest.
pub async fn sync_configured(
    application_store: &ApplicationStore,
    storage: &Arc<dyn StorageService>,
    firm_id: Uuid,
) -> Option<Synced> {
    let repo = repos::RepoStore::from_env().ok()?;
    sync_or_default(application_store, storage, &repo, firm_id).await
}

/// [`sync`], never an error: a Firm with no library or a library that fails
/// to sync (logged) yields `None`, and the caller keeps its shared default.
pub async fn sync_or_default(
    application_store: &ApplicationStore,
    storage: &Arc<dyn StorageService>,
    repo: &repos::RepoStore,
    firm_id: Uuid,
) -> Option<Synced> {
    match sync(application_store, storage, repo, firm_id).await {
        Ok(synced) => synced,
        Err(error) => {
            tracing::warn!(%firm_id, error = %error, "firm library: sync refused; using shared defaults");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn provision_creates_and_seeds_one_private_library_and_adopts_it_on_retry() {
        use serde_json::json;
        use wiremock::matchers::{body_json, body_partial_json, header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let origin = server.uri();
        let route = "/api/v1/repos/sample-firm/library";
        let repo = |empty| {
            json!({
                "html_url": format!("{origin}/sample-firm/library"), "name": REPOSITORY,
                "private": true, "owner": { "login": "sample-firm" }, "empty": empty
            })
        };
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/orgs/sample-firm/repos"))
            .and(header("authorization", "token fixture-only"))
            .and(body_json(json!({
                "name": REPOSITORY, "private": true, "auto_init": false, "default_branch": "main"
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(repo(true)))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(repo(true)))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(repo(false)))
            .mount(&server)
            .await;

        let sha = "a".repeat(40);
        let branch = format!("{route}/branches/main");
        Mock::given(method("GET"))
            .and(path(&branch))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(branch))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "commit": { "id": sha } })),
            )
            .mount(&server)
            .await;
        let digest = project_scaffold::source_tree_digest(&[(MANIFEST_FILE.into(), "{}\n".into())]);
        Mock::given(method("GET"))
            .and(path(format!("{route}/git/commits/{sha}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "commit": { "message": format!("Initialize Firm Library\n\nSource-Tree: {digest}") }
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{route}/contents")))
            .and(header("authorization", "token fixture-only"))
            .and(body_partial_json(json!({
                "branch": "main", "files": [{
                    "operation": "create", "path": MANIFEST_FILE, "content": "e30K"
                }]
            })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "commit": { "sha": sha } })),
            )
            .expect(1)
            .mount(&server)
            .await;

        let forge = cloud::ForgejoForge::new(&origin, "sample-firm", "fixture-only").unwrap();
        assert_eq!(provision_on_forgejo(&forge).await.unwrap(), sha);
        assert_eq!(provision_on_forgejo(&forge).await.unwrap(), sha);
    }

    #[tokio::test]
    async fn provision_preserves_a_populated_library_without_main() {
        use serde_json::json;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let origin = server.uri();
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/sample-firm/library"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "html_url": format!("{origin}/sample-firm/library"), "name": REPOSITORY,
                "private": true, "owner": { "login": "sample-firm" }, "empty": false
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        let forge = cloud::ForgejoForge::new(&origin, "sample-firm", "fixture-only").unwrap();
        assert!(matches!(
            provision_on_forgejo(&forge).await,
            Err(cloud::forge::ForgeError::RepositoryNotEmpty { .. })
        ));
    }

    #[test]
    fn the_manifest_is_closed_and_trims_its_retainer() {
        assert_eq!(
            parse_manifest("retainer: \" firm_retainer \"\n").unwrap(),
            Manifest {
                retainer: Some("firm_retainer".into())
            }
        );
        assert_eq!(parse_manifest("").unwrap(), Manifest::default());
        assert!(matches!(
            parse_manifest("retainr: firm_retainer\n"),
            Err(FirmLibraryError::Manifest(_))
        ));
    }

    // Needs a live PostgreSQL; self-skips without one.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_person_lists_only_the_firms_they_belong_to_with_each_librarys_clone_url() {
        let (options, database) = crate::postgres::fixtures::fresh_schema().await;
        let pg = crate::postgres::fixtures::connect(&options, &database).await;
        let [member, participant, outsider, owner, firm_a, firm_b, firm_c, firm_d, entity] =
            std::array::from_fn(|_| Uuid::now_v7());
        // Firm A and Firm B each have an organization; `member` holds a Firm
        // role in A only. `participant` is a client on one of Firm C's
        // Projects. `owner` holds no membership row
        // at all: Owner is a deployment-wide tier on `person.role` (see
        // `store::firms`), never a per-Firm row.
        let seed = format!(
            "INSERT INTO person (id,name,email) VALUES \
               ('{member}','Synthetic Person','{member}@example.com'), \
               ('{participant}','Synthetic Person','{participant}@example.com'), \
               ('{outsider}','Synthetic Person','{outsider}@example.com'), \
               ('{owner}','Synthetic Person','{owner}@example.com'); \
             UPDATE person SET role = 'owner' WHERE id = '{owner}'; \
             INSERT INTO firm (id,name,slug,status) VALUES ('{firm_a}','Example Firm A','example-a','active'), \
               ('{firm_b}','Example Firm B','example-b','active'), ('{firm_c}','Example Firm C','example-c','active'), \
               ('{firm_d}','Example Firm D','example-d','active'); \
             INSERT INTO firm_forgejo_organization (firm_id,organization,forgejo_id,owner_login) VALUES \
               ('{firm_a}','renamed-a',1,'synthetic-owner'), ('{firm_b}','renamed-b',2,'synthetic-owner'), \
               ('{firm_c}','renamed-c',3,'synthetic-owner'); \
             UPDATE firm SET rules_repository = 'team-rules' WHERE id IN ('{firm_a}', '{firm_b}', '{firm_c}'); \
             INSERT INTO firm_drive_settings (firm_id,google_drive,shared_folder) VALUES \
               ('{firm_a}',false,'Example Team'), ('{firm_c}',false,'Other Team'); \
             INSERT INTO person_firm_role (person_id,firm_id,membership) VALUES ('{member}','{firm_a}','lawyer'); \
             INSERT INTO entity_type (id,name) VALUES ('{entity}','Synthetic Entity Type'); \
             INSERT INTO jurisdiction (id,name) VALUES ('{entity}','Synthetic Jurisdiction'); \
             INSERT INTO entity (id,name,entity_type_id,jurisdiction_id) \
               VALUES ('{entity}','Synthetic Entity','{entity}','{entity}'); \
             INSERT INTO project (id,code,name,status,entity_id,firm_id) \
               VALUES ('{entity}','example-matter','Synthetic Matter','active','{entity}','{firm_c}'); \
             INSERT INTO person_project_role (person_id,project_id,participation) \
               VALUES ('{participant}','{entity}','client');"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(seed))
            .execute(pg.pool())
            .await
            .unwrap();

        let forge = "https://forge.example.test/";
        for (firm, expected) in [
            (
                firm_a,
                Some("https://forge.example.test/renamed-a/team-rules"),
            ),
            (
                firm_b,
                Some("https://forge.example.test/renamed-b/team-rules"),
            ),
            (firm_d, None),
        ] {
            let url = rules_repository_url(&pg, firm, forge).await.unwrap();
            assert_eq!(url.as_deref(), expected);
        }
        let root = Some(forge);
        assert_eq!(
            locations_for_person(&pg, member, root).await.unwrap(),
            vec![Location {
                firm_id: firm_a,
                name: "Example Firm A".into(),
                slug: "example-a".into(),
                repository_url: Some("https://forge.example.test/renamed-a/library.git".into()),
                rules_repository_url: Some(
                    "https://forge.example.test/renamed-a/team-rules.git".into()
                ),
                shared_folder: Some("Example Team".into()),
            }],
            "a Firm A member never sees Firm B"
        );
        assert_eq!(
            locations_for_person(&pg, participant, root).await.unwrap(),
            vec![Location {
                firm_id: firm_c,
                name: "Example Firm C".into(),
                slug: "example-c".into(),
                repository_url: Some("https://forge.example.test/renamed-c/library.git".into()),
                rules_repository_url: None,
                shared_folder: None,
            }],
            "a client-side participant receives no rules repository URL"
        );
        assert!(locations_for_person(&pg, outsider, root)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            locations_for_person(&pg, owner, root).await.unwrap(),
            vec![
                Location {
                    firm_id: firm_a,
                    name: "Example Firm A".into(),
                    slug: "example-a".into(),
                    repository_url: Some("https://forge.example.test/renamed-a/library.git".into()),
                    rules_repository_url: Some(
                        "https://forge.example.test/renamed-a/team-rules.git".into()
                    ),
                    shared_folder: Some("Example Team".into()),
                },
                Location {
                    firm_id: firm_b,
                    name: "Example Firm B".into(),
                    slug: "example-b".into(),
                    repository_url: Some("https://forge.example.test/renamed-b/library.git".into()),
                    rules_repository_url: Some(
                        "https://forge.example.test/renamed-b/team-rules.git".into()
                    ),
                    shared_folder: None,
                },
                Location {
                    firm_id: firm_c,
                    name: "Example Firm C".into(),
                    slug: "example-c".into(),
                    repository_url: Some("https://forge.example.test/renamed-c/library.git".into()),
                    rules_repository_url: Some(
                        "https://forge.example.test/renamed-c/team-rules.git".into()
                    ),
                    shared_folder: Some("Other Team".into()),
                },
                Location {
                    firm_id: firm_d,
                    name: "Example Firm D".into(),
                    slug: "example-d".into(),
                    repository_url: None,
                    rules_repository_url: None,
                    shared_folder: None,
                },
            ],
            "the deployment-wide Owner sees every Firm, with no membership row"
        );
        assert_eq!(
            locations_for_person(&pg, member, None).await.unwrap()[0].repository_url,
            None,
            "no Forgejo configured"
        );
    }
}
