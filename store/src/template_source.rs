//! The shared `read-repo → validate → persist` engine.
//!
//! One library function that turns a template authored as a file in a
//! Project's git repo into a persisted, immutable Template version — the
//! single seam `notation create` runs before opening a notation, called
//! identically by `web` and `cli` (docs/project-repositories.md, the
//! Shared-engine invariant of issue #252). It is layered on the three
//! seams it must not reimplement:
//!
//! - [`repos::RepoStore`] — read the Project's chosen blueprint directory from `refs/heads/main`
//!   at HEAD and pin the commit SHA it was read from.
//! - [`rules`] — validate with the same rule set `navigator project gate` runs,
//!   and **refuse on any blocking (Error-severity) violation**. Unlike the
//!   `navigator site seed` batch seeder, which *skips* a bad file, a notation
//!   must never open from an invalid template, so `create` fails loudly.
//! - [`crate::templates::save_version`] — append an immutable, project-scoped
//!   version (retiring the prior one only when the bytes changed), pinned by
//!   its content-addressed body asset (the content hash) plus the commit SHA.
//!
//! The `(commit SHA + content hash)` pin a notation inherits is exactly this
//! version: `notation.template_id` → the row this writes → its
//! `source_commit_sha` and `body_sha256`, which `notations::create` copies
//! onto the Notation.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::Arc;

use cloud::{forge::ForgeService, StorageService};
use serde::Deserialize;
use uuid::Uuid;

/// A Template version persisted from a Project's git repo.
#[derive(Debug)]
pub struct Persisted {
    /// The now-current Template row the notation will pin via `template_id`.
    pub template: crate::templates::Template,
    /// Commit SHA of `refs/heads/main` the version was read from.
    pub commit_sha: String,
    /// Whether a new version row was written. `false` means the repo bytes
    /// were byte-identical to the current version — nothing changed, and
    /// the existing (earlier-provenance) row is returned unchanged.
    pub written: bool,
}

