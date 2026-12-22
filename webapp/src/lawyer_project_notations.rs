//! The lawyer workbench's notation-workflow board: one row per template, run
//! beside never-started templates, with the frontmatter-derived workflow state
//! columns and the server-side assembly that reads templates, runs, and
//! signature records. [`crate::lawyer_project_detail`] composes the page.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
#[cfg(feature = "server")]
use store::postgres::notation_creation_attempts as attempts;

/// One run or never-started template in a Project's workflow board.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ProjectNotationRow {
    pub template_code: String,
    pub notation_id: Option<String>,
    pub current_state: Option<String>,
    pub workflow_states: Vec<String>,
    pub state_entered_at: std::collections::BTreeMap<String, String>,
    pub respondent_email: Option<String>,
    pub signature_request_id: Option<String>,
    #[serde(default)]
    pub signature_state: Option<String>,
    /// The run was superseded: a newer version replaced it, its envelope was
    /// voided, or its onboarding completed without the client's signature.
    /// It no longer holds the matter's onboarding (LAW-559).
    #[serde(default)]
    pub superseded: bool,
    /// How a superseded run ended: `voided` or `cancelled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_state: Option<String>,
    pub last_transition_at: Option<String>,
    /// Whether the run's render no longer matches what the Project publishes:
    /// its pinned Draft digest differs from the Draft's current definition,
    /// or its document was rendered on another Brand's letterhead.
    #[serde(default)]
    pub template_stale: bool,
    /// The Project repository commit the run's Draft was read from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_source_commit_sha: Option<String>,
    /// The Brand whose letterhead framed the run's rendered document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendered_brand_key: Option<String>,
}

const CREATION_FAILED: &str = "creation_failed";
const INVALID_PUBLISHED_DRAFT: &str = "published_draft_invalid";
const UNSUPPORTED_PUBLISHED_DRAFT: &str = "published_draft_unsupported_kind";

impl ProjectNotationRow {
    /// Display the reason this row has no Notation UUID.
    #[must_use]
    pub fn unopened_label(&self) -> &'static str {
        match self.current_state.as_deref() {
            Some(CREATION_FAILED) => "creation failed",
            Some(INVALID_PUBLISHED_DRAFT) => "published Draft failed validation",
            Some(UNSUPPORTED_PUBLISHED_DRAFT) => "published Draft has an unsupported kind",
            _ => "never started",
        }
    }
}

/// Assemble the private Project notation board from its current templates,
/// runs, transition journal, respondents, and signature records.
#[cfg(feature = "server")]
pub async fn project_notation_board(
    application_store: &store::application_store::ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    project_id: uuid::Uuid,
) -> Result<Vec<ProjectNotationRow>, String> {
    let templates = store::templates::list_for_project(application_store, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let notations = store::notations::list_by_project(application_store, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let repository_templates = project_repository_templates(application_store, project_id).await?;
    let project_brand = project_brand(application_store, project_id).await?;
    let mut rows =
        Vec::with_capacity(templates.len() + notations.len() + repository_templates.len());
    let mut listed_sources = std::collections::BTreeSet::new();
    let mut started = std::collections::BTreeSet::new();

    for notation in notations {
        let template = store::templates::find_by_id(application_store, notation.template_id)
            .await
            .map_err(|error| error.to_string())?;
        let Some(template) = template else { continue };
        if let Some(hash) = &template.body_sha256 {
            listed_sources.insert((template.code.clone(), hash.clone()));
        }
        let workflow_states =
            match store::templates::body(application_store, storage, &template).await {
                Ok(markdown) => template_workflow_states(&markdown, &template.code),
                // Template registrations can exist before their source body is
                // attached. Keep the matter board readable while the workflow
                // definition is incomplete; other storage and integrity errors
                // still fail the read.
                Err(store::templates::TemplateBodyError::MissingBody(_)) => Vec::new(),
                Err(error) => return Err(error.to_string()),
            };
        let state_entered_at = state_entered_at(application_store, &notation).await?;
        let respondent = store::persons::find_by_id(application_store, notation.person_id)
            .await
            .map_err(|error| error.to_string())?;
        let signature = store::signatures::latest_for_notation(application_store, notation.id)
            .await
            .map_err(|error| error.to_string())?;
        let last_transition_at = state_entered_at
            .get(&notation.state)
            .cloned()
            .or_else(|| Some(notation.updated_at.to_rfc3339()));
        let current_sha = published_sha(
            application_store,
            project_id,
            &template.code,
            &repository_templates,
        )
        .await?;
        let template_stale =
            render_staleness(&notation, &template, current_sha.as_deref(), &project_brand)
                .is_some();
        started.insert(notation.template_id);
        let end_state = notation
            .end_state(signature.as_ref().map(|row| row.state))
            .map(str::to_owned);
        rows.push(ProjectNotationRow {
            end_state,
            template_code: template.code,
            notation_id: Some(notation.id.to_string()),
            current_state: Some(notation.state),
            workflow_states,
            state_entered_at,
            respondent_email: respondent.map(|person| person.email),
            signature_request_id: signature.as_ref().map(|row| row.provider_id.clone()),
            signature_state: signature.map(|row| row.state.as_str().to_owned()),
            superseded: notation.superseded_at.is_some(),
            last_transition_at,
            template_stale,
            template_source_commit_sha: notation.template_source_commit_sha,
            rendered_brand_key: notation.rendered_brand_key,
        });
    }

    for template in templates {
        if started.contains(&template.id) || repository_templates.contains_key(&template.code) {
            continue;
        }
        let workflow_states =
            match store::templates::body(application_store, storage, &template).await {
                Ok(markdown) => template_workflow_states(&markdown, &template.code),
                Err(store::templates::TemplateBodyError::MissingBody(_)) => Vec::new(),
                Err(error) => return Err(error.to_string()),
            };
        if let Some(hash) = template.body_sha256 {
            listed_sources.insert((template.code.clone(), hash));
        }
        rows.push(ProjectNotationRow {
            template_code: template.code,
            workflow_states,
            ..ProjectNotationRow::default()
        });
    }
    add_repository_rows(&mut rows, repository_templates, &listed_sources);
    add_creation_failures(&mut rows, project_id).await?;
    rows.sort_by(|a, b| {
        a.template_code
            .cmp(&b.template_code)
            .then(a.notation_id.cmp(&b.notation_id))
    });
    Ok(rows)
}

/// When the run entered each workflow state, from its transition journal.
#[cfg(feature = "server")]
async fn state_entered_at(
    application_store: &store::application_store::ApplicationStore,
    notation: &store::notations::Notation,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let events = store::notation_events::for_notation(application_store, notation.id)
        .await
        .map_err(|error| error.to_string())?;
    let mut entered = std::collections::BTreeMap::new();
    for event in events
        .iter()
        .filter(|event| event.machine_kind == store::notation_events::MACHINE_WORKFLOW)
    {
        entered.insert(event.to_state.clone(), event.recorded_at.clone());
    }
    if notation.state == "BEGIN" {
        entered
            .entry("BEGIN".to_string())
            .or_insert_with(|| notation.inserted_at.to_rfc3339());
    }
    Ok(entered)
}

#[cfg(feature = "server")]
fn add_repository_rows(
    rows: &mut Vec<ProjectNotationRow>,
    repository_templates: std::collections::BTreeMap<String, RepositoryTemplate>,
    listed_sources: &std::collections::BTreeSet<(String, String)>,
) {
    rows.extend(
        repository_templates
            .into_iter()
            .filter_map(|(code, source)| {
                let already_listed = source
                    .body_sha256
                    .as_ref()
                    .is_some_and(|hash| listed_sources.contains(&(code.clone(), hash.clone())));
                (!already_listed).then(|| source.unopened_row(code))
            }),
    );
}

#[cfg(feature = "server")]
async fn add_creation_failures(
    rows: &mut Vec<ProjectNotationRow>,
    project_id: uuid::Uuid,
) -> Result<(), String> {
    let db = attempts::database()
        .await
        .map_err(|error| error.to_string())?;
    {
        for (code, failed_at) in attempts::unresolved(&db, project_id)
            .await
            .map_err(|error| error.to_string())?
        {
            if let Some(row) = rows
                .iter_mut()
                .find(|row| row.template_code == code && row.notation_id.is_none())
            {
                row.current_state
                    .get_or_insert_with(|| CREATION_FAILED.into());
                row.last_transition_at = Some(failed_at.to_rfc3339());
            } else {
                rows.push(ProjectNotationRow {
                    template_code: code,
                    current_state: Some(CREATION_FAILED.into()),
                    last_transition_at: Some(failed_at.to_rfc3339()),
                    ..ProjectNotationRow::default()
                });
            }
        }
    }
    Ok(())
}

#[cfg(feature = "server")]
struct RepositoryTemplate {
    body_sha256: Option<String>,
    workflow_states: Vec<String>,
    publication_issue: Option<&'static str>,
}

#[cfg(feature = "server")]
impl RepositoryTemplate {
    fn unopened_row(self, code: String) -> ProjectNotationRow {
        ProjectNotationRow {
            template_code: code,
            current_state: self.publication_issue.map(str::to_owned),
            workflow_states: self.workflow_states,
            ..ProjectNotationRow::default()
        }
    }
}

/// Why a run's render no longer matches what its Project publishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderStaleness {
    /// The run's pinned Draft digest differs from the Draft's current one.
    Source,
    /// The document was rendered on `rendered`'s letterhead, and a render
    /// now uses `current`'s.
    Brand { rendered: String, current: String },
    /// A newer version of the same document replaced this ended run.
    Replaced(String),
}

impl std::fmt::Display for RenderStaleness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Source => f.write_str(
                "the Draft changed since this Notation was opened; supersede it and open a new one",
            ),
            Self::Brand { rendered, current } => write!(
                f,
                "the document was rendered on the {rendered} letterhead, and the Project's letters now use {current}; re-render it"
            ),
            Self::Replaced(newer) => {
                write!(f, "Notation {newer} replaced this version; work on that one")
            }
        }
    }
}