/// Errors from [`persist_from_repo`].
#[derive(Debug, thiserror::Error)]
pub enum TemplateSourceError {
    #[error("project `{0}` git repo has no commits yet — nothing to read a template from")]
    RepoEmpty(Uuid),
    #[error("no template `{code}` in the project repo at HEAD")]
    TemplateNotFound { code: String },
    #[error(
        "Project repo contains both `templates/` and `drafts/`; choose one blueprint directory"
    )]
    AmbiguousBlueprintDirectories,
    #[error("invalid Project blueprint layout: {0}")]
    InvalidLayout(String),
    #[error("template `{code}` has {} blocking rule violation(s); refusing to open a notation from an invalid template", .violations.len())]
    Invalid {
        code: String,
        violations: Vec<rules::Violation>,
    },
    #[error("Clause composition: {0}")]
    Composition(String),
    #[error("published Project Drafts are unavailable from the authoritative forge")]
    PublicationUnavailable,
    #[error("Draft `{code}` is kind `{kind}`, which cannot open a Notation")]
    UnsupportedKind { code: String, kind: String },
    #[error("template `{0}` body is not valid UTF-8")]
    NotUtf8(String),
    #[error("repo: {0}")]
    Repo(#[from] repos::RepoError),
    #[error("asset: {0}")]
    Asset(#[from] crate::assets::AssetError),
    #[error("template: {0}")]
    Template(#[from] crate::templates::TemplateError),
    /// A store lookup this module makes through a seam that owns its own
    /// error type (projects, questions).
    #[error("{0}")]
    Store(String),
}

/// The template frontmatter fields that make up a version's spec, plus the
/// question codes to register. Mirrors the shape the batch importer parses.
#[derive(Debug, Default, Deserialize)]
struct Frontmatter {
    title: Option<String>,
    respondent_type: Option<String>,
    /// forms-registry code (`form:` key) for a government-form template.
    #[serde(default)]
    form: Option<String>,
    /// Declared notation kind (`retainer`/`letter`/`filing`) from the
    /// `kind:` key; `None` until declared.
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    questionnaire: Option<BTreeMap<String, BTreeMap<String, String>>>,
    #[serde(default)]
    workflow: Option<BTreeMap<String, BTreeMap<String, String>>>,
}

/// Select and validate a Project blueprint from one pinned Git tree.
pub(crate) fn selected_blueprint(
    tree: Vec<(String, Vec<u8>)>,
    code: &str,
) -> Result<String, TemplateSourceError> {
    let selection = rules::project_blueprints::select(
        tree.iter().any(|(path, _)| path.starts_with("templates/")),
        tree.iter().any(|(path, _)| path.starts_with("drafts/")),
    );
    let directory = match selection {
        rules::project_blueprints::BlueprintSelection::Selected(directory) => directory,
        rules::project_blueprints::BlueprintSelection::Absent => {
            return Err(TemplateSourceError::TemplateNotFound {
                code: code.to_string(),
            });
        }
        rules::project_blueprints::BlueprintSelection::Ambiguous => {
            return Err(TemplateSourceError::AmbiguousBlueprintDirectories);
        }
    };
    let rel_path = format!("{}/{code}.md", directory.as_str());
    let prefix = format!("{}/", directory.as_str());
    for (path, _) in &tree {
        let Some(relative) = path.strip_prefix(&prefix) else {
            continue;
        };
        if relative.contains('/')
            || std::path::Path::new(relative)
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                != Some("md")
        {
            return Err(TemplateSourceError::InvalidLayout(format!(
                "`{path}` must be a direct Markdown file under `{}/`",
                directory.as_str()
            )));
        }
    }
    let bytes = tree
        .into_iter()
        .find(|(path, _)| path == &rel_path)
        .map(|(_, bytes)| bytes)
        .ok_or_else(|| TemplateSourceError::TemplateNotFound {
            code: code.to_string(),
        })?;
    let contents =
        String::from_utf8(bytes).map_err(|_| TemplateSourceError::NotUtf8(code.to_string()))?;
    Ok(contents)
}

#[cfg(test)]
#[test]
fn an_unfinished_engagement_source_is_not_a_published_blueprint() {
    let tree = vec![(
        "draft-only/onboarding__letter.md".into(),
        b"---\nkind: onboarding\n---\nDrafting reminder.\n".to_vec(),
    )];
    assert!(matches!(
        selected_blueprint(tree, "onboarding__letter"),
        Err(TemplateSourceError::TemplateNotFound { .. })
    ));
}

/// The Draft files and the single revision from which they were read.
pub struct PublishedDraftTree {
    pub revision: String,
    pub files: Vec<(String, Vec<u8>)>,
}

impl PublishedDraftTree {
    /// Resolve one Draft from this verified Project revision.
    ///
    /// # Errors
    /// The Draft could be absent or the Project's source layout invalid.
    pub fn draft(self, code: &str) -> Result<(String, String), TemplateSourceError> {
        Ok((selected_blueprint(self.files, code)?, self.revision))
    }
}

/// Read Drafts at the tip of a Project's verified Forgejo `main`.
/// `None` means the Project has no source on this deployment's Forgejo.
///
/// A stored GitHub snapshot URL does not skip this read: the Firm's Forgejo
/// repository named for the Project code is the publication source.
///
/// # Errors
/// A configured but unreadable Project source yields an availability error.
pub async fn forgejo_draft_tree(
    application_store: &crate::application_store::ApplicationStore,
    project: &crate::projects::Project,
) -> Result<Option<PublishedDraftTree>, TemplateSourceError> {
    use cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV;
    let Some(root) = std::env::var(NAVIGATOR_FORGEJO_ROOT_URL_ENV)
        .ok()
        .and_then(|root| url::Url::parse(&root).ok())
    else {
        return Ok(None);
    };
    let stored = project.repository_url.as_deref();
    let on_this_forge = stored_repository_is_this_forge(&root, stored);
    let forge = match crate::project_surfaces::forgejo_for_firm_from_projection(
        application_store,
        project.firm_id,
        |key| std::env::var(key).ok(),
    )
    .await
    {
        Ok(forge) => forge,
        Err(_) if !on_this_forge => return Ok(None),
        Err(_) => return Err(TemplateSourceError::PublicationUnavailable),
    };
    forgejo_drafts_for_project(&forge, &project.code, stored).await
}

fn stored_repository_is_this_forge(root: &url::Url, stored: Option<&str>) -> bool {
    stored
        .and_then(|url| url::Url::parse(url).ok())
        .is_some_and(|repository| repository.origin() == root.origin())
}

/// Read Drafts from the stored Forgejo URL when it is this forge, otherwise
/// look the Project up by code so a GitHub snapshot URL still opens the
/// authoritative Draft.
async fn forgejo_drafts_for_project(
    forge: &cloud::ForgejoForge,
    code: &str,
    stored_repository: Option<&str>,
) -> Result<Option<PublishedDraftTree>, TemplateSourceError> {
    if let Some(url) = stored_repository.filter(|url| forge.verify_repository_url(code, url)) {
        return read_forgejo_drafts(forge, code, url).await;
    }
    match forge.lookup(code, false).await {
        Ok(Some(repo)) => read_forgejo_drafts(forge, code, &repo.url).await,
        Ok(None) => Ok(None),
        Err(_) => Err(TemplateSourceError::PublicationUnavailable),
    }
}

async fn read_forgejo_drafts(
    forge: &cloud::ForgejoForge,
    code: &str,
    repository: &str,
) -> Result<Option<PublishedDraftTree>, TemplateSourceError> {
    let unavailable = |_| TemplateSourceError::PublicationUnavailable;
    if !forge.verify_repository_url(code, repository) {
        return Err(TemplateSourceError::PublicationUnavailable);
    }
    let private = forge.lookup(code, false).await.map_err(unavailable)?;
    if !private.is_some_and(|repo| forge.verify_repository_url(code, &repo.url)) {
        return Err(TemplateSourceError::PublicationUnavailable);
    }
    let Some(revision) = forge.head_commit_sha(code).await.map_err(unavailable)? else {
        return Ok(None);
    };
    let mut files = Vec::new();
    for directory in ["drafts", "templates"] {
        let entries = forge
            .directory_entries_at(code, directory, &revision)
            .await
            .map_err(unavailable)?;
        for (name, regular_file) in entries {
            let valid_file = regular_file
                && name.strip_suffix(".md").is_some_and(|stem| {
                    !stem.is_empty()
                        && stem
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                });
            if !valid_file {
                return Err(TemplateSourceError::InvalidLayout(format!(
                    "`{directory}/` must contain direct Markdown Drafts"
                )));
            }
            let path = format!("{directory}/{name}");
            let source = forge
                .read_file_at(code, &path, Some(&revision))
                .await
                .map_err(unavailable)?
                .ok_or(TemplateSourceError::PublicationUnavailable)?;
            files.push((path, source.into_bytes()));
        }
    }
    Ok(Some(PublishedDraftTree { revision, files }))
}

/// Read `<code>.md` from the Project repo's chosen blueprint directory at HEAD, validate it
/// (refusing on any Error-severity violation), and persist it as an
/// immutable, project-scoped Template version pinned to `(commit SHA +
/// content hash)`.
///
/// Idempotent by policy: byte-identical bytes re-read at a later commit are
/// [`crate::templates::Saved::Unchanged`] — the commit SHA is provenance,
/// not identity, so it does not churn a version.
pub async fn persist_from_repo(
    application_store: &crate::application_store::ApplicationStore,
    storage: &Arc<dyn StorageService>,
    repo: &repos::RepoStore,
    project_id: Uuid,
    code: &str,
) -> Result<Persisted, TemplateSourceError> {
    crate::templates::write_authority().await?;
    // Read the pinned commit and HEAD tree together, off the async pool —
    // both shell `git` (project_export.rs / provision_repo do the same).
    let project = crate::projects::find_by_id(application_store, project_id)
        .await
        .map_err(|error| TemplateSourceError::Store(error.to_string()))?
        .ok_or(TemplateSourceError::RepoEmpty(project_id))?;
    let project_code = project.code;
    // An unopened repository has no Draft to import. Leave provisioning to
    // the write path so bundled Templates can open on a fresh Project.
    if !repo.exists_code(&project_code) {
        return Err(TemplateSourceError::RepoEmpty(project_id));
    }
    let repo_reader = repo.clone();
    let (commit_sha, tree) = tokio::task::spawn_blocking(move || {
        let commit_sha = repo_reader.head_oid_code(&project_code)?;
        let tree = repo_reader.read_head_tree_code(&project_code)?;
        Ok::<_, repos::RepoError>((commit_sha, tree))
    })
    .await
    .map_err(|e| repos::RepoError::Io(std::io::Error::other(e.to_string())))??;

    let commit_sha = commit_sha.ok_or(TemplateSourceError::RepoEmpty(project_id))?;
    let contents = selected_blueprint(tree, code)?;
    let clauses = match project.firm_id.filter(|_| contents.contains("{{>")) {
        Some(firm_id) => {
            let local = crate::firm_library::clauses_from_repo(application_store, repo, firm_id)
                .await
                .map_err(|error| TemplateSourceError::Composition(error.to_string()))?;
            match local {
                Some(clauses) => clauses,
                None => {
                    crate::firm_library::clauses_from_forgejo(application_store, firm_id).await?
                }
            }
        }
        None => Vec::new(),
    };
    persist_with_clauses(
        application_store,
        storage,
        crate::templates::Scope::Project(project_id),
        code,
        contents,
        commit_sha,
        &clauses,
    )
    .await
}

/// Validate one Draft's `contents` (refusing on any Error-severity
/// violation) and persist it as an immutable, project-scoped Template
/// version pinned to `commit_sha` and its content hash: the half of
/// [`persist_from_repo`] after the file is read, for a caller that read it
/// from a checkout rather than from the hosted repository.
///
/// # Errors
/// [`TemplateSourceError::Invalid`] for a blocking violation, and any
/// composition, asset, or template error.
pub async fn persist_contents(
    application_store: &crate::application_store::ApplicationStore,
    storage: &Arc<dyn StorageService>,
    project_id: Uuid,
    code: &str,
    contents: String,
    commit_sha: String,
) -> Result<Persisted, TemplateSourceError> {
    persist_contents_in(
        application_store,
        storage,
        crate::templates::Scope::Project(project_id),
        code,
        contents,
        commit_sha,
    )
    .await
}

/// [`persist_contents`] into any repository-synced [`crate::templates::Scope`]:
/// a Project's own repository, or a Firm's Firm Library
/// ([`crate::firm_library`]). The validation, composition, and pins are
/// identical; only the version line differs.
///
/// # Errors
/// As [`persist_contents`].
pub async fn persist_contents_in(
    application_store: &crate::application_store::ApplicationStore,
    storage: &Arc<dyn StorageService>,
    scope: crate::templates::Scope,
    code: &str,
    contents: String,
    commit_sha: String,
) -> Result<Persisted, TemplateSourceError> {
    let clauses = source_clauses(application_store, scope, &contents).await?;
    persist_with_clauses(
        application_store,
        storage,
        scope,
        code,
        contents,
        commit_sha,
        &clauses,
    )
    .await
}

async fn source_clauses(
    application_store: &crate::application_store::ApplicationStore,
    scope: crate::templates::Scope,
    contents: &str,
) -> Result<Vec<rules::clauses::LibraryClause>, TemplateSourceError> {
    let firm_id = if contents.contains("{{>") {
        match scope {
            crate::templates::Scope::Project(project_id) => {
                crate::templates::owning_firm(application_store, project_id).await?
            }
            crate::templates::Scope::Firm(firm_id) => Some(firm_id),
            crate::templates::Scope::Shared => None,
        }
    } else {
        None
    };
    Ok(match firm_id {
        Some(firm_id) => {
            crate::firm_library::clauses_from_forgejo(application_store, firm_id).await?
        }
        None => Vec::new(),
    })
}

/// [`persist_contents_in`] with the Firm Library already read: validate the
/// authored Draft, compose it with `clauses` (the Firm's Clauses and retainer
/// revisions), and persist the compiled snapshot.
///
/// # Errors
/// As [`persist_contents`].
pub async fn persist_with_clauses(
    application_store: &crate::application_store::ApplicationStore,
    storage: &Arc<dyn StorageService>,
    scope: crate::templates::Scope,
    code: &str,
    contents: String,
    commit_sha: String,
    clauses: &[rules::clauses::LibraryClause],
) -> Result<Persisted, TemplateSourceError> {
    let version = registered_version(
        application_store,
        storage,
        code,
        contents,
        &commit_sha,
        clauses,
    )
    .await?;
    let saved = crate::templates::save_version_in(application_store, scope, code, version).await?;
    Ok(Persisted {
        written: saved.was_written(),
        template: saved.into_model(),
        commit_sha,
    })
}

/// Pin a counsel-only Preview from exact working-tree bytes. Its version never becomes current.
pub async fn persist_counsel_preview(
    application_store: &crate::application_store::ApplicationStore,
    storage: &Arc<dyn StorageService>,
    project_id: Uuid,
    code: &str,
    contents: String,
) -> Result<crate::templates::Template, TemplateSourceError> {
    let source = format!(
        "{}{}",
        crate::templates::COUNSEL_PREVIEW_PREFIX,
        crate::documents::sha256_hex(contents.as_bytes()),
    );
    let clauses = source_clauses(
        application_store,
        crate::templates::Scope::Project(project_id),
        &contents,
    )
    .await?;
    let version = registered_version(
        application_store,
        storage,
        code,
        contents,
        &source,
        &clauses,
    )
    .await?;
    Ok(
        crate::templates::save_counsel_preview(application_store, project_id, code, version)
            .await?,
    )
}

async fn registered_version(
    application_store: &crate::application_store::ApplicationStore,
    storage: &Arc<dyn StorageService>,
    code: &str,
    contents: String,
    source: &str,
    clauses: &[rules::clauses::LibraryClause],
) -> Result<crate::templates::Version, TemplateSourceError> {
    crate::templates::write_authority().await?;
    let contents = validate_draft_with_clauses(code, contents, clauses)?;
    let fm: Frontmatter = rules::frontmatter::extract(&contents)
        .and_then(|f| rules::deserialize_frontmatter(f).ok())
        .unwrap_or_default();

    // The body is content-addressed — its content sha256 is the content hash.
    let asset_id = crate::assets::ingest_content(
        application_store,
        storage,
        contents.as_bytes(),
        "text/markdown",
    )
    .await?;

    // Register every referenced question code so answers can FK a question
    // row (mirrors the batch importer's registry step).
    register_questions(application_store, &fm).await?;

    Ok(crate::templates::Version {
        title: fm.title.unwrap_or_else(|| code.to_string()),
        respondent_type: fm.respondent_type.unwrap_or_else(|| "entity".into()),
        asset_id: Some(asset_id),
        form_code: fm.form,
        kind: fm.kind,
        source_commit_sha: Some(source.to_string()),
    })
}

/// Validate and compose a Project Draft without registering it.
///
/// # Errors
/// The Draft has a blocking rule violation or cannot compose its Clauses.
pub fn validate_draft(code: &str, contents: String) -> Result<String, TemplateSourceError> {
    validate_draft_with_clauses(code, contents, &[])
}

fn validate_draft_with_clauses(
    code: &str,
    contents: String,
    clauses: &[rules::clauses::LibraryClause],
) -> Result<String, TemplateSourceError> {
    if let Some(kind) = rules::frontmatter::extract(&contents)
        .and_then(|frontmatter| rules::frontmatter::field(frontmatter, "kind"))
    {
        if rules::kind::Kind::parse(&kind).is_some_and(|parsed| !parsed.is_notation()) {
            return Err(TemplateSourceError::UnsupportedKind {
                code: code.to_string(),
                kind,
            });
        }
    }
    // Validate with the same rule set `navigator project gate` runs for a
    // template — the notation set over the canonical question registry, less
    // the rules that need a checkout on disk (`rules::CHECKOUT_ONLY_RULE_CODES`, which
    // the gate runs locally). Refuse on any blocking violation — a notation
    // must never open from bad paper.
    //
    // The file is presented under the bare `<code>.md` name, not its
    // `<blueprint-directory>/<code>.md` repo path: a Project repo template is a
    // standalone blueprint, not a file in the workspace catalog tree, so the
    // catalog-*location* rules (N110's `neon_law/`/`forms/` shelves +
    // jurisdiction taxonomy) go correctly inert — they key on a `templates/`
    // path segment. Every *content* rule still fires, including N116's
    // load-bearing "a `lawyer_review` precedes each outbound step".
    let source = rules::SourceFile {
        path: std::path::PathBuf::from(format!("{code}.md")),
        contents,
    };
    let expanded = if clauses.is_empty() {
        None
    } else {
        Some(rules::SourceFile {
            path: source.path.clone(),
            contents: rules::clauses::compile_for_firm(&source.contents, clauses)
                .map_err(TemplateSourceError::Composition)?,
        })
    };
    let violations =
        rules::blocking_violations_with_expansion(&source, expanded.as_ref().unwrap_or(&source));
    if !violations.is_empty() {
        return Err(TemplateSourceError::Invalid {
            code: code.to_string(),
            violations,
        });
    }

    match expanded {
        Some(expanded) => Ok(expanded.contents),
        None => rules::clauses::compile(&source.contents).map_err(TemplateSourceError::Composition),
    }
}

/// Register every question code referenced by the `questionnaire:` and
/// `workflow:` maps as a `questions` row, creating each on first sight.
/// State keys may carry a `__label` suffix; the question code is the
/// prefix. `BEGIN` / `END` are control states and never registered.
async fn register_questions(
    application_store: &crate::application_store::ApplicationStore,
    fm: &Frontmatter,
) -> Result<(), TemplateSourceError> {
    let mut codes: BTreeSet<String> = BTreeSet::new();
    for map in [&fm.questionnaire, &fm.workflow].into_iter().flatten() {
        for state in map.keys() {
            if state == "BEGIN" || state == "END" {
                continue;
            }
            let prefix = state.split_once("__").map_or(state.as_str(), |(p, _)| p);
            codes.insert(prefix.to_string());
        }
    }
    for code in codes {
        // `find_or_create` rather than read-then-insert: two imports racing
        // on one auto-registered code would otherwise surface `CodeTaken`,
        // and the existing row's template-authored prompt is left alone.
        crate::questions::find_or_create(
            application_store,
            &crate::questions::NewQuestion::new(
                code.clone(),
                format!("(auto-registered) {code}"),
                "string",
            ),
        )
        .await
        .map_err(|error| TemplateSourceError::Store(error.to_string()))?;
    }
    Ok(())
}

#[cfg(test)]
mod publication_tests {
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn read_forgejo_drafts_pins_directory_and_content_to_verified_private_main() {
        let server = MockServer::start().await;
        let sha = "a".repeat(40);
        let repo = "/api/v1/repos/synthetic-firm/example-project";
        let public_url = format!("{}/synthetic-firm/example-project", server.uri());
        let forge =
            cloud::ForgejoForge::new(&server.uri(), "synthetic-firm", "synthetic-token").unwrap();
        Mock::given(method("GET"))
            .and(path(repo))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "name": "example-project", "html_url": public_url,
                "private": true, "owner": { "login": "synthetic-firm" }
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{repo}/branches/main")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "commit": { "id": sha } })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{repo}/contents/drafts")))
            .and(query_param("ref", &sha))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!([{ "name": "declaration.md", "type": "file" }]),
                ),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{repo}/contents/templates")))
            .and(query_param("ref", &sha))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        let draft = "---\nkind: declaration\n---\nExample.\n";
        Mock::given(method("GET"))
            .and(path(format!("{repo}/raw/drafts/declaration.md")))
            .and(query_param("ref", &sha))
            .respond_with(ResponseTemplate::new(200).set_body_string(draft))
            .expect(1)
            .mount(&server)
            .await;
        let tree = super::read_forgejo_drafts(&forge, "example-project", &public_url)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(tree.files.len(), 1);
        assert_eq!(tree.draft("declaration").unwrap(), (draft.into(), sha));
        assert!(super::read_forgejo_drafts(
            &forge,
            "example-project",
            "https://another.example.com/synthetic-firm/example-project"
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn a_github_snapshot_url_still_reads_the_forgejo_draft_by_project_code() {
        let server = MockServer::start().await;
        let sha = "b".repeat(40);
        let repo = "/api/v1/repos/synthetic-firm/example-project";
        let public_url = format!("{}/synthetic-firm/example-project", server.uri());
        let forge =
            cloud::ForgejoForge::new(&server.uri(), "synthetic-firm", "synthetic-token").unwrap();
        Mock::given(method("GET"))
            .and(path(repo))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "name": "example-project", "html_url": public_url,
                "private": true, "owner": { "login": "synthetic-firm" }
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{repo}/branches/main")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "commit": { "id": sha } })),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{repo}/contents/drafts")))
            .and(query_param("ref", &sha))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!([{ "name": "declaration.md", "type": "file" }]),
                ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{repo}/contents/templates")))
            .and(query_param("ref", &sha))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let draft = "---\nkind: declaration\n---\nExample.\n";
        Mock::given(method("GET"))
            .and(path(format!("{repo}/raw/drafts/declaration.md")))
            .and(query_param("ref", &sha))
            .respond_with(ResponseTemplate::new(200).set_body_string(draft))
            .mount(&server)
            .await;
        let tree = super::forgejo_drafts_for_project(
            &forge,
            "example-project",
            Some("https://github.com/neon-law/example-project"),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(tree.draft("declaration").unwrap(), (draft.into(), sha));
    }

    #[tokio::test]
    async fn a_github_snapshot_without_a_forgejo_repository_is_not_a_publication_error() {
        let server = MockServer::start().await;
        let forge =
            cloud::ForgejoForge::new(&server.uri(), "synthetic-firm", "synthetic-token").unwrap();
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/synthetic-firm/example-project"))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        let tree = super::forgejo_drafts_for_project(
            &forge,
            "example-project",
            Some("https://github.com/neon-law/example-project"),
        )
        .await
        .unwrap();
        assert!(tree.is_none());
    }
}

#[cfg(test)]
#[test]
fn stored_github_urls_are_not_this_deployments_forgejo() {
    let root = url::Url::parse("https://git.example.test").unwrap();
    assert!(stored_repository_is_this_forge(
        &root,
        Some("https://git.example.test/firm/matter")
    ));
    assert!(!stored_repository_is_this_forge(
        &root,
        Some("https://github.com/neon-law/matter")
    ));
    assert!(!stored_repository_is_this_forge(&root, None));
}

#[cfg(test)]
#[test]
fn a_content_page_kind_cannot_register_as_a_notation_template() {
    let error = validate_draft("blog", "---\nkind: post\n---\nHello.\n".into()).unwrap_err();
    assert!(
        matches!(
            error,
            TemplateSourceError::UnsupportedKind { ref code, ref kind }
                if code == "blog" && kind == "post"
        ),
        "{error}"
    );
}