/// The run's staleness verdict against the template's current definition
/// (`current_sha`) and the letterhead a render for the Project's Brand uses. The run's pinned digest falls
/// back through the store-template binding for runs opened before the
/// field existed (LAW-201).
#[cfg(feature = "server")]
#[must_use]
pub fn render_staleness(
    run: &store::notations::Notation,
    template: &store::templates::Template,
    current_sha: Option<&str>,
    project_brand: &str,
) -> Option<RenderStaleness> {
    let pinned_sha = run
        .template_body_sha256
        .as_deref()
        .or(template.body_sha256.as_deref());
    if store::templates::run_is_stale(pinned_sha, current_sha) {
        return Some(RenderStaleness::Source);
    }
    let current = views::brand::letterhead_brand_key(project_brand);
    run.rendered_brand_key
        .as_deref()
        .filter(|rendered| *rendered != current)
        .map(|rendered| RenderStaleness::Brand {
            rendered: rendered.to_owned(),
            current: current.to_owned(),
        })
}

/// The current published digest of `code` on the Project: its repository
/// main when this deployment can read it, otherwise the current Template
/// version the store holds for the Project.
#[cfg(feature = "server")]
async fn published_sha(
    application_store: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
    code: &str,
    repository: &std::collections::BTreeMap<String, RepositoryTemplate>,
) -> Result<Option<String>, String> {
    if let Some(source) = repository.get(code) {
        return Ok(source.body_sha256.clone());
    }
    Ok(
        store::templates::resolve(application_store, Some(project_id), code)
            .await
            .map_err(|error| error.to_string())?
            .and_then(|template| template.body_sha256),
    )
}

#[cfg(feature = "server")]
async fn project_brand(
    application_store: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
) -> Result<String, String> {
    Ok(store::projects::find_by_id(application_store, project_id)
        .await
        .map_err(|error| error.to_string())?
        .map(|project| project.brand)
        .unwrap_or_default())
}

/// Whether `notation`'s render is stale: a newer version replaced it, or it
/// no longer matches what its Project publishes now: the repository's main when readable, else the store's current
/// version, and the Project's Brand.
///
/// # Errors
/// A store or repository read failure.
#[cfg(feature = "server")]
pub async fn notation_render_staleness(
    application_store: &store::application_store::ApplicationStore,
    notation: &store::notations::Notation,
) -> Result<Option<RenderStaleness>, String> {
    if let Some(newer) = store::notations::replacement(application_store, notation.id)
        .await
        .map_err(|error| error.to_string())?
    {
        return Ok(Some(RenderStaleness::Replaced(newer.to_string())));
    }
    let Some(template) = store::templates::find_by_id(application_store, notation.template_id)
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    let repository = project_repository_templates(application_store, notation.project_id).await?;
    let current_sha = published_sha(
        application_store,
        notation.project_id,
        &template.code,
        &repository,
    )
    .await?;
    let project_brand = project_brand(application_store, notation.project_id).await?;
    Ok(render_staleness(
        notation,
        &template,
        current_sha.as_deref(),
        &project_brand,
    ))
}

/// Read current blueprint definitions without importing versions or opening runs.
#[cfg(feature = "server")]
async fn project_repository_templates(
    application_store: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
) -> Result<std::collections::BTreeMap<String, RepositoryTemplate>, String> {
    let project = store::projects::find_by_id(application_store, project_id)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Project not found".to_string())?;
    if let Some(published) = store::template_source::forgejo_draft_tree(application_store, &project)
        .await
        .map_err(|error| error.to_string())?
    {
        return repository_templates_from_tree(published.files);
    }
    let repo = match repos::RepoStore::from_env() {
        Ok(repo) => repo,
        // Deployments without a configured bare repository still serve their
        // persisted Template inventory. Configured source failures remain errors.
        Err(repos::RepoError::RootUnset) => {
            return Ok(std::collections::BTreeMap::default());
        }
        Err(error) => return Err(error.to_string()),
    };
    // Reading must not provision: `read_head_tree_code` would `git init` an
    // absent repository. Anything already at the path is still read, so an
    // unreadable repository remains an error.
    if !repo.path_for_code(&project.code).exists() {
        return Ok(std::collections::BTreeMap::default());
    }
    let tree = tokio::task::spawn_blocking(move || repo.read_head_tree_code(&project.code))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    repository_templates_from_tree(tree)
}

#[cfg(feature = "server")]
fn repository_templates_from_tree(
    tree: Vec<(String, Vec<u8>)>,
) -> Result<std::collections::BTreeMap<String, RepositoryTemplate>, String> {
    use rules::project_blueprints::{select, BlueprintSelection};

    let directory = match select(
        tree.iter().any(|(path, _)| path.starts_with("templates/")),
        tree.iter().any(|(path, _)| path.starts_with("drafts/")),
    ) {
        BlueprintSelection::Selected(directory) => directory,
        BlueprintSelection::Absent => return Ok(std::collections::BTreeMap::new()),
        BlueprintSelection::Ambiguous => {
            return Err("Project repository has both drafts/ and templates/".into())
        }
    };
    let prefix = format!("{}/", directory.as_str());
    let mut templates = std::collections::BTreeMap::new();
    for (path, bytes) in tree {
        let Some(relative) = path.strip_prefix(&prefix) else {
            continue;
        };
        let code = relative
            .strip_suffix(".md")
            .filter(|code| !code.is_empty() && !code.contains('/'))
            .ok_or_else(|| "Project blueprints must be direct Markdown files".to_string())?;
        let source = inspect_repository_template(code, bytes);
        templates.insert(code.to_string(), source);
    }
    Ok(templates)
}

#[cfg(feature = "server")]
fn inspect_repository_template(code: &str, bytes: Vec<u8>) -> RepositoryTemplate {
    let refused = |reason| RepositoryTemplate {
        body_sha256: None,
        workflow_states: Vec::new(),
        publication_issue: Some(reason),
    };
    let Ok(source) = String::from_utf8(bytes) else {
        return refused(INVALID_PUBLISHED_DRAFT);
    };
    let kind = rules::frontmatter::extract(&source)
        .and_then(|frontmatter| rules::frontmatter::field(frontmatter, "kind"));
    if kind.is_some_and(|kind| {
        !rules::kind::Kind::parse(&kind).is_some_and(rules::kind::Kind::is_notation)
    }) {
        return refused(UNSUPPORTED_PUBLISHED_DRAFT);
    }
    let (compiled, publication_issue) =
        match store::template_source::validate_draft(code, source.clone()) {
            Ok(compiled) => (compiled, None),
            Err(_) => match rules::clauses::compile(&source) {
                Ok(compiled) => (compiled, Some(INVALID_PUBLISHED_DRAFT)),
                Err(_) => return refused(INVALID_PUBLISHED_DRAFT),
            },
        };
    let authored_workflow = rules::frontmatter::extract(&compiled)
        .and_then(|frontmatter| serde_yaml::from_str::<serde_yaml::Value>(frontmatter).ok())
        .is_some_and(|frontmatter| frontmatter.get("workflow").is_some());
    if authored_workflow && workflows::workflow_spec_from_template(&compiled).is_err() {
        return refused(INVALID_PUBLISHED_DRAFT);
    }
    RepositoryTemplate {
        body_sha256: Some(store::assets::sha256_hex(compiled.as_bytes())),
        workflow_states: workflow_state_order(&compiled),
        publication_issue,
    }
}

#[cfg(all(test, feature = "server"))]
#[test]
fn published_draft_refusals_leave_other_inventory_rows_readable() {
    let tree = vec![
        (
            "drafts/unsupported.md".into(),
            b"---\nkind: post\n---\n".to_vec(),
        ),
        ("drafts/invalid.md".into(), b"No frontmatter".to_vec()),
        (
            "drafts/onboarding__letter.md".into(),
            include_bytes!("../../templates/notations/neon_law/onboarding__letter.md").to_vec(),
        ),
    ];
    let rows = repository_templates_from_tree(tree).unwrap();
    assert_eq!(
        rows["unsupported"].publication_issue,
        Some(UNSUPPORTED_PUBLISHED_DRAFT)
    );
    assert_eq!(
        rows["invalid"].publication_issue,
        Some(INVALID_PUBLISHED_DRAFT)
    );
    assert_eq!(rows["onboarding__letter"].publication_issue, None);
}

#[cfg(feature = "server")]
fn template_workflow_states(markdown: &str, code: &str) -> Vec<String> {
    let states = workflow_state_order(markdown);
    if states.is_empty() {
        workflows::catalog_spec_yaml(code)
            .map(workflow_states_from_yaml)
            .unwrap_or_default()
    } else {
        states
    }
}

#[cfg(feature = "server")]
fn workflow_state_order(markdown: &str) -> Vec<String> {
    rules::frontmatter::extract(markdown)
        .map(workflow_states_from_yaml)
        .unwrap_or_default()
}

#[cfg(feature = "server")]
fn workflow_states_from_yaml(frontmatter: &str) -> Vec<String> {
    let Ok(value) = serde_yaml::from_str::<serde_yaml::Value>(frontmatter) else {
        return Vec::new();
    };
    value
        .get("workflow")
        .and_then(serde_yaml::Value::as_mapping)
        .map(|workflow| {
            workflow
                .keys()
                .filter_map(serde_yaml::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// A workflow state or template code as words: `lawyer_review` → `Lawyer review`, `BEGIN` → `Begin`,
/// `sample_litigation__engagement` → `Sample litigation · Engagement`.
fn words(code: &str) -> String {
    code.split("__")
        .map(|part| {
            let spaced = part.replace('_', " ").to_lowercase();
            let mut chars = spaced.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// `Dec 3, 2026` from an RFC 3339 timestamp; anything else as it came.
fn stamp_date(stamp: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(stamp).map_or_else(
        |_| stamp.to_string(),
        |t| t.format("%b %-d, %Y").to_string(),
    )
}

fn notation_columns(rows: &[ProjectNotationRow]) -> Vec<String> {
    let mut columns = Vec::new();
    for row in rows {
        for state in &row.workflow_states {
            if !columns.contains(state) {
                columns.push(state.clone());
            }
        }
    }
    columns
}

fn notation_state_cell(row: &ProjectNotationRow, state: &str) -> String {
    if row.notation_id.is_none() {
        return if row.workflow_states.iter().any(|item| item == state) {
            "·".to_string()
        } else {
            "—".to_string()
        };
    }
    if !row.workflow_states.iter().any(|item| item == state) {
        return "—".to_string();
    }
    let entered = row.state_entered_at.get(state);
    let mark = if row.current_state.as_deref() == Some(state) {
        "●"
    } else if entered.is_some() {
        if state.contains("declined") || state.contains("failed") {
            "✗"
        } else {
            "✓"
        }
    } else {
        "·"
    };
    match entered {
        Some(time) => format!("{mark} {}", stamp_date(time)),
        None => mark.to_string(),
    }
}

/// The Project's workflow board: current runs beside templates not yet opened.
#[component]
pub fn ProjectNotationBoard(rows: Vec<ProjectNotationRow>) -> Element {
    let columns = notation_columns(&rows);
    rsx! {
        section { class: "lawyer-detail__section project-notations",
            h2 { "Notation workflows" }
            if rows.is_empty() {
                p { class: "projects-empty", "No notation templates are registered on this project." }
            } else {
                p { class: "nav-muted", "Every project template appears here, including ones never started." }
                div { class: "nav-table-wrap",
                    table { class: "nav-table",
                        thead { tr {
                            for state in columns.iter() { th { scope: "col", "{words(state)}" } }
                            th { scope: "col", "Template" }
                            th { scope: "col", "Notation" }
                            th { scope: "col", "Client email" }
                            th { scope: "col", "Signature request" }
                            th { scope: "col", "Last transition" }
                        } }
                        tbody {
                            for row in rows.iter() {
                                tr {
                                    for state in columns.iter() {
                                        td { "{notation_state_cell(row, state)}" }
                                    }
                                    th { scope: "row", title: "{row.template_code}", "{words(&row.template_code)}" }
                                    td {
                                        if let Some(id) = row.notation_id.as_deref() {
                                            if row.current_state.as_deref() == Some("BEGIN") {
                                                a { href: "/app/lawyer/notations/{id}/step", title: "{id}", "Continue" }
                                            } else {
                                                a { href: "/app/lawyer/notations/{id}/review", title: "{id}", "Review" }
                                            }
                                        } else {
                                            "{row.unopened_label()}"
                                        }
                                        if let Some(end) = row.end_state.as_deref() { small { " ({end})" } }
                                    }
                                    td { "{row.respondent_email.as_deref().unwrap_or(\"—\")}" }
                                    td {
                                        if let Some(id) = row.signature_request_id.as_deref() {
                                            span { title: "{id}", "Requested" }
                                        } else {
                                            "—"
                                        }
                                    }
                                    td { class: "nowrap", "{row.last_transition_at.as_deref().map_or_else(|| \"—\".to_string(), stamp_date)}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "server")]
    fn workflow_state_columns_follow_the_template_frontmatter() {
        let states = workflow_state_order(
            "---\nworkflow:\n  BEGIN:\n    label: Started\n  lawyer_review:\n    label: Review\n  reask__client:\n    label: Client\n---\n# Template\n",
        );
        assert_eq!(states, ["BEGIN", "lawyer_review", "reask__client"]);
    }

    #[test]
    #[cfg(feature = "server")]
    fn malformed_or_missing_workflow_frontmatter_has_no_state_columns() {
        assert!(workflow_state_order("# No frontmatter\n").is_empty());
        assert!(workflow_state_order("---\nworkflow: [\n---\n").is_empty());
        assert!(workflow_state_order("---\nworkflow: not-a-map\n---\n").is_empty());
        assert!(workflow_state_order("---\ntitle: Plain template\n---\n").is_empty());
    }

    #[test]
    fn notation_board_shows_never_started_templates_and_live_run_metadata() {
        let live = ProjectNotationRow {
            template_code: "engagement".to_string(),
            notation_id: Some("notation-uuid".to_string()),
            current_state: Some("BEGIN".to_string()),
            workflow_states: vec!["BEGIN".to_string(), "lawyer_review".to_string()],
            state_entered_at: [(
                "lawyer_review".to_string(),
                "2026-09-25T14:03:00Z".to_string(),
            )]
            .into(),
            respondent_email: Some("client@example.test".to_string()),
            signature_request_id: Some("signature-uuid".to_string()),
            signature_state: Some("requested".to_string()),
            last_transition_at: Some("2026-09-25T14:03:00Z".to_string()),
            template_stale: false,
            superseded: false,
            ..ProjectNotationRow::default()
        };
        let waiting = ProjectNotationRow {
            template_code: "will".to_string(),
            workflow_states: vec!["BEGIN".to_string(), "lawyer_review".to_string()],
            ..ProjectNotationRow::default()
        };
        let html = dioxus_ssr::render_element(rsx! {
            ProjectNotationBoard { rows: vec![live, waiting] }
        });
        assert!(html.contains("engagement"), "{html}");
        assert!(
            html.contains("href=\"/app/lawyer/notations/notation-uuid/step\""),
            "{html}"
        );
        assert!(html.contains("client@example.test"), "{html}");
        assert!(html.contains(r#"title="signature-uuid""#), "{html}");
        assert!(html.contains("never started"), "{html}");
        assert!(html.contains("Sep 25, 2026"), "{html}");
    }

    #[test]
    fn an_ended_run_says_how_it_ended() {
        let row = ProjectNotationRow {
            template_code: "engagement".into(),
            notation_id: Some("n1".into()),
            superseded: true,
            end_state: Some("voided".into()),
            ..ProjectNotationRow::default()
        };
        let html = dioxus_ssr::render_element(rsx! { ProjectNotationBoard { rows: vec![row] } });
        assert!(html.contains("(voided)"), "{html}");
    }

    /// The board reads as words: states and templates are named, times are dates, and a run opens by a
    /// "Continue" or "Review" link whose full id rides in its title rather than filling the cell.
    #[test]
    fn the_notation_board_reads_as_words_not_raw_identifiers() {
        let live = ProjectNotationRow {
            template_code: "sample_litigation__engagement".to_string(),
            notation_id: Some("01a238c6-9c6b-7171-87c8-14f7ed9bb587".to_string()),
            current_state: Some("lawyer_review".to_string()),
            workflow_states: vec!["BEGIN".to_string(), "lawyer_review".to_string()],
            state_entered_at: [(
                "BEGIN".to_string(),
                "2026-12-03T04:44:24.975803+00:00".to_string(),
            )]
            .into(),
            signature_request_id: Some("sig-1".to_string()),
            last_transition_at: Some("2026-12-04T01:32:05.180058+00:00".to_string()),
            ..ProjectNotationRow::default()
        };
        let html = dioxus_ssr::render_element(rsx! { ProjectNotationBoard { rows: vec![live] } });
        for words in [
            "Begin",
            "Lawyer review",
            "Sample litigation · Engagement",
            "Dec 3, 2026",
            "Dec 4, 2026",
            ">Review<",
            ">Requested<",
        ] {
            assert!(html.contains(words), "missing `{words}`: {html}");
        }
        for raw in [
            ">BEGIN<",
            ">lawyer_review<",
            "T04:44:24",
            ">01a238c6-9c6b-7171-87c8-14f7ed9bb587<",
            ">sig-1<",
        ] {
            assert!(!html.contains(raw), "raw `{raw}` on the board: {html}");
        }
        assert!(
            html.contains(r#"title="01a238c6-9c6b-7171-87c8-14f7ed9bb587""#),
            "{html}"
        );
    }

    #[test]
    fn an_empty_notation_board_explains_that_no_templates_are_registered() {
        let html = dioxus_ssr::render_element(rsx! { ProjectNotationBoard { rows: vec![] } });
        assert!(
            html.contains("No notation templates are registered on this project."),
            "{html}"
        );
        assert!(!html.contains("<table"), "{html}");
    }

    #[test]
    fn notation_state_cells_distinguish_current_completed_and_unvisited_states() {
        let row = ProjectNotationRow {
            notation_id: Some("notation-uuid".to_string()),
            current_state: Some("lawyer_review".to_string()),
            workflow_states: vec![
                "BEGIN".to_string(),
                "lawyer_review".to_string(),
                "filed".to_string(),
            ],
            state_entered_at: [("BEGIN".to_string(), "2026-09-24T09:00:00Z".to_string())].into(),
            ..ProjectNotationRow::default()
        };
        assert!(notation_state_cell(&row, "BEGIN").starts_with("✓"));
        assert!(notation_state_cell(&row, "lawyer_review").starts_with("●"));
        assert_eq!(notation_state_cell(&row, "filed"), "·");
        assert_eq!(notation_state_cell(&row, "not_in_workflow"), "—");
    }

    #[test]
    fn notation_state_cells_mark_never_started_and_unsuccessful_runs() {
        let waiting = ProjectNotationRow {
            workflow_states: vec!["BEGIN".to_string(), "filed".to_string()],
            ..ProjectNotationRow::default()
        };
        assert_eq!(notation_state_cell(&waiting, "BEGIN"), "·");
        assert_eq!(notation_state_cell(&waiting, "other"), "—");

        let completed = ProjectNotationRow {
            notation_id: Some("notation-uuid".to_string()),
            workflow_states: vec!["declined".to_string(), "failed".to_string()],
            state_entered_at: [
                ("declined".to_string(), "2026-09-25T15:00:00Z".to_string()),
                ("failed".to_string(), "2026-09-25T16:00:00Z".to_string()),
            ]
            .into(),
            ..ProjectNotationRow::default()
        };
        assert_eq!(
            notation_state_cell(&completed, "declined"),
            "✗ Sep 25, 2026"
        );
        assert_eq!(notation_state_cell(&completed, "failed"), "✗ Sep 25, 2026");
    }
}
