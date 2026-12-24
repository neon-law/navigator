//! Project onboarding and offboarding as repository-root workflows.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};

use crate::{projects::manifest, remote};

#[path = "lifecycle_disengagement.rs"]
mod disengagement;
#[path = "lifecycle_letter.rs"]
mod letter;
pub use disengagement::Disengagement;

/// The lifecycle kinds live in `project-scaffold` beside the Draft stubs
/// they name, so the CLI's lifecycle commands and the shared scaffold
/// cannot disagree on what an unedited stub is.
pub use project_scaffold::{OFFBOARDING, ONBOARDING};

/// Open the onboarding notation, deriving the matter and client from
/// `navigator.yaml` in `root`.
pub async fn onboard(
    host: Option<&str>,
    root: &Path,
    answers_from: Option<&Path>,
    delivery: Option<&str>,
) -> ExitCode {
    run(root, host, ONBOARDING, answers_from, delivery).await
}

/// Open the offboarding notation, or close and archive a matter whose signed
/// offboarding pointer is already filed.
/// Extra close controls on `project offboard`.
#[derive(Debug, Default)]
pub struct OffboardOptions {
    /// Finish the close from an offboarding PDF already filed on the Project.
    pub filed: bool,
    /// Retire an offboarding Notation that is still at BEGIN.
    pub cancel: bool,
}

pub async fn offboard(
    host: Option<&str>,
    root: &Path,
    effective_at: Option<DateTime<Utc>>,
    plan: &Disengagement,
    options: &OffboardOptions,
) -> ExitCode {
    run_offboard(root, host, effective_at, plan, options).await
}

async fn run(
    root: &Path,
    host: Option<&str>,
    kind: &str,
    answers_from: Option<&Path>,
    delivery: Option<&str>,
) -> ExitCode {
    match run_open(root, host, kind, answers_from, delivery).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator project {kind}: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run_open(
    root: &Path,
    host: Option<&str>,
    kind: &str,
    answers_from: Option<&Path>,
    delivery: Option<&str>,
) -> Result<()> {
    let project = project_coordinates(root)?;
    let template = template_path(root, kind)?;
    let code = draft_code(&template)?;
    if !template.is_file() {
        write_template_stub(&template, kind)?;
        println!(
            "wrote {} — draft the letter before opening it",
            template.display()
        );
        return Ok(());
    }
    if std::fs::read_to_string(&template).is_ok_and(|body| is_unedited_stub(&body)) {
        println!(
            "{} is still the unedited stub — draft the letter before opening it",
            template.display()
        );
        return Ok(());
    }
    let published = require_template_matches_main(root, kind)?;

    if has_signed_pointer(root, kind)? {
        println!("{kind} letter is already signed and filed; Project is onboarded/offboarded");
        return Ok(());
    }

    if let Some(row) = remote::notation_rows(host, &project.code)
        .await?
        .into_iter()
        .find(|row| {
            row.template_code == code
                && row.notation_id.is_some()
                && (kind != ONBOARDING
                    || !(row.superseded || row.signature_state.as_deref() == Some("voided")))
        })
    {
        let notation_id = row.notation_id.as_deref().unwrap_or_default();
        if let Some(path) = answers_from {
            let id = notation_id
                .parse()
                .context("parse the existing notation id")?;
            return remote::notation_prefill(host, id, path).await;
        }
        println!(
            "{kind} notation {notation_id} is already open in state {}",
            row.current_state.as_deref().unwrap_or("unknown")
        );
        return Ok(());
    }

    let created = remote::notation_create(
        host,
        code,
        &project.client_dri,
        &project.code,
        answers_from.filter(|_| kind == ONBOARDING),
        delivery,
        Some(&published),
    )
    .await;
    if created != ExitCode::SUCCESS {
        return Err(anyhow!("could not open the {kind} notation"));
    }
    Ok(())
}

/// The template code a Draft's filename declares.
fn draft_code(template: &Path) -> Result<&str> {
    template
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| anyhow!("the selected Draft has no UTF-8 filename stem"))
}

fn offboarding_notation<'a>(
    code: &str,
    rows: &'a [remote::ProjectNotationRow],
) -> Option<&'a remote::ProjectNotationRow> {
    rows.iter()
        .find(|row| row.template_code == code && row.notation_id.is_some())
}

async fn cancel_begin_notation(host: Option<&str>, project: &str, code: &str) -> Result<()> {
    let rows = remote::notation_rows(host, project).await?;
    let Some(row) = offboarding_notation(code, &rows) else {
        return Err(anyhow!("no open offboarding notation to cancel"));
    };
    let state = row.current_state.as_deref().unwrap_or("unknown");
    anyhow::ensure!(
        state == "BEGIN",
        "only an offboarding Notation at BEGIN can be cancelled; this one is {state}"
    );
    let id = row
        .notation_id
        .as_deref()
        .unwrap_or_default()
        .parse()
        .context("parse the offboarding notation id")?;
    if remote::notation_retire(host, id).await != ExitCode::SUCCESS {
        return Err(anyhow!("could not cancel the offboarding notation"));
    }
    Ok(())
}

async fn retire_begin_notation(host: Option<&str>, project: &str, code: &str) -> Result<()> {
    let rows = remote::notation_rows(host, project).await?;
    let Some(row) = offboarding_notation(code, &rows) else {
        return Ok(());
    };
    if row.current_state.as_deref() != Some("BEGIN") {
        return Ok(());
    }
    let id = row
        .notation_id
        .as_deref()
        .unwrap_or_default()
        .parse()
        .context("parse the offboarding notation id")?;
    if remote::notation_retire(host, id).await != ExitCode::SUCCESS {
        return Err(anyhow!(
            "could not retire the offboarding notation at BEGIN"
        ));
    }
    Ok(())
}

async fn require_filed_offboarding(host: Option<&str>, project: &str) -> Result<()> {
    let client = remote::DocumentClient::connect(host, project).await?;
    let documents = client.list_documents().await?;
    anyhow::ensure!(
        documents
            .iter()
            .any(|document| document.kind.as_deref() == Some("offboarding")),
        "no filed offboarding PDF on this Project"
    );
    Ok(())
}

#[allow(clippy::too_many_lines)] // The plan and ordinary closing paths share one gate before the archive.
async fn run_offboard(
    root: &Path,
    host: Option<&str>,
    effective_at: Option<DateTime<Utc>>,
    flags: &Disengagement,
    options: &OffboardOptions,
) -> ExitCode {
    let result = async {
        let project = project_coordinates(root)?;
        let template = template_path(root, OFFBOARDING)?;
        let code = draft_code(&template)?;
        if options.cancel {
            cancel_begin_notation(host, &project.code, code).await?;
            return Ok(());
        }
        if options.filed {
            require_filed_offboarding(host, &project.code).await?;
            retire_begin_notation(host, &project.code, code).await?;
            ensure_archive_ready(root)?;
            let closed = super::archive::close(
                host,
                &project.code,
                root,
                super::archive::CloseOptions {
                    reason: model::projects::ClosureReason::EngagementCompleted,
                    effective_at,
                    no_archive: false,
                    no_repository: false,
                    dry_run: false,
                    deadlines: None,
                },
            )
            .await;
            if closed != ExitCode::SUCCESS {
                return Err(anyhow!("could not close the Project from the filed offboarding PDF"));
            }
            return Ok(());
        }
        let plan = manifest::read(root).and_then(|manifest| manifest.legal_plan);
        let mut delivered = false;
        if let Some(plan) = plan.as_deref() {
            if flags.status {
                let mut status = disengagement::status(host, &project.code).await?;
                status["draft"] = if !template.is_file() {
                    "not drafted"
                } else if std::fs::read_to_string(&template).is_ok_and(|body| is_unedited_stub(&body)) {
                    "unedited stub"
                } else {
                    "drafted"
                }
                .into();
                println!("{}", serde_json::to_string_pretty(&status)?);
                return Ok(());
            }
            if flags.sent_letter.is_some() {
                let status = disengagement::file_sent(host, &project.code, flags).await?;
                println!("{}", serde_json::to_string_pretty(&status)?);
                return Ok(());
            }
            if flags.drafting() {
                if template.is_file() {
                    return Err(anyhow!(
                        "{} already exists; edit it instead of drafting again",
                        template.display()
                    ));
                }
                let case_number = disengagement::case_number(host, &project.code).await?;
                let letter = disengagement::draft(plan, case_number.as_deref(), flags)?;
                std::fs::create_dir_all(template.parent().unwrap_or(Path::new(".")))?;
                std::fs::write(&template, letter)
                    .with_context(|| format!("write {}", template.display()))?;
                println!(
                    "wrote {} — review and edit the disengagement letter, commit it, then run `navigator project offboard` to open it",
                    template.display()
                );
                return Ok(());
            }
            let status = disengagement::status(host, &project.code).await?;
            delivered = status["delivered"] == true;
            if !delivered && has_signed_pointer(root, OFFBOARDING)? {
                return Err(anyhow!(
                    "a Legal Plan matter closes only after its disengagement letter is delivered; file {}",
                    status["missing"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(serde_json::Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" and ")
                ));
            }
        } else if flags.status || flags.sent_letter.is_some() || flags.drafting() {
            return Err(anyhow!(
                "the disengagement flags apply to a Legal Plan matter; navigator.yaml names no legal_plan"
            ));
        }
        if !delivered && !template.is_file() {
            write_template_stub(&template, OFFBOARDING)?;
            println!(
                "wrote {} — draft the letter before opening it",
                template.display()
            );
            return Ok(());
        }
        let published = (!delivered)
            .then(|| require_template_matches_main(root, OFFBOARDING))
            .transpose()?;

        if !delivered && !has_signed_pointer(root, OFFBOARDING)? {
            if let Some(row) = remote::notation_rows(host, &project.code)
                .await?
                .into_iter()
                .find(|row| row.template_code == code && row.notation_id.is_some())
            {
                println!(
                    "offboarding notation {} is already open in state {}",
                    row.notation_id.as_deref().unwrap_or_default(),
                    row.current_state.as_deref().unwrap_or("unknown")
                );
                return Ok(());
            }
            if remote::notation_create(
                host,
                code,
                &project.client_dri,
                &project.code,
                None,
                None,
                published.as_ref(),
            )
            .await
                != ExitCode::SUCCESS
            {
                return Err(anyhow!("could not open the offboarding notation"));
            }
            return Ok(());
        }

        ensure_archive_ready(root)?;
        // `project close` verifies the forge before closing, files the archive, and freezes
        // the Forgejo repository with a readback.
        let closed = super::archive::close(
            host,
            &project.code,
            root,
            super::archive::CloseOptions {
                reason: model::projects::ClosureReason::EngagementCompleted,
                effective_at,
                no_archive: false,
                    no_repository: false,
                dry_run: false,
                deadlines: None,
            },
        )
        .await;
        if closed != ExitCode::SUCCESS {
            return Err(anyhow!("could not close and archive the Project"));
        }
        println!("offboarded {}", project.code);
        Ok(())
    }
    .await;

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator project offboard: {error:#}");
            ExitCode::FAILURE
        }
    }
}

struct ProjectCoordinates {
    code: String,
    client_dri: String,
}

fn project_coordinates(root: &Path) -> Result<ProjectCoordinates> {
    let manifest = manifest::read(root)
        .ok_or_else(|| anyhow!("no valid navigator.yaml in {}", root.display()))?;
    Ok(ProjectCoordinates {
        code: manifest
            .project
            .ok_or_else(|| anyhow!("navigator.yaml has no Project code"))?,
        client_dri: manifest
            .client_dri
            .ok_or_else(|| anyhow!("navigator.yaml has no project.client_dri"))?,
    })
}

fn template_relative(root: &Path, kind: &str) -> Result<String> {
    if kind == ONBOARDING {
        if let Some(relative) = letter::declared(root)? {
            let path = letter::checked_path(root, &relative)?;
            let contents =
                std::fs::read_to_string(path).context("read the declared engagement Draft")?;
            if is_legacy_letter(&contents) {
                return Err(anyhow!("the declared engagement Draft needs `navigator project migrate-letter` before onboarding"));
            }
            let declared_kind = rules::frontmatter::extract(&contents)
                .and_then(|frontmatter| rules::frontmatter::field(frontmatter, "kind"));
            if declared_kind.as_deref() != Some(ONBOARDING) {
                return Err(anyhow!("the declared engagement Draft must have kind: onboarding; only onboarding-derived agreements can be migrated"));
            }
            return Ok(relative);
        }
    }
    let directory = super::repository::draft_directory(root);
    let folder = root.join(directory);
    let mut authored = Vec::new();
    if folder.is_dir() {
        for entry in
            std::fs::read_dir(&folder).with_context(|| format!("read {}", folder.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            if !path.is_file() || path.extension().is_none_or(|extension| extension != "md") {
                continue;
            }
            let body = std::fs::read_to_string(&path)
                .with_context(|| format!("read {}", path.display()))?;
            if is_unedited_stub(&body) {
                continue;
            }
            let declared_kind = rules::frontmatter::extract(&body)
                .and_then(|frontmatter| rules::frontmatter::field(frontmatter, "kind"));
            if declared_kind.as_deref() == Some(kind) {
                let filename = entry.file_name();
                let filename = filename
                    .to_str()
                    .ok_or_else(|| anyhow!("a {kind} Draft has a non-UTF-8 filename"))?;
                authored.push(format!("{directory}/{filename}"));
            }
        }
    }
    authored.sort();
    match authored.as_slice() {
        [] if kind == ONBOARDING && !migration_candidates(root, directory)?.is_empty() => Err(anyhow!(
            "an engagement agreement needs `navigator project migrate-letter` before onboarding"
        )),
        [] => Ok(format!("{directory}/{}.md", template_code(kind))),
        [relative] => Ok(relative.clone()),
        _ => Err(anyhow!(
            "multiple {kind} Drafts in {directory}: {}; keep one authored {kind} Draft before opening its notation",
            authored.join(", ")
        )),
    }
}

fn template_path(root: &Path, kind: &str) -> Result<PathBuf> {
    Ok(root.join(template_relative(root, kind)?))
}

/// Only tests compare a checkout's letter Draft against the unedited stub
/// the shared scaffold wrote; production commands write through
/// [`write_template_stub`] and never re-derive the path.
#[cfg(test)]
pub use project_scaffold::scaffold_draft;
/// The repository-relative path and stub bytes of `kind`'s letter Draft, as
/// `repository scaffold` writes it into a new Project repository. The
/// canonical bytes live in `project-scaffold` so the CLI's scaffold and the
/// server-side repository seeding write the same placeholder.
pub use project_scaffold::{template_code, template_placeholder, template_stub};

fn write_template_stub(path: &Path, kind: &str) -> Result<()> {
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).with_context(|| {
        format!(
            "create {}",
            path.parent().unwrap_or(Path::new(".")).display()
        )
    })?;
    std::fs::write(path, template_stub(kind)).with_context(|| format!("write {}", path.display()))
}

/// Whether `contents` is a lifecycle letter stub nobody has drafted yet.
/// Such a file is a placeholder, never an attorney's edit.
pub use project_scaffold::is_unedited_stub;
/// The `kind:` value a legacy engagement letter declares: a Project-local
/// agreement draft, not a shared-template kind. A letter is *legacy* when it
/// declares this kind together with a [`LINEAGE_FIELD`] naming the shared
/// template it was authored from — together they mark the draft that the
/// migration verb moves onto the canonical onboarding path.
const LEGACY_ONBOARDING_KIND: &str = "agreement";
const LINEAGE_FIELD: &str = "derived_from";

/// Move a legacy engagement letter onto the canonical onboarding path so
/// `navigator project onboard` opens the notation it was drafted for.
///
/// A legacy letter is a non-stub `drafts/` document declaring
/// `kind: {LEGACY_ONBOARDING_KIND}` and a [`LINEAGE_FIELD`] pointing at the
/// onboarding shared template it descended from. Exactly one such letter is expected:
/// the verb rewrites its `kind:` to `onboarding`, moves the file to
/// `{draft_directory}/onboarding__letter.md`, and leaves the `derived_from`
/// lineage and the rest of the document untouched. An unedited stub already
/// sitting at the canonical path is replaced; an authored canonical draft
/// refuses the migration so a lawyer's writing is never overwritten.
///
/// The migration retypes the Draft and rewrites its page references together;
/// `Kind::opens_a_matter` and the rule engine are untouched, and
/// `derived_from` stays documentation-only.
pub fn migrate_letter(root: &Path) -> Result<()> {
    let directory = super::repository::draft_directory(root);
    let legacy = if let Some(relative) = letter::declared(root)? {
        let path = letter::checked_path(root, &relative)?;
        let contents =
            std::fs::read_to_string(&path).context("read the declared engagement Draft")?;
        if !is_legacy_letter(&contents) {
            return Err(anyhow!(
                "the declared engagement Draft is not an onboarding-derived agreement"
            ));
        }
        vec![path]
    } else {
        migration_candidates(root, directory)?
    };
    match legacy.as_slice() {
        [path] => migrate_letter_file(root, directory, path),
        [] => Err(anyhow!(
            "no legacy letter to migrate: a legacy letter declares `kind: \
             {LEGACY_ONBOARDING_KIND}` and a `{LINEAGE_FIELD}: onboarding__*` lineage in `{directory}/`; \
             nothing there declares both"
        )),
        [first, rest @ ..] => Err(anyhow!(
            "multiple legacy letters to migrate: {} and {}; retire or \
             migrate all but one before running this again",
            first.display(),
            rest.iter()
                .map(|path| format!("`{}`", path.display()))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn migration_candidates(root: &Path, directory: &str) -> Result<Vec<PathBuf>> {
    let drafts = root.join(directory);
    if !drafts.exists() {
        return Ok(Vec::new());
    }
    let mut legacy = Vec::new();
    for entry in std::fs::read_dir(&drafts).context("read the Project Draft directory")? {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "md") {
            continue;
        }
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .context("Draft path is not UTF-8")?;
        letter::checked_path(root, relative)?;
        let contents = std::fs::read_to_string(&path).context("read the engagement Draft")?;
        if !is_unedited_stub(&contents) && is_legacy_letter(&contents) {
            legacy.push(path);
        }
    }
    legacy.sort();
    Ok(legacy)
}

/// Whether the document is a legacy letter: an agreement-kind draft that
/// records an `onboarding__*` shared-template lineage.
fn is_legacy_letter(contents: &str) -> bool {
    let frontmatter = rules::frontmatter::extract(contents);
    frontmatter
        .and_then(|frontmatter| rules::frontmatter::field(frontmatter, "kind"))
        .is_some_and(|kind| kind == LEGACY_ONBOARDING_KIND)
        && frontmatter.is_some_and(|frontmatter| {
            rules::frontmatter::field(frontmatter, LINEAGE_FIELD)
                .is_some_and(|lineage| lineage.starts_with("onboarding__"))
        })
}

/// Move one legacy letter to the canonical onboarding path with its `kind:`
/// retyped, replacing an unedited stub that occupies the destination.
fn migrate_letter_file(root: &Path, directory: &str, source: &Path) -> Result<()> {
    let contents =
        std::fs::read_to_string(source).with_context(|| format!("read {}", source.display()))?;
    let retyped = retyped_kind(&contents, ONBOARDING).ok_or_else(|| {
        anyhow!(
            "{} declares no `kind:` frontmatter field to retype",
            source.display()
        )
    })?;
    let target = root
        .join(directory)
        .join(format!("{}.md", template_code(ONBOARDING)));
    if target
        .symlink_metadata()
        .is_ok_and(|metadata| !metadata.is_file())
    {
        return Err(anyhow!(
            "the canonical letter destination must be a regular file"
        ));
    }
    if source != target && target.is_file() {
        let existing = std::fs::read_to_string(&target)
            .with_context(|| format!("read {}", target.display()))?;
        if !is_unedited_stub(&existing) {
            return Err(anyhow!(
                "refusing to migrate {} onto the already authored {} — retire one of the \
                 two letters first, then run this again",
                source.display(),
                target.display()
            ));
        }
    }
    letter::migrate(root, source, &target, &contents, &retyped)?;
    println!("migrated {} -> {}", source.display(), target.display());
    println!("next: review `git status`, commit the move, then run `navigator project onboard`");
    Ok(())
}

/// The document with its frontmatter `kind:` line rewritten to `new_kind`,
/// or `None` when no `kind:` line is declared. Only the frontmatter block is
/// touched; the body is returned verbatim.
fn retyped_kind(contents: &str, new_kind: &str) -> Option<String> {
    let (frontmatter, body) = rules::frontmatter::split(contents)?;
    let newline = if frontmatter.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut lines: Vec<String> = frontmatter.lines().map(ToString::to_string).collect();
    let mut retyped = false;
    for line in &mut lines {
        if !retyped && line.starts_with("kind:") {
            *line = format!("kind: {new_kind}");
            retyped = true;
        }
    }
    if !retyped {
        return None;
    }
    Some(format!(
        "---{newline}{}{newline}---{newline}{body}",
        lines.join(newline)
    ))
}

/// Refuse unless `kind`'s Draft is published unchanged on the primary forge, and
/// return it as published: the server opens this letter, never the shared
/// catalog's template of the same code.
fn require_template_matches_main(root: &Path, kind: &str) -> Result<remote::PublishedDraft> {
    let relative = template_relative(root, kind)?;
    published_draft(root, &relative)
}

pub(crate) fn checkout_draft(
    root: &Path,
    project: &str,
    code: &str,
) -> Result<Option<remote::PublishedDraft>> {
    use rules::project_blueprints::BlueprintSelection;
    if manifest::read(root)
        .and_then(|manifest| manifest.project)
        .as_deref()
        != Some(project)
    {
        return Ok(None);
    }
    anyhow::ensure!(
        !code.is_empty()
            && code
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "expected a Draft code"
    );
    let directory = match super::repository::blueprint_directory(root) {
        BlueprintSelection::Selected(directory) => directory.as_str(),
        BlueprintSelection::Absent => return Ok(None),
        BlueprintSelection::Ambiguous => {
            anyhow::bail!("choose one Project Draft directory: drafts/ or templates/")
        }
    };
    let relative = format!("{directory}/{code}.md");
    if !root.join(&relative).is_file() {
        return Ok(None);
    }
    published_draft(root, &relative).map(Some)
}

/// Whether `code`'s Draft published on this checkout's main differs from
/// the Draft at `pinned_commit`. `false` when it cannot be proven: the
/// checkout is another Project's, has no such Draft, or lacks the commit.
pub(crate) fn published_draft_changed_since(
    root: &Path,
    project: &str,
    code: &str,
    pinned_commit: &str,
) -> bool {
    let (Ok(Some(published)), rules::project_blueprints::BlueprintSelection::Selected(directory)) = (
        checkout_draft(root, project, code),
        super::repository::blueprint_directory(root),
    ) else {
        return false;
    };
    let directory = directory.as_str();
    let shown = git(
        root,
        &["show", &format!("{pinned_commit}:{directory}/{code}.md")],
    );
    match shown {
        Ok(output) if output.status.success() => output.stdout != published.source.as_bytes(),
        _ => false,
    }
}

pub(crate) fn published_draft(root: &Path, relative: &str) -> Result<remote::PublishedDraft> {
    let remote = draft_publication_remote(root)?;
    let main = format!("{remote}/main");
    git_text(root, &["fetch", "--no-tags", &remote, "main"])
        .with_context(|| format!("refresh published Project Draft from {main}"))?;
    let commit_sha = git_text(root, &["rev-parse", "FETCH_HEAD"])?;
    let object = format!("{commit_sha}:{relative}");
    let shown = git(root, &["show", &object])?;
    anyhow::ensure!(
        shown.status.success(),
        "{main} has no {relative}; publish the Draft before opening its Notation"
    );
    let source = String::from_utf8(shown.stdout)
        .with_context(|| format!("{relative} on {main} is not UTF-8"))?;
    let local = std::fs::read(root.join(relative))
        .with_context(|| format!("read local Project Draft {relative}"))?;
    anyhow::ensure!(
        local == source.as_bytes(),
        "local {relative} differs from {main}; publish the Draft before opening its Notation"
    );
    Ok(remote::PublishedDraft { source, commit_sha })
}

/// The remote that publishes this checkout's Drafts: Forgejo when `origin` is
/// GitHub's public snapshot, otherwise `origin`.
fn draft_publication_remote(root: &Path) -> Result<String> {
    let names = git_text(root, &["remote"])?;
    let remotes: Vec<(String, String)> = names
        .lines()
        .filter(|name| !name.is_empty())
        .map(|name| git_text(root, &["remote", "get-url", name]).map(|url| (name.to_string(), url)))
        .collect::<Result<_>>()?;
    let origin_is_github = remotes
        .iter()
        .find(|(name, _)| name == "origin")
        .is_some_and(|(_, url)| github_remote(url));
    if !origin_is_github {
        return Ok("origin".into());
    }
    if let Some((name, _)) = remotes
        .iter()
        .find(|(name, url)| name == "forgejo" && !github_remote(url))
        .or_else(|| {
            remotes
                .iter()
                .find(|(name, url)| name != "origin" && !github_remote(url))
        })
    {
        return Ok(name.clone());
    }
    anyhow::bail!(
        "origin is GitHub; add the Project's authoritative Forgejo remote before opening a Notation"
    )
}

fn github_remote(url: &str) -> bool {
    url.starts_with("git@github.com:")
        || url.starts_with("git@ssh.github.com:")
        || url::Url::parse(url).is_ok_and(|parsed| {
            matches!(
                (parsed.scheme(), parsed.host_str()),
                ("https", Some("github.com")) | ("ssh", Some("github.com" | "ssh.github.com"))
            )
        })
}

fn has_signed_pointer(root: &Path, kind: &str) -> Result<bool> {
    let folder = root
        .join(crate::document_sync::POINTER_DIRECTORY)
        .join(kind);
    if !folder.is_dir() {
        return Ok(false);
    }
    for entry in std::fs::read_dir(&folder).with_context(|| format!("read {}", folder.display()))? {
        let entry = entry?;
        let path = entry.path();
        if path
            .extension()
            .is_none_or(|extension| extension != "yaml" && extension != "yml")
        {
            continue;
        }
        let pointer = model::document_pointers::DocumentPointer::from_yaml(
            &std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?,
        )?;
        let source_name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        if source_name.ends_with("_signed.pdf") && pointer.docusign_envelope_id.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn ensure_archive_ready(root: &Path) -> Result<()> {
    let status = git(root, &["status", "--porcelain"])?;
    if !status.status.success() {
        return Err(anyhow!("could not read git status in {}", root.display()));
    }
    if !String::from_utf8_lossy(&status.stdout).trim().is_empty() {
        return Err(anyhow!("refusing to archive a dirty Project repository"));
    }
    published_main(root)?;
    Ok(())
}

/// The commit `origin/main` publishes. A checkout whose `HEAD` is any other
/// commit is refused, and the error names both commits.
pub(crate) fn published_main(root: &Path) -> Result<String> {
    git(root, &["fetch", "origin", "main"]).context("fetch origin/main before archiving")?;
    let head = git_text(root, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    let main = git_text(root, &["rev-parse", "--verify", "origin/main^{commit}"])?;
    if !head.eq_ignore_ascii_case(&main) {
        return Err(anyhow!(
            "refusing to archive: HEAD {head} differs from origin/main {main}"
        ));
    }
    Ok(main)
}

pub fn git_text(root: &Path, args: &[&str]) -> Result<String> {
    let output = git(root, args)?;
    if !output.status.success() {
        return Err(anyhow!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub fn git(root: &Path, args: &[&str]) -> Result<std::process::Output> {
    // An argument with a NUL byte cannot be passed to any process.
    #[cfg(test)]
    let args = if super::test_git::broken(args) {
        &["\0"]
    } else {
        args
    };
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .with_context(|| format!("run git {} in {}", args.join(" "), root.display()))
}

pub fn github_token() -> Result<String> {
    for key in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(value) = std::env::var(key) {
            if !value.trim().is_empty() {
                return Ok(value);
            }
        }
    }
    let output = Command::new("gh")
        .args(["auth", "token"])
        .output()
        .context("read GitHub credentials with `gh auth token`")?;
    if !output.status.success() {
        return Err(anyhow!(
            "GitHub authentication is unavailable; run `gh auth login`"
        ));
    }
    let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if token.is_empty() {
        return Err(anyhow!("`gh auth token` returned no GitHub token"));
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::{
        checkout_draft, ensure_archive_ready, github_token, has_signed_pointer,
        project_coordinates, published_main, require_template_matches_main, run_offboard, run_open,
        scaffold_draft, template_code, template_path, template_relative, write_template_stub,
        OFFBOARDING, ONBOARDING,
    };
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode};

    fn git(root: &Path, args: &[&str]) -> std::process::Output {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap()
    }

    fn git_ok(root: &Path, args: &[&str]) {
        let output = git(root, args);
        assert!(output.status.success(), "git {args:?} failed: {output:?}");
    }

    /// The environment token wins. A blank one falls through to `gh`, which a
    /// stand-in can refuse, leave empty, or answer.
    #[test]
    fn github_token_prefers_the_environment_and_reports_a_missing_cli_token() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::github_token_prefers_the_environment_and_reports_a_missing_cli_token"
        )) {
            return;
        }

        std::env::set_var("GH_TOKEN", "synthetic-env-token");
        std::env::remove_var("GITHUB_TOKEN");
        assert_eq!(github_token().unwrap(), "synthetic-env-token");

        std::env::set_var("GH_TOKEN", "  ");
        std::env::set_var("GITHUB_TOKEN", "synthetic-github-token");
        assert_eq!(github_token().unwrap(), "synthetic-github-token");

        std::env::remove_var("GH_TOKEN");
        std::env::remove_var("GITHUB_TOKEN");
        let bin = tempfile::tempdir().expect("gh bin");
        let script = bin.path().join("gh");
        std::fs::write(&script, "#!/bin/sh\nexit 1\n").expect("gh script");
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("gh mode");
        std::env::set_var("PATH", bin.path());
        let missing = github_token().unwrap_err();
        assert!(missing.to_string().contains("gh auth login"), "{missing}");

        std::fs::write(&script, "#!/bin/sh\nprintf '\\n'\n").expect("blank gh");
        let blank = github_token().unwrap_err();
        assert!(
            blank.to_string().contains("returned no GitHub token"),
            "{blank}"
        );

        std::fs::write(&script, "#!/bin/sh\nprintf 'synthetic-cli-token\\n'\n").expect("token gh");
        assert_eq!(github_token().unwrap(), "synthetic-cli-token");
    }

    fn write_manifest(root: &Path) {
        std::fs::write(
            root.join("navigator.yaml"),
            "project:\n  host: navigator.example.test\n  name: acme\n  client_dri: client@example.com\n",
        )
        .unwrap();
    }

    fn init_project_repository(root: &Path, kind: &str) {
        git_ok(root, &["init", "--quiet", "--initial-branch=main"]);
        git_ok(root, &["config", "user.name", "Test Contributor"]);
        git_ok(root, &["config", "user.email", "contributor@example.com"]);
        git_ok(root, &["config", "commit.gpgsign", "false"]);
        write_manifest(root);
        let template = template_path(root, kind).unwrap();
        std::fs::create_dir_all(template.parent().unwrap()).unwrap();
        std::fs::write(template, "---\nkind: letter\ntitle: Letter\n---\n").unwrap();
        git_ok(root, &["add", "navigator.yaml", "drafts"]);
        git_ok(root, &["commit", "--quiet", "-m", "Initial Project"]);
        git_ok(
            root,
            &[
                "init",
                "--quiet",
                "--bare",
                "--initial-branch=main",
                ".origin.git",
            ],
        );
        std::fs::write(root.join(".git/info/exclude"), ".origin.git/\n").unwrap();
        git_ok(root, &["remote", "add", "origin", ".origin.git"]);
        git_ok(
            root,
            &["push", "--quiet", "--set-upstream", "origin", "main"],
        );
        git_ok(root, &["fetch", "--quiet", "origin", "main"]);
    }

    #[test]
    fn a_missing_template_gets_a_draft_stub() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("drafts/offboarding__letter.md");
        write_template_stub(&path, "offboarding").unwrap();
        let body = std::fs::read_to_string(path).unwrap();
        assert!(body.contains("kind: offboarding"));
        assert!(body.contains("Draft this letter"));
        assert!(body.contains("navigator project offboard"));
    }

    #[test]
    fn template_codes_map_lifecycle_kinds_to_published_letter_names() {
        assert_eq!(template_code(ONBOARDING), "onboarding__letter");
        assert_eq!(template_code(OFFBOARDING), "offboarding__letter");
        assert_eq!(template_code("engagement__letter"), "engagement__letter");
        assert_eq!(
            template_path(Path::new("project"), ONBOARDING).unwrap(),
            PathBuf::from("project/drafts/onboarding__letter.md")
        );
    }

    #[test]
    fn an_existing_kind_named_lifecycle_draft_is_selected() {
        for directory in ["drafts", "templates"] {
            for kind in [ONBOARDING, OFFBOARDING] {
                let root = tempfile::tempdir().unwrap();
                std::fs::create_dir(root.path().join(directory)).unwrap();
                std::fs::write(
                    root.path().join(format!("{directory}/{kind}.md")),
                    format!("---\nkind: {kind}\n---\nAuthored draft.\n"),
                )
                .unwrap();
                assert_eq!(
                    template_relative(root.path(), kind).unwrap(),
                    format!("{directory}/{kind}.md")
                );
            }
        }
    }

    #[test]
    fn an_authored_kind_named_draft_takes_precedence_over_an_unedited_stub() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("drafts")).unwrap();
        std::fs::write(
            root.path().join("drafts/onboarding.md"),
            "---\nkind: onboarding\n---\nAuthored draft.\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join("drafts/onboarding__letter.md"),
            super::template_stub(ONBOARDING),
        )
        .unwrap();
        assert_eq!(
            template_relative(root.path(), ONBOARDING).unwrap(),
            "drafts/onboarding.md"
        );
        std::fs::write(
            root.path().join("drafts/onboarding__letter.md"),
            "---\nkind: onboarding\n---\nAuthored canonical draft.\n",
        )
        .unwrap();
        assert!(template_relative(root.path(), ONBOARDING)
            .unwrap_err()
            .to_string()
            .contains("multiple onboarding Drafts"));
    }

    #[test]
    fn a_body_only_placeholder_does_not_hide_an_authored_lifecycle_letter() {
        for (kind, command) in [(ONBOARDING, "onboard"), (OFFBOARDING, "offboard")] {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir(root.path().join("drafts")).unwrap();
            let placeholder = format!("---\nkind: {kind}\ntitle: Undrafted letter\nrespondent_type: person_and_entity\nconfidential: true\n---\n\nDraft this letter before running `navigator project {command}` again.\n");
            std::fs::write(
                root.path()
                    .join(format!("drafts/{}.md", template_code(kind))),
                placeholder,
            )
            .unwrap();
            std::fs::write(
                root.path().join(format!("drafts/{kind}.md")),
                format!("---\nkind: {kind}\n---\nAuthored letter.\n"),
            )
            .unwrap();
            assert_eq!(
                template_relative(root.path(), kind).unwrap(),
                format!("drafts/{kind}.md")
            );
        }
    }

    #[tokio::test]
    async fn multiple_authored_onboarding_drafts_are_refused_before_remote_requests() {
        let root = tempfile::tempdir().unwrap();
        write_manifest(root.path());
        std::fs::create_dir(root.path().join("drafts")).unwrap();
        for name in ["onboarding.md", "onboarding__letter.md"] {
            std::fs::write(
                root.path().join("drafts").join(name),
                "---\nkind: onboarding\n---\nAuthored letter.\n",
            )
            .unwrap();
        }
        let error = run_open(root.path(), None, ONBOARDING, None, None)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("multiple onboarding Drafts"),
            "ambiguous Drafts must be refused before Git or HTTP: {error:#}"
        );
    }

    #[test]
    fn project_coordinates_requires_a_parseable_manifest_with_project_and_client() {
        let root = tempfile::tempdir().unwrap();
        assert!(project_coordinates(root.path()).is_err());

        std::fs::write(root.path().join("navigator.yaml"), "project: []\n").unwrap();
        assert!(project_coordinates(root.path()).is_err());

        std::fs::write(
            root.path().join("navigator.yaml"),
            "project:\n  host: navigator.example.test\n  name: acme\n",
        )
        .unwrap();
        let error = project_coordinates(root.path()).err().unwrap();
        assert!(error.to_string().contains("client_dri"));

        write_manifest(root.path());
        let project = project_coordinates(root.path()).unwrap();
        assert_eq!(project.code, "acme");
        assert_eq!(project.client_dri, "client@example.com");
    }

    #[test]
    fn template_stubs_create_the_requested_onboarding_and_offboarding_drafts() {
        let root = tempfile::tempdir().unwrap();
        for (kind, expected_title, expected_command) in [
            (ONBOARDING, "Onboarding letter", "onboard"),
            (OFFBOARDING, "Offboarding letter", "offboard"),
        ] {
            let path = template_path(root.path(), kind).unwrap();
            write_template_stub(&path, kind).unwrap();
            let body = std::fs::read_to_string(path).unwrap();
            assert!(body.contains(&format!("title: {expected_title}")));
            assert!(body.contains(&format!("navigator project {expected_command}")));
        }
    }

    #[test]
    fn the_onboarding_stub_starts_compliant_with_the_engagement_arbitration_clause() {
        use rules::Rule;
        let (_, stub) = scaffold_draft(ONBOARDING);
        let violations = rules::clauses::ClauseReferences::default().lint(&rules::SourceFile {
            path: "drafts/onboarding__letter.md".into(),
            contents: stub.clone(),
        });
        assert!(violations.is_empty(), "{violations:?}");
        assert!(stub.contains("jurisdiction__governing_law"));
        assert!(stub.contains("jurisdiction__arbitration_seat"));
        assert!(rules::clauses::compile(&stub).is_ok());
    }

    #[test]
    fn published_templates_must_exist_on_main_and_match_the_checkout() {
        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), ONBOARDING);
        require_template_matches_main(root.path(), ONBOARDING).unwrap();

        let missing = require_template_matches_main(root.path(), "unpublished").unwrap_err();
        assert!(missing.to_string().contains("origin/main has no"));

        std::fs::write(
            template_path(root.path(), ONBOARDING).unwrap(),
            "---\nkind: letter\ntitle: Local edit\n---\n",
        )
        .unwrap();
        let changed = require_template_matches_main(root.path(), ONBOARDING).unwrap_err();
        assert!(changed.to_string().contains("differs from origin/main"));
    }

    #[test]
    fn a_published_draft_compares_against_forgejo_when_origin_is_github() {
        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), ONBOARDING);
        git_ok(
            root.path(),
            &["clone", "--quiet", "--bare", ".origin.git", ".forgejo.git"],
        );
        std::fs::write(
            root.path().join(".git/info/exclude"),
            ".origin.git/\n.forgejo.git/\n",
        )
        .unwrap();
        git_ok(root.path(), &["remote", "add", "forgejo", ".forgejo.git"]);
        let draft = template_path(root.path(), ONBOARDING).unwrap();
        std::fs::write(
            &draft,
            "---\nkind: declaration\ntitle: Forgejo Letter\n---\n",
        )
        .unwrap();
        git_ok(
            root.path(),
            &["commit", "--quiet", "-am", "Publish the Draft"],
        );
        git_ok(root.path(), &["push", "--quiet", "forgejo", "main"]);
        git_ok(
            root.path(),
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com/neon-law/acme.git",
            ],
        );

        let published = require_template_matches_main(root.path(), ONBOARDING).unwrap();
        assert_eq!(published.source, std::fs::read_to_string(&draft).unwrap());

        std::fs::write(&draft, "---\nkind: letter\ntitle: Local edit\n---\n").unwrap();
        let changed = require_template_matches_main(root.path(), ONBOARDING).unwrap_err();
        let message = changed.to_string();
        assert!(message.contains("differs from forgejo/main"), "{message}");
        assert!(
            !message.contains("origin/main"),
            "GitHub origin is not the publication source: {message}"
        );
    }

    #[test]
    fn a_github_origin_without_a_forgejo_remote_cannot_prove_publication() {
        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), ONBOARDING);
        git_ok(
            root.path(),
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com/neon-law/acme.git",
            ],
        );
        let error = require_template_matches_main(root.path(), ONBOARDING).unwrap_err();
        assert!(
            error.to_string().contains("authoritative Forgejo remote"),
            "{error}"
        );
    }

    /// LAW-530: a run opened from one published revision is stale once its
    /// Draft changes on main, and current at the revision it was opened from.
    #[test]
    fn a_run_is_stale_once_its_published_draft_changes_on_main() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        init_project_repository(path, ONBOARDING);
        let code = project_coordinates(path).unwrap().code;
        let pinned = super::git_text(path, &["rev-parse", "origin/main"]).unwrap();
        let changed = |commit: &str| {
            super::published_draft_changed_since(path, &code, "onboarding__letter", commit)
        };
        assert!(!changed(&pinned));
        assert!(!super::published_draft_changed_since(
            path,
            "another-project",
            "onboarding__letter",
            &pinned
        ));

        let draft = template_path(path, ONBOARDING).unwrap();
        std::fs::write(&draft, "---\nkind: letter\ntitle: Revised Letter\n---\n").unwrap();
        git_ok(path, &["commit", "--quiet", "-am", "Revise the Draft"]);
        git_ok(path, &["push", "--quiet", "origin", "main"]);
        assert!(changed(&pinned));
        let head = super::git_text(path, &["rev-parse", "HEAD"]).unwrap();
        assert!(!changed(&head));
        assert!(
            !changed(&"0".repeat(40)),
            "an unknown commit proves nothing"
        );
    }

    #[test]
    fn a_published_project_draft_is_selected_only_for_its_own_matter() {
        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), ONBOARDING);
        let code = project_coordinates(root.path()).unwrap().code;
        assert!(checkout_draft(root.path(), &code, "onboarding__letter")
            .unwrap()
            .is_some());
        assert!(
            checkout_draft(root.path(), "another-project", "onboarding__letter")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn archive_requires_a_clean_checkout_at_origin_main() {
        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), OFFBOARDING);
        ensure_archive_ready(root.path()).unwrap();

        std::fs::write(root.path().join("untracked.txt"), "pending work").unwrap();
        let dirty = ensure_archive_ready(root.path()).unwrap_err();
        assert!(dirty.to_string().contains("dirty Project repository"));
        std::fs::remove_file(root.path().join("untracked.txt")).unwrap();

        std::fs::write(root.path().join("new.txt"), "ahead of main").unwrap();
        git_ok(root.path(), &["add", "new.txt"]);
        git_ok(root.path(), &["commit", "--quiet", "-m", "Local change"]);
        let head = super::git_text(root.path(), &["rev-parse", "HEAD"]).unwrap();
        let main = super::git_text(root.path(), &["rev-parse", "origin/main"]).unwrap();
        let ahead = ensure_archive_ready(root.path()).unwrap_err();
        let message = ahead.to_string();
        assert!(
            message.contains(&head) && message.contains(&main) && message.contains("origin/main"),
            "{message}"
        );
        assert_ne!(head, main);
        assert!(published_main(root.path()).is_err());
    }

    fn legacy_letter() -> String {
        "---
kind: agreement
title: Engagement letter
respondent_type: person_and_entity
confidential: true
derived_from: onboarding__letter
questionnaire:
  BEGIN:
    _: jurisdiction__governing_law
  jurisdiction__governing_law:
    _: jurisdiction__arbitration_seat
  jurisdiction__arbitration_seat:
    _: END
clauses:
  arbitration:
    source: engagement_arbitration@1
    inputs:
      law: jurisdiction__governing_law
      seat: jurisdiction__arbitration_seat
workflow:
  BEGIN:
    created: lawyer_review
  lawyer_review:
    approved: generate_pdf__letter_pdf
  generate_pdf__letter_pdf:
    pdf_persisted: sent_for_signature__pending
  sent_for_signature__pending:
    signature_received: END
---

{{> arbitration}}

The Firm will represent the client.

By: {{client.signature}}
"
        .to_string()
    }

    #[test]
    fn a_legacy_agreement_letter_migrates_to_the_canonical_onboarding_path() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("drafts")).unwrap();
        std::fs::write(
            root.path().join("drafts/engagement__letter.md"),
            legacy_letter(),
        )
        .unwrap();
        super::migrate_letter(root.path()).unwrap();
        assert!(!root.path().join("drafts/engagement__letter.md").exists());
        assert_eq!(
            template_relative(root.path(), ONBOARDING).unwrap(),
            "drafts/onboarding__letter.md"
        );
        let migrated =
            std::fs::read_to_string(root.path().join("drafts/onboarding__letter.md")).unwrap();
        assert!(migrated.contains("kind: onboarding"), "{migrated}");
        assert!(migrated.contains("derived_from: onboarding__letter"));
        assert!(migrated.contains("The Firm will represent the client."));
    }

    fn declared_letter_manifest(path: &str) -> String {
        format!(
            "project:\n  host: navigator.example.test\n  name: sample-litigation\n  client_dri: client@example.test\npages:\n  - slug: engagement\n    kind: engagement_billing_records\n    title: Engagement\n    draft: '{path}'\n"
        )
    }

    #[test]
    fn onboarding_selects_the_declared_engagement_draft_before_other_authored_letters() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("templates")).unwrap();
        for name in ["chosen.md", "other.md"] {
            std::fs::write(
                root.path().join("templates").join(name),
                "---\nkind: onboarding\n---\nAuthored.\n",
            )
            .unwrap();
        }
        std::fs::write(
            root.path().join("navigator.yaml"),
            declared_letter_manifest("templates/chosen.md"),
        )
        .unwrap();
        assert_eq!(
            template_relative(root.path(), ONBOARDING).unwrap(),
            "templates/chosen.md"
        );
    }

    #[tokio::test]
    async fn a_declared_agreement_requires_migration_without_scaffolding_another_letter() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("templates")).unwrap();
        std::fs::write(root.path().join("templates/engagement.md"), legacy_letter()).unwrap();
        std::fs::write(
            root.path().join("navigator.yaml"),
            declared_letter_manifest("templates/engagement.md"),
        )
        .unwrap();
        let error = run_open(root.path(), None, ONBOARDING, None, None)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("project migrate-letter"),
            "{error:#}"
        );
        assert!(!root.path().join("templates/onboarding__letter.md").exists());
        assert_eq!(
            std::fs::read_to_string(root.path().join("templates/engagement.md")).unwrap(),
            legacy_letter()
        );
    }

    #[test]
    fn migration_rewrites_every_page_reference_and_preserves_other_manifest_bytes() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("templates")).unwrap();
        std::fs::write(root.path().join("templates/engagement.md"), legacy_letter()).unwrap();
        let original = format!("{}  - {{slug: evidence, kind: document_workbench, title: Evidence, draft: \"templates/engagement.md\"}}\nallowed_hosts:\n  example.test: approved\n", declared_letter_manifest("templates/engagement.md"));
        std::fs::write(root.path().join("navigator.yaml"), &original).unwrap();
        super::migrate_letter(root.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("navigator.yaml")).unwrap(),
            original.replace("templates/engagement.md", "templates/onboarding__letter.md")
        );
        assert_eq!(
            template_relative(root.path(), ONBOARDING).unwrap(),
            "templates/onboarding__letter.md"
        );
        assert!(!root.path().join("templates/engagement.md").exists());
        let migrated =
            std::fs::read_to_string(root.path().join("templates/onboarding__letter.md")).unwrap();
        assert_eq!(
            rules::frontmatter::split(&migrated).unwrap().1,
            rules::frontmatter::split(&legacy_letter()).unwrap().1
        );
        assert!(migrated.contains("derived_from: onboarding__letter"));
    }

    #[test]
    fn a_malformed_manifest_refuses_migration_before_any_letter_changes() {
        for manifest in [
            "pages: [\n",
            "42\n",
            "pages: wrong\n",
            "pages: [42]\n",
            "pages: [{draft: 42}]\n",
            "pages: [{slug: engagement, kind: unknown, title: Engagement, draft: drafts/engagement.md}]\n",
        ] {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir(root.path().join("drafts")).unwrap();
            std::fs::write(root.path().join("drafts/engagement.md"), legacy_letter()).unwrap();
            std::fs::write(root.path().join("navigator.yaml"), manifest).unwrap();
            assert!(super::migrate_letter(root.path()).is_err());
            assert!(!root.path().join("drafts/onboarding__letter.md").exists());
            assert_eq!(
                std::fs::read_to_string(root.path().join("drafts/engagement.md")).unwrap(),
                legacy_letter()
            );
            assert_eq!(
                std::fs::read_to_string(root.path().join("navigator.yaml")).unwrap(),
                manifest
            );
        }
    }

    #[test]
    fn unrelated_agreement_lineage_never_becomes_an_engagement() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("drafts")).unwrap();
        let original = legacy_letter().replace(
            "derived_from: onboarding__letter",
            "derived_from: unrelated__agreement",
        );
        std::fs::write(root.path().join("drafts/agreement.md"), &original).unwrap();
        let error = super::migrate_letter(root.path()).unwrap_err();
        assert!(error.to_string().contains("onboarding__"), "{error:#}");
        assert!(!root.path().join("drafts/onboarding__letter.md").exists());
        assert_eq!(
            std::fs::read_to_string(root.path().join("drafts/agreement.md")).unwrap(),
            original
        );
    }

    #[test]
    fn unsafe_or_missing_declared_drafts_refuse_before_writing_anything() {
        for draft in ["../outside.md", "/outside.md", "templates/missing.md"] {
            let root = tempfile::tempdir().unwrap();
            let original = declared_letter_manifest(draft);
            std::fs::write(root.path().join("navigator.yaml"), &original).unwrap();
            assert!(
                template_relative(root.path(), ONBOARDING).is_err(),
                "{draft}"
            );
            assert!(super::migrate_letter(root.path()).is_err(), "{draft}");
            assert!(!root.path().join("drafts").exists());
            assert_eq!(
                std::fs::read_to_string(root.path().join("navigator.yaml")).unwrap(),
                original
            );
        }
    }

    #[test]
    fn a_declared_symlink_cannot_read_or_migrate_an_outside_letter() {
        for directory_link in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let original = legacy_letter();
            std::fs::write(outside.path().join("letter.md"), &original).unwrap();
            if directory_link {
                std::os::unix::fs::symlink(outside.path(), root.path().join("templates")).unwrap();
            } else {
                std::fs::create_dir(root.path().join("templates")).unwrap();
                std::os::unix::fs::symlink(
                    outside.path().join("letter.md"),
                    root.path().join("templates/letter.md"),
                )
                .unwrap();
            }
            std::fs::write(
                root.path().join("navigator.yaml"),
                declared_letter_manifest("templates/letter.md"),
            )
            .unwrap();
            assert!(template_relative(root.path(), ONBOARDING).is_err());
            assert!(super::migrate_letter(root.path()).is_err());
            assert_eq!(
                std::fs::read_to_string(outside.path().join("letter.md")).unwrap(),
                original
            );
            assert!(!root.path().join("templates/onboarding__letter.md").exists());
        }
    }

    #[test]
    fn conflicting_declared_engagement_letters_require_a_choice_before_changes() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("drafts")).unwrap();
        for name in ["one.md", "two.md"] {
            std::fs::write(root.path().join("drafts").join(name), legacy_letter()).unwrap();
        }
        let original = format!("{}  - slug: alternative\n    kind: engagement_billing_records\n    title: Alternative\n    draft: drafts/two.md\n", declared_letter_manifest("drafts/one.md"));
        std::fs::write(root.path().join("navigator.yaml"), &original).unwrap();
        assert!(template_relative(root.path(), ONBOARDING)
            .unwrap_err()
            .to_string()
            .contains("multiple engagement Drafts"));
        assert!(super::migrate_letter(root.path()).is_err());
        assert!(!root.path().join("drafts/onboarding__letter.md").exists());
        assert_eq!(
            std::fs::read_to_string(root.path().join("navigator.yaml")).unwrap(),
            original
        );
    }

    #[test]
    fn migration_refuses_a_symlink_at_the_canonical_destination() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("drafts")).unwrap();
        std::fs::write(root.path().join("drafts/old.md"), legacy_letter()).unwrap();
        std::fs::write(outside.path().join("letter.md"), "Outside letter.").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("letter.md"),
            root.path().join("drafts/onboarding__letter.md"),
        )
        .unwrap();
        assert!(super::migrate_letter(root.path()).is_err());
        assert_eq!(
            std::fs::read_to_string(outside.path().join("letter.md")).unwrap(),
            "Outside letter."
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("drafts/old.md")).unwrap(),
            legacy_letter()
        );
    }

    #[test]
    fn retyping_a_letter_preserves_nested_kind_fields() {
        let original = "---\nmetadata:\n  kind: letter\nkind: agreement\nderived_from: onboarding__letter\n---\nBody.\n";
        assert_eq!(
            super::retyped_kind(original, ONBOARDING).unwrap(),
            original.replace("\nkind: agreement", "\nkind: onboarding")
        );
    }

    #[test]
    fn a_migrated_letter_passes_the_gate_rules_and_questionnaire_paths() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("drafts")).unwrap();
        std::fs::write(
            root.path().join("drafts/engagement__letter.md"),
            legacy_letter(),
        )
        .unwrap();
        super::migrate_letter(root.path()).unwrap();
        let contents =
            std::fs::read_to_string(root.path().join("drafts/onboarding__letter.md")).unwrap();
        let rule_set =
            rules::navigator_default_rules_with_codes(&rules::canonical_question_codes());
        let source = rules::SourceFile {
            path: "onboarding__letter.md".into(),
            contents,
        };
        let errors: Vec<_> = rule_set
            .iter()
            .flat_map(|rule| rule.lint(&source))
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn migration_and_onboarding_name_each_letter_they_cannot_take() {
        let root = tempfile::tempdir().unwrap();
        let drafts = root.path().join("drafts");
        std::fs::create_dir(&drafts).unwrap();
        let error = super::migrate_letter(root.path()).unwrap_err();
        assert!(error.to_string().contains("no legacy letter"), "{error:#}");

        std::fs::write(drafts.join("first.md"), legacy_letter()).unwrap();
        let error = template_relative(root.path(), ONBOARDING).unwrap_err();
        assert!(error.to_string().contains("migrate-letter"), "{error:#}");
        std::fs::write(drafts.join("second.md"), legacy_letter()).unwrap();
        let error = super::migrate_letter(root.path()).unwrap_err();
        assert!(
            error.to_string().contains("multiple legacy letters"),
            "{error:#}"
        );
        std::fs::remove_file(drafts.join("second.md")).unwrap();
        std::fs::create_dir(drafts.join("onboarding__letter.md")).unwrap();
        assert!(super::migrate_letter(root.path()).is_err());
        assert!(drafts.join("first.md").is_file());
    }

    #[test]
    fn a_declared_draft_must_be_an_onboarding_letter_or_a_legacy_one() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("templates")).unwrap();
        std::fs::write(
            root.path().join("templates/engagement.md"),
            "---\nkind: letter\n---\nAuthored.\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join("navigator.yaml"),
            declared_letter_manifest("templates/engagement.md"),
        )
        .unwrap();
        let error = template_relative(root.path(), ONBOARDING).unwrap_err();
        assert!(
            error.to_string().contains("must have kind: onboarding"),
            "{error:#}"
        );
        let error = super::migrate_letter(root.path()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("not an onboarding-derived agreement"),
            "{error:#}"
        );
    }

    #[test]
    fn migration_replaces_an_unedited_canonical_stub() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("drafts")).unwrap();
        std::fs::write(
            root.path().join("drafts/engagement__letter.md"),
            legacy_letter(),
        )
        .unwrap();
        write_template_stub(
            &root.path().join("drafts/onboarding__letter.md"),
            ONBOARDING,
        )
        .unwrap();
        super::migrate_letter(root.path()).unwrap();
        assert!(!root.path().join("drafts/engagement__letter.md").exists());
        let migrated =
            std::fs::read_to_string(root.path().join("drafts/onboarding__letter.md")).unwrap();
        assert!(migrated.contains("kind: onboarding"));
    }

    #[test]
    fn migration_refuses_to_overwrite_an_authored_canonical_draft() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("drafts")).unwrap();
        std::fs::write(
            root.path().join("drafts/engagement__letter.md"),
            legacy_letter(),
        )
        .unwrap();
        let canonical = root.path().join("drafts/onboarding__letter.md");
        std::fs::write(
            &canonical,
            "---\nkind: onboarding\n---\nAuthored canonical draft.\n",
        )
        .unwrap();
        let error = super::migrate_letter(root.path()).unwrap_err();
        assert!(error.to_string().contains("already authored"), "{error:#}");
        assert_eq!(
            std::fs::read_to_string(&canonical).unwrap(),
            "---\nkind: onboarding\n---\nAuthored canonical draft.\n"
        );
        assert!(root.path().join("drafts/engagement__letter.md").exists());
    }

    #[test]
    fn a_drafted_agreement_without_derived_from_is_not_a_legacy_letter() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("drafts")).unwrap();
        std::fs::write(
            root.path().join("drafts/engagement__letter.md"),
            "---\nkind: agreement\ntitle: Agreement\n---\nAuthored agreement.\n",
        )
        .unwrap();
        let error = super::migrate_letter(root.path()).unwrap_err();
        assert!(error.to_string().contains("no legacy letter"), "{error:#}");
        assert_eq!(
            std::fs::read_to_string(root.path().join("drafts/engagement__letter.md")).unwrap(),
            "---\nkind: agreement\ntitle: Agreement\n---\nAuthored agreement.\n"
        );
    }

    #[tokio::test]
    async fn onboarding_writes_a_stub_before_making_any_remote_request() {
        let root = tempfile::tempdir().unwrap();
        write_manifest(root.path());
        run_open(root.path(), None, ONBOARDING, None, None)
            .await
            .unwrap();
        let stub =
            std::fs::read_to_string(template_path(root.path(), ONBOARDING).unwrap()).unwrap();
        assert!(stub.contains("Draft this letter"));
    }

    #[tokio::test]
    async fn signed_onboarding_is_complete_once_the_published_template_matches() {
        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), ONBOARDING);
        let folder = root.path().join("blobs/onboarding");
        std::fs::create_dir_all(&folder).unwrap();
        let pointer = format!(
            "kind: onboarding\nvisibility: internal\ndocusign_envelope_id: 0199b9e4-14b7-7ad0-87a5-71ef24a46d41\ncurrent_version:\n  version: 1\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n  asset_id: 00000000-0000-0000-0000-000000000001\n",
            "a".repeat(64)
        );
        std::fs::write(folder.join("retainer_signed.pdf.yaml"), pointer).unwrap();
        run_open(root.path(), None, ONBOARDING, None, None)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn offboarding_writes_a_stub_or_refuses_to_archive_a_dirty_repository() {
        let root = tempfile::tempdir().unwrap();
        write_manifest(root.path());
        assert_eq!(
            run_offboard(
                root.path(),
                None,
                None,
                &super::Disengagement::default(),
                &super::OffboardOptions::default(),
            )
            .await,
            ExitCode::SUCCESS
        );
        assert!(template_path(root.path(), OFFBOARDING).unwrap().is_file());

        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), OFFBOARDING);
        let folder = root.path().join("blobs/offboarding");
        std::fs::create_dir_all(&folder).unwrap();
        let pointer = format!(
            "kind: offboarding\nvisibility: internal\ndocusign_envelope_id: 0199b9e4-14b7-7ad0-87a5-71ef24a46d41\ncurrent_version:\n  version: 1\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n  asset_id: 00000000-0000-0000-0000-000000000001\n",
            "a".repeat(64)
        );
        std::fs::write(folder.join("letter_signed.pdf.yaml"), pointer).unwrap();
        assert_eq!(
            run_offboard(
                root.path(),
                None,
                None,
                &super::Disengagement::default(),
                &super::OffboardOptions::default(),
            )
            .await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn an_open_notation_is_reported_instead_of_opening_a_second_one() {
        use wiremock::matchers::{method, path};
        let id = uuid::Uuid::new_v4();
        let inventory = serde_json::json!([{"id": id, "code": "acme"}]);
        let (server, _login) = crate::projects::test_login::site(inventory).await;
        let host = server.uri();
        let host = Some(host.as_str());
        let board = |rows: serde_json::Value| {
            wiremock::Mock::given(method("GET"))
                .and(path(format!("/app/api/projects/{id}/notation-inventory")))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(rows))
                .mount_as_scoped(&server)
        };
        for kind in [ONBOARDING, OFFBOARDING] {
            let root = tempfile::tempdir().unwrap();
            init_project_repository(root.path(), kind);
            let open = || async {
                if kind == ONBOARDING {
                    super::onboard(host, root.path(), None, None).await
                } else {
                    super::offboard(
                        host,
                        root.path(),
                        None,
                        &super::Disengagement::default(),
                        &super::OffboardOptions::default(),
                    )
                    .await
                }
            };
            // An unreadable board, then a board with nothing open and no
            // create door, each stop the command.
            assert_eq!(open().await, ExitCode::FAILURE);
            {
                let _empty = board(serde_json::json!([])).await;
                assert_eq!(open().await, ExitCode::FAILURE);
            }
            let row = serde_json::json!({
                "template_code": template_code(kind),
                "notation_id": "0199b9e4-14b7-7ad0-87a5-71ef24a46d41",
                "current_state": "awaiting_signature",
                "workflow_states": ["awaiting_signature"],
                "state_entered_at": {},
                "respondent_email": "client@example.com",
                "signature_request_id": null,
                "last_transition_at": null,
            });
            let _open = board(serde_json::json!([row])).await;
            assert_eq!(open().await, ExitCode::SUCCESS);
        }
    }

    #[tokio::test]
    async fn offboard_cancels_a_begin_notation_and_requires_a_filed_pdf() {
        use wiremock::matchers::{method, path};
        let project = uuid::Uuid::now_v7();
        let notation = uuid::Uuid::now_v7();
        let inventory = serde_json::json!([{"id": project, "code": "acme"}]);
        let (server, _login) = crate::projects::test_login::site(inventory).await;
        let host = server.uri();
        let row = serde_json::json!({
            "template_code": "offboarding__letter",
            "notation_id": notation,
            "current_state": "BEGIN",
            "workflow_states": ["BEGIN"],
            "state_entered_at": {},
            "respondent_email": "client@example.com",
            "signature_request_id": null,
            "last_transition_at": null,
        });
        wiremock::Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{project}/notation-inventory"
            )))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!([row])),
            )
            .mount(&server)
            .await;
        wiremock::Mock::given(method("POST"))
            .and(path(format!("/app/api/notations/{notation}/retirement")))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "notation_id": notation,
                    "state": "retired",
                })),
            )
            .expect(1)
            .mount(&server)
            .await;
        wiremock::Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project}/documents")))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), OFFBOARDING);
        let host = Some(host.as_str());
        assert_eq!(
            super::offboard(
                host,
                root.path(),
                None,
                &super::Disengagement::default(),
                &super::OffboardOptions {
                    filed: false,
                    cancel: true,
                },
            )
            .await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            super::offboard(
                host,
                root.path(),
                None,
                &super::Disengagement::default(),
                &super::OffboardOptions {
                    filed: true,
                    cancel: false,
                },
            )
            .await,
            ExitCode::FAILURE
        );
        server.verify().await;
    }

    #[tokio::test]
    async fn a_filed_offboarding_retires_only_a_begin_notation_before_closing() {
        use wiremock::matchers::{method, path};
        let project = uuid::Uuid::now_v7();
        let notation = uuid::Uuid::now_v7();
        let inventory = serde_json::json!([{"id": project, "code": "acme"}]);
        let (server, _login) = crate::projects::test_login::site(inventory).await;
        let host = server.uri();
        let host = Some(host.as_str());
        wiremock::Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project}/documents")))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                    "id": uuid::Uuid::now_v7(), "byte_size": 10, "sha256_hex": "00",
                    "filename": "offboarding.pdf", "kind": "offboarding", "visibility": "client",
                    "slug": "offboarding.pdf", "inserted_at": "2026-12-01T00:00:00Z",
                }])),
            )
            .mount(&server)
            .await;
        let board = |state: &str| {
            wiremock::Mock::given(method("GET"))
                .and(path(format!(
                    "/app/api/projects/{project}/notation-inventory"
                )))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                    serde_json::json!([{
                        "template_code": "offboarding__letter",
                        "notation_id": notation,
                        "current_state": state,
                        "workflow_states": [state],
                        "state_entered_at": {},
                        "respondent_email": "client@example.com",
                        "signature_request_id": null,
                        "last_transition_at": null,
                    }]),
                ))
                .mount_as_scoped(&server)
        };
        let retirement = wiremock::Mock::given(method("POST"))
            .and(path(format!("/app/api/notations/{notation}/retirement")))
            .respond_with(wiremock::ResponseTemplate::new(500))
            .expect(1)
            .mount_as_scoped(&server)
            .await;
        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), OFFBOARDING);
        let filed = super::OffboardOptions {
            filed: true,
            cancel: false,
        };
        let none = super::Disengagement::default();
        let offboard = || super::offboard(host, root.path(), None, &none, &filed);
        {
            // A BEGIN notation the site will not retire stops the close.
            let _begin = board("BEGIN").await;
            assert_eq!(offboard().await, ExitCode::FAILURE);
        }
        drop(retirement);
        // A signed notation is left alone; the close itself then fails
        // against a site with no close door.
        let _signed = board("completed").await;
        assert_eq!(offboard().await, ExitCode::FAILURE);
        // The disengagement flags belong to a Legal Plan matter only.
        let flags = super::Disengagement {
            status: true,
            ..super::Disengagement::default()
        };
        assert_eq!(
            super::offboard(
                host,
                root.path(),
                None,
                &flags,
                &super::OffboardOptions::default()
            )
            .await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn a_legal_plan_offboarding_reports_status_and_drafts_the_disengagement_letter() {
        use wiremock::matchers::{method, path};
        let project = uuid::Uuid::now_v7();
        let inventory = serde_json::json!([{"id": project, "code": "acme"}]);
        let (server, _login) = crate::projects::test_login::site(inventory).await;
        for (route, body) in [
            (
                "legal-plan-disengagement",
                serde_json::json!({"delivered": false, "missing": ["the sent letter"]}),
            ),
            (
                "legal-plan",
                serde_json::json!({"plan_case_number": "4900000-001"}),
            ),
        ] {
            wiremock::Mock::given(method("GET"))
                .and(path(format!("/app/api/projects/{project}/{route}")))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
        }
        let host = server.uri();
        let host = Some(host.as_str());
        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), OFFBOARDING);
        std::fs::write(
            root.path().join("navigator.yaml"),
            "project:\n  host: navigator.example.test\n  name: acme\n  client_dri: client@example.com\n  legal_plan: ARAG\n",
        )
        .unwrap();
        let options = &super::OffboardOptions::default();
        let dir = root.path();
        let offboard = |flags: super::Disengagement| async move {
            super::offboard(host, dir, None, &flags, options).await
        };
        let drafting = || super::Disengagement {
            outcome: Some("The citation was dismissed.".into()),
            no_obligations: true,
            ..super::Disengagement::default()
        };
        let status = super::Disengagement {
            status: true,
            ..super::Disengagement::default()
        };
        assert_eq!(offboard(status).await, ExitCode::SUCCESS);
        // An existing letter is edited, never drafted over.
        assert_eq!(offboard(drafting()).await, ExitCode::FAILURE);
        let template = template_path(root.path(), OFFBOARDING).unwrap();
        std::fs::remove_file(&template).unwrap();
        std::os::unix::fs::symlink(root.path().join("absent/letter.md"), &template).unwrap();
        assert_eq!(offboard(drafting()).await, ExitCode::FAILURE);
        assert!(!template.exists(), "the letter could not be written");
        std::fs::remove_file(&template).unwrap();
        assert_eq!(offboard(drafting()).await, ExitCode::SUCCESS);
        let letter = std::fs::read_to_string(&template).unwrap();
        assert!(letter.contains("CaseAssist number 4900000-001"), "{letter}");
        // An undelivered letter that is not yet on main cannot be opened.
        assert_eq!(
            offboard(super::Disengagement::default()).await,
            ExitCode::FAILURE
        );
        let status = || super::Disengagement {
            status: true,
            ..super::Disengagement::default()
        };
        write_template_stub(&template, OFFBOARDING).unwrap();
        assert_eq!(offboard(status()).await, ExitCode::SUCCESS);
        std::fs::remove_file(&template).unwrap();
        assert_eq!(offboard(status()).await, ExitCode::SUCCESS);
        // A signed letter that was never delivered cannot close the matter.
        let folder = root.path().join("blobs/offboarding");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("letter_signed.pdf.yaml"),
            format!(
                "kind: offboarding\nvisibility: internal\ndocusign_envelope_id: 0199b9e4-14b7-7ad0-87a5-71ef24a46d41\ncurrent_version:\n  version: 1\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n  asset_id: 00000000-0000-0000-0000-000000000001\n",
                "a".repeat(64)
            ),
        )
        .unwrap();
        assert_eq!(
            offboard(super::Disengagement::default()).await,
            ExitCode::FAILURE
        );
    }

    /// A letter on main opens one offboarding notation, and a letter already
    /// sent outside Navigator is filed with its delivery evidence.
    #[tokio::test]
    async fn an_offboarding_letter_is_opened_once_or_filed_as_sent() {
        use wiremock::matchers::{method, path};
        let project = uuid::Uuid::from_u128(1);
        let inventory = serde_json::json!([{"id": project, "code": "acme"}]);
        let (server, _login) = crate::projects::test_login::site(inventory).await;
        let routes = format!("/app/api/projects/{project}");
        let host = server.uri();
        let host = Some(host.as_str());
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        init_project_repository(dir, OFFBOARDING);
        wiremock::Mock::given(method("GET"))
            .and(path(format!("{routes}/notation-inventory")))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        wiremock::Mock::given(method("POST"))
            .and(path("/app/projects/acme/notations/new"))
            .respond_with(wiremock::ResponseTemplate::new(303).append_header(
                "location",
                format!("/app/lawyer/notations/{}/step", uuid::Uuid::from_u128(2)),
            ))
            .expect(1)
            .mount(&server)
            .await;
        let options = &super::OffboardOptions::default();
        let offboard = |flags: super::Disengagement| async move {
            super::offboard(host, dir, None, &flags, options).await
        };
        assert_eq!(
            offboard(super::Disengagement::default()).await,
            ExitCode::SUCCESS
        );

        let manifest = std::fs::read_to_string(dir.join("navigator.yaml")).unwrap();
        std::fs::write(
            dir.join("navigator.yaml"),
            format!("{manifest}  legal_plan: ARAG\n"),
        )
        .unwrap();
        let sent = format!("{routes}/legal-plan-disengagement");
        wiremock::Mock::given(method("POST"))
            .and(path(sent.clone()))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"delivered": true})),
            )
            .mount(&server)
            .await;
        let evidence = dir.join("sent.pdf");
        std::fs::write(&evidence, b"%PDF-1.4 synthetic").unwrap();
        let filed = || super::Disengagement {
            sent_letter: Some(evidence.clone()),
            delivery_evidence: Some(evidence.clone()),
            sent_message: Some("message-1".into()),
            delivered_on: chrono::NaiveDate::from_ymd_opt(2026, 12, 1),
            ..super::Disengagement::default()
        };
        assert_eq!(offboard(filed()).await, ExitCode::SUCCESS);
        let requests = server.received_requests().await.unwrap();
        let posted = requests
            .iter()
            .find(|request| request.url.path() == sent)
            .unwrap();
        let body: serde_json::Value = posted.body_json().unwrap();
        assert_eq!(body["sent_message_id"], "message-1");
        assert_eq!(body["delivered_on"], "2026-12-01");
        // Evidence without the letter is not enough to file.
        let partial = super::Disengagement {
            delivered_on: None,
            ..filed()
        };
        assert_eq!(offboard(partial).await, ExitCode::FAILURE);
    }

    /// LAW-559: a voided envelope, or a completed one marked superseded,
    /// frees the matter for a replacement onboarding notation.
    #[tokio::test]
    async fn onboarding_opens_a_replacement_after_confirmed_void_or_supersession() {
        use wiremock::matchers::{method, path};
        for (signature_state, superseded) in [("voided", false), ("completed", true)] {
            let project = uuid::Uuid::now_v7();
            let old = uuid::Uuid::now_v7();
            let replacement = uuid::Uuid::now_v7();
            let inventory = serde_json::json!([{"id": project, "code": "acme"}]);
            let (server, _login) = crate::projects::test_login::site(inventory).await;
            wiremock::Mock::given(method("GET"))
                .and(path(format!(
                    "/app/api/projects/{project}/notation-inventory"
                )))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                    serde_json::json!([{
                        "template_code": template_code(ONBOARDING),
                        "notation_id": old,
                        "current_state": "END",
                        "workflow_states": ["END"],
                        "state_entered_at": {},
                        "signature_state": signature_state,
                        "superseded": superseded,
                    }]),
                ))
                .mount(&server)
                .await;
            wiremock::Mock::given(method("POST"))
                .and(path("/app/projects/acme/notations/new"))
                .respond_with(wiremock::ResponseTemplate::new(303).append_header(
                    "location",
                    format!("/app/lawyer/notations/{replacement}/step"),
                ))
                .expect(1)
                .mount(&server)
                .await;
            let step = format!("/app/lawyer/notations/{replacement}/step");
            let complete = serde_json::json!({"state": "lawyer_review", "complete": true});
            let review = format!("/app/lawyer/notations/{replacement}/review");
            let reviewed = serde_json::json!({
                "state": "lawyer_review", "signature_request_id": null,
                "reviewer": null, "render": {"source_revision": "abc"}
            });
            for (verb, route, body) in [
                ("GET", &step, complete),
                ("POST", &step, serde_json::json!({})),
                ("GET", &review, reviewed),
            ] {
                crate::projects::test_login::answer(&server, verb, route, 200, body).await;
            }
            let root = tempfile::tempdir().unwrap();
            init_project_repository(root.path(), ONBOARDING);
            let saved = tempfile::tempdir().unwrap();
            let answers = saved.path().join("answers.yaml");
            std::fs::write(&answers, "state__venue: NV\n").unwrap();
            // Saved answers continue the replacement the same command opened.
            assert_eq!(
                super::onboard(Some(&server.uri()), root.path(), Some(&answers), None).await,
                ExitCode::SUCCESS,
                "{signature_state}"
            );
            let requests = server.received_requests().await.unwrap();
            assert!(requests.iter().any(|sent| sent.url.path() == step));
        }
    }

    #[test]
    fn a_checkout_without_project_coordinates_cannot_open_a_letter() {
        let root = tempfile::tempdir().unwrap();
        let coordinates = |manifest: &str| {
            std::fs::write(root.path().join("navigator.yaml"), manifest).unwrap();
            super::project_coordinates(root.path())
                .err()
                .map(|error| error.to_string())
        };
        assert!(super::project_coordinates(root.path()).is_err());
        assert_eq!(
            coordinates("host: navigator.example.test\n").as_deref(),
            Some("navigator.yaml has no Project code")
        );
        assert_eq!(
            coordinates("project:\n  host: navigator.example.test\n  name: acme\n").as_deref(),
            Some("navigator.yaml has no project.client_dri")
        );
    }

    #[test]
    fn signed_pointer_requires_both_signature_name_and_envelope_id() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("blobs/onboarding");
        std::fs::create_dir_all(&folder).unwrap();
        let pointer = |envelope: &str| {
            format!(
                "kind: onboarding\nvisibility: internal\ndocusign_envelope_id: {envelope}\ncurrent_version:\n  version: 1\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n  asset_id: 00000000-0000-0000-0000-000000000001\n",
                "a".repeat(64)
            )
        };
        std::fs::write(
            folder.join("retainer_signed.pdf.yaml"),
            pointer("0199b9e4-14b7-7ad0-87a5-71ef24a46d41"),
        )
        .unwrap();
        assert!(has_signed_pointer(root.path(), "onboarding").unwrap());

        std::fs::write(folder.join("retainer.pdf.yaml"), pointer("null")).unwrap();
        assert!(has_signed_pointer(root.path(), "onboarding").unwrap());

        std::fs::remove_file(folder.join("retainer_signed.pdf.yaml")).unwrap();
        assert!(!has_signed_pointer(root.path(), "onboarding").unwrap());
    }

    #[test]
    fn signed_pointer_ignores_other_extensions_and_malformed_yaml_fails_closed() {
        let root = tempfile::tempdir().unwrap();
        assert!(!has_signed_pointer(root.path(), ONBOARDING).unwrap());
        let folder = root.path().join("blobs/onboarding");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("retainer_signed.pdf.txt"), "not a pointer").unwrap();
        assert!(!has_signed_pointer(root.path(), ONBOARDING).unwrap());
        std::fs::write(folder.join("retainer_signed.pdf.yml"), "not: [valid").unwrap();
        assert!(has_signed_pointer(root.path(), ONBOARDING).is_err());
    }

    #[test]
    fn a_templates_alias_checkout_keeps_its_spelling() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("templates")).unwrap();
        assert_eq!(
            template_path(root.path(), ONBOARDING).unwrap(),
            root.path().join("templates/onboarding__letter.md")
        );
        assert_eq!(
            template_relative(root.path(), OFFBOARDING).unwrap(),
            "templates/offboarding__letter.md"
        );

        std::fs::create_dir(root.path().join("drafts")).unwrap();
        assert!(
            template_relative(root.path(), ONBOARDING)
                .unwrap_err()
                .to_string()
                .contains("both drafts/ and templates/"),
            "ambiguous Draft directories must refuse before scaffolding"
        );
    }

    #[test]
    fn published_drafts_are_staged_and_compared_under_drafts() {
        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), ONBOARDING);
        let tracked = git(root.path(), &["ls-files"]);
        assert!(String::from_utf8_lossy(&tracked.stdout).contains("drafts/onboarding__letter.md"));
        // LAW-372: the published Draft travels with the create request, so
        // the server opens this letter rather than the shared template.
        let published = require_template_matches_main(root.path(), ONBOARDING).unwrap();
        assert_eq!(
            published.source,
            std::fs::read_to_string(root.path().join("drafts/onboarding__letter.md")).unwrap()
        );
        let head = git(root.path(), &["rev-parse", "origin/main"]);
        assert_eq!(
            published.commit_sha,
            String::from_utf8_lossy(&head.stdout).trim()
        );
    }

    #[tokio::test]
    async fn an_unedited_stub_is_never_opened() {
        let root = tempfile::tempdir().unwrap();
        write_manifest(root.path());
        let (relative, stub) = scaffold_draft(ONBOARDING);
        assert_eq!(relative, "drafts/onboarding__letter.md");
        std::fs::create_dir_all(root.path().join("drafts")).unwrap();
        std::fs::write(root.path().join(&relative), &stub).unwrap();
        // No git checkout and no host: reaching either would fail, so success
        // proves the stub stopped the command first.
        run_open(root.path(), None, ONBOARDING, None, None)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join(relative)).unwrap(),
            stub
        );
    }

    #[test]
    fn template_path_is_under_project_root() {
        let root = Path::new("matter");
        assert_eq!(
            super::template_path(root, "onboarding").unwrap(),
            root.join("drafts/onboarding__letter.md")
        );
    }

    #[test]
    fn retyping_preserves_crlf_and_declines_a_letter_with_no_kind_line() {
        let original = "---\r\nkind: agreement\r\n---\r\nBody.\r\n";
        let retyped = super::retyped_kind(original, ONBOARDING).expect("kind line");
        assert!(retyped.contains("kind: onboarding"));
        assert!(retyped.contains("\r\n"));
        assert!(retyped.contains("Body."));
        let original = "---\r\ntitle: Letter\r\nkind: agreement\r\n---\r\nBody.\r\n";
        assert_eq!(
            super::retyped_kind(original, ONBOARDING).as_deref(),
            Some("---\r\ntitle: Letter\r\nkind: onboarding\r\n---\r\nBody.\r\n")
        );
        assert!(super::retyped_kind("---\ntitle: letter\n---\n", ONBOARDING).is_none());
        assert!(super::retyped_kind("no frontmatter", ONBOARDING).is_none());
    }

    #[test]
    #[allow(clippy::items_after_statements)]
    fn a_non_utf8_draft_name_and_an_unreadable_draft_directory_are_refused() {
        let root = tempfile::tempdir().expect("temp");
        let drafts = root.path().join("drafts");
        std::fs::create_dir(&drafts).expect("drafts");
        use std::os::unix::ffi::OsStringExt;
        let name = std::ffi::OsString::from_vec({
            let mut bytes = b"letter-".to_vec();
            bytes.push(0xff);
            bytes.extend_from_slice(b".md");
            bytes
        });
        // macOS filesystems report EILSEQ for names they cannot represent.
        const MACOS_EILSEQ: i32 = 92;
        let written = std::fs::write(
            drafts.join(&name),
            "---\nkind: offboarding\n---\nAuthored.\n",
        );
        let refused = written
            .as_ref()
            .err()
            .and_then(std::io::Error::raw_os_error);
        if !(cfg!(target_os = "macos") && refused == Some(MACOS_EILSEQ)) {
            written.expect("write non-UTF-8 fixture");
            let error = template_relative(root.path(), OFFBOARDING).unwrap_err();
            assert!(error.to_string().contains("non-UTF-8 filename"), "{error}");
            std::fs::remove_file(drafts.join(name)).expect("remove");
        }
        std::fs::set_permissions(&drafts, std::os::unix::fs::PermissionsExt::from_mode(0o0))
            .expect("hide");
        let error = template_relative(root.path(), OFFBOARDING).unwrap_err();
        assert!(format!("{error:#}").contains("read"), "{error:#}");
        std::fs::set_permissions(&drafts, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("restore");
    }

    #[test]
    fn git_text_includes_the_failed_command() {
        let root = tempfile::tempdir().expect("temp");
        let error = super::git_text(root.path(), &["rev-parse", "HEAD"]).unwrap_err();
        assert!(
            error.to_string().contains("git rev-parse HEAD failed"),
            "{error}"
        );
    }

    #[test]
    fn a_signed_pointer_directory_that_cannot_be_read_fails_closed() {
        let root = tempfile::tempdir().expect("temp");
        assert!(!super::has_signed_pointer(root.path(), ONBOARDING).expect("absent"));
        let folder = root.path().join("blobs").join(ONBOARDING);
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::create_dir(folder.join("retainer_signed.pdf.yaml")).expect("not a file");
        let error = super::has_signed_pointer(root.path(), ONBOARDING).unwrap_err();
        assert!(format!("{error:#}").contains("read"), "{error:#}");
    }

    #[test]
    fn checkout_draft_refuses_an_ambiguous_directory_and_an_unsafe_code() {
        let root = tempfile::tempdir().expect("temp");
        std::fs::write(
            root.path().join("navigator.yaml"),
            "project:\n  name: sample-matter\n  host: site.example.test\n",
        )
        .expect("manifest");
        assert!(checkout_draft(root.path(), "other-matter", "letter")
            .expect("other project")
            .is_none());
        std::fs::create_dir(root.path().join("drafts")).expect("drafts");
        std::fs::create_dir(root.path().join("templates")).expect("templates");
        let error = checkout_draft(root.path(), "sample-matter", "letter").unwrap_err();
        assert!(error
            .to_string()
            .contains("choose one Project Draft directory"));
        std::fs::remove_dir(root.path().join("templates")).expect("one directory");
        let error = checkout_draft(root.path(), "sample-matter", "bad code").unwrap_err();
        assert!(error.to_string().contains("expected a Draft code"));
        assert!(checkout_draft(root.path(), "sample-matter", "letter")
            .expect("missing file")
            .is_none());
    }

    #[test]
    fn writing_a_stub_creates_a_missing_parent_directory() {
        let root = tempfile::tempdir().expect("temp");
        let path = root.path().join("drafts/onboarding__letter.md");
        write_template_stub(&path, ONBOARDING).expect("stub");
        let contents = std::fs::read_to_string(&path).expect("read stub");
        assert!(super::is_unedited_stub(&contents));
        assert!(contents.contains("kind: onboarding"));
    }

    #[test]
    fn a_stub_is_not_written_where_its_directory_cannot_be_created() {
        let root = tempfile::tempdir().expect("temp");
        std::fs::write(root.path().join("drafts"), "occupied").expect("file");
        let path = root.path().join("drafts/onboarding__letter.md");
        let error = write_template_stub(&path, ONBOARDING).unwrap_err();
        assert!(error.to_string().starts_with("create "), "{error:#}");
        assert!(!path.exists());
    }

    #[test]
    fn a_letter_migrates_only_with_a_kind_onto_a_regular_file_destination() {
        let root = tempfile::tempdir().expect("temp");
        let drafts = root.path().join("drafts");
        std::fs::create_dir(&drafts).expect("drafts");
        let untyped = drafts.join("untyped.md");
        std::fs::write(&untyped, "---\ntitle: Letter\n---\nAuthored.\n").expect("untyped");
        let error = super::migrate_letter_file(root.path(), "drafts", &untyped).unwrap_err();
        assert!(
            error.to_string().contains("declares no `kind:`"),
            "{error:#}"
        );

        let legacy = drafts.join("engagement__letter.md");
        std::fs::write(&legacy, "---\nkind: agreement\n---\nAuthored.\n").expect("legacy");
        std::fs::create_dir(drafts.join("onboarding__letter.md")).expect("occupied");
        let error = super::migrate_letter_file(root.path(), "drafts", &legacy).unwrap_err();
        assert!(
            error.to_string().contains("must be a regular file"),
            "{error:#}"
        );
        assert!(legacy.is_file());
    }

    fn commit_signed_offboarding_pointer(root: &Path) {
        let folder = root.join("blobs/offboarding");
        std::fs::create_dir_all(&folder).expect("pointer folder");
        let pointer = format!(
            "kind: offboarding\nvisibility: internal\ndocusign_envelope_id: 0199b9e4-14b7-7ad0-87a5-71ef24a46d41\ncurrent_version:\n  version: 1\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n  asset_id: 00000000-0000-0000-0000-000000000001\n",
            "a".repeat(64)
        );
        std::fs::write(folder.join("letter_signed.pdf.yaml"), pointer).expect("pointer");
        git_ok(root, &["add", "blobs"]);
        git_ok(root, &["commit", "--quiet", "-m", "File the signed letter"]);
        git_ok(root, &["push", "--quiet", "origin", "main"]);
    }

    /// A signed, published offboarding letter reaches the close, and a close
    /// that cannot read the live Project fails the offboarding without
    /// touching the checkout.
    #[tokio::test]
    async fn a_signed_offboarding_fails_when_the_project_cannot_be_closed() {
        let root = tempfile::tempdir().expect("temp");
        init_project_repository(root.path(), OFFBOARDING);
        commit_signed_offboarding_pointer(root.path());
        let _login = crate::projects::test_login::signed_in("http://127.0.0.1:9").await;
        let head = git(root.path(), &["rev-parse", "HEAD"]).stdout;
        assert_eq!(
            run_offboard(
                root.path(),
                None,
                None,
                &super::Disengagement::default(),
                &super::OffboardOptions::default(),
            )
            .await,
            ExitCode::FAILURE
        );
        assert_eq!(git(root.path(), &["rev-parse", "HEAD"]).stdout, head);
        assert!(git(root.path(), &["status", "--porcelain"])
            .stdout
            .is_empty());
    }

    /// A filed offboarding PDF retires the notation still at BEGIN before the
    /// close is attempted.
    #[tokio::test]
    async fn a_filed_offboarding_retires_its_begin_notation_then_attempts_the_close() {
        use wiremock::matchers::{method, path};
        let project = uuid::Uuid::now_v7();
        let notation = uuid::Uuid::now_v7();
        let inventory = serde_json::json!([{"id": project, "code": "acme"}]);
        let (server, _login) = crate::projects::test_login::site(inventory).await;
        let answer = crate::projects::test_login::answer;
        answer(
            &server,
            "GET",
            &format!("/app/api/projects/{project}/documents"),
            200,
            serde_json::json!([{
                "id": uuid::Uuid::now_v7(), "byte_size": 10, "sha256_hex": "00",
                "filename": "offboarding.pdf", "kind": "offboarding", "visibility": "client",
                "slug": "offboarding.pdf", "inserted_at": "2026-12-01T00:00:00Z",
            }]),
        )
        .await;
        answer(
            &server,
            "GET",
            &format!("/app/api/projects/{project}/notation-inventory"),
            200,
            serde_json::json!([{
                "template_code": "offboarding__letter", "notation_id": notation,
                "current_state": "BEGIN", "workflow_states": ["BEGIN"],
                "state_entered_at": {}, "respondent_email": "client@example.com",
                "signature_request_id": null, "last_transition_at": null,
            }]),
        )
        .await;
        wiremock::Mock::given(method("POST"))
            .and(path(format!("/app/api/notations/{notation}/retirement")))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "notation_id": notation,
                    "state": "retired",
                })),
            )
            .expect(1)
            .mount(&server)
            .await;
        let root = tempfile::tempdir().expect("temp");
        init_project_repository(root.path(), OFFBOARDING);
        let host = server.uri();
        let filed = super::OffboardOptions {
            filed: true,
            cancel: false,
        };
        let none = super::Disengagement::default();
        // The site has no Project read for the close, which stops it there.
        assert_eq!(
            super::offboard(Some(&host), root.path(), None, &none, &filed).await,
            ExitCode::FAILURE
        );
        server.verify().await;
    }

    /// Each letter path that is not a readable file is named by the step that
    /// needed it.
    #[test]
    fn a_letter_that_cannot_be_read_or_written_is_named() {
        let root = tempfile::tempdir().expect("project");
        let drafts = root.path().join("drafts");
        std::fs::create_dir_all(drafts.join("notes")).expect("drafts");
        std::fs::write(drafts.join("notes.txt"), "not Markdown\n").expect("notes");
        let folder = drafts.join("notes");
        let said = |error: anyhow::Error| error.to_string();
        let written = write_template_stub(&folder, OFFBOARDING).unwrap_err();
        assert_eq!(said(written), format!("write {}", folder.display()));
        let missing = drafts.join("absent.md");
        let read = super::migrate_letter_file(root.path(), "drafts", &missing).unwrap_err();
        assert_eq!(said(read), format!("read {}", missing.display()));
        assert!(super::migration_candidates(root.path(), "drafts")
            .expect("none")
            .is_empty());

        let source = drafts.join("engagement.md");
        std::fs::write(&source, legacy_letter()).expect("legacy letter");
        let target = drafts.join("onboarding__letter.md");
        std::fs::write(&target, b"\xff").expect("unreadable letter");
        let read = super::migrate_letter_file(root.path(), "drafts", &source).unwrap_err();
        assert_eq!(said(read), format!("read {}", target.display()));
        let read = template_relative(root.path(), OFFBOARDING).unwrap_err();
        assert_eq!(said(read), format!("read {}", target.display()));

        let archive = super::ensure_archive_ready(root.path()).unwrap_err();
        assert!(said(archive).starts_with("could not read git status in "));
    }

    /// A published Draft the checkout deleted or that is not text cannot be
    /// opened, and a checkout with no Draft directory publishes none.
    #[test]
    fn an_unreadable_or_absent_published_draft_is_not_opened() {
        let root = tempfile::tempdir().expect("project");
        write_manifest(root.path());
        let project = super::project_coordinates(root.path())
            .expect("coordinates")
            .code;
        assert!(super::checkout_draft(root.path(), &project, "letter")
            .expect("none")
            .is_none());
        init_project_repository(root.path(), OFFBOARDING);
        let relative = template_relative(root.path(), OFFBOARDING).expect("template");
        std::fs::remove_file(root.path().join(&relative)).expect("remove");
        let error = super::published_draft(root.path(), &relative).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("read local Project Draft {relative}")
        );
        std::fs::write(root.path().join(&relative), b"\xff").expect("binary");
        git_ok(root.path(), &["add", "-A"]);
        git_ok(
            root.path(),
            &["-c", "commit.gpgsign=false", "commit", "-q", "-m", "binary"],
        );
        git_ok(root.path(), &["push", "-q", "origin", "HEAD:main"]);
        let error = super::published_draft(root.path(), &relative).unwrap_err();
        assert!(error.to_string().ends_with("is not UTF-8"), "{error:#}");
    }

    /// `--answers-from` fills the notation that is already open, and a cancel
    /// needs one the site will retire.
    #[tokio::test]
    async fn an_open_onboarding_takes_new_answers_and_a_cancel_needs_a_notation() {
        use crate::projects::test_login::{answer, site};
        use wiremock::matchers::{method, path};
        let project = uuid::Uuid::from_u128(1);
        let notation = uuid::Uuid::from_u128(2);
        let (server, _login) = site(serde_json::json!([{"id": project, "code": "acme"}])).await;
        let host = server.uri();
        let host = Some(host.as_str());
        let board = |rows: serde_json::Value| {
            wiremock::Mock::given(method("GET"))
                .and(path(format!(
                    "/app/api/projects/{project}/notation-inventory"
                )))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(rows))
                .mount_as_scoped(&server)
        };
        let row = |kind: &str| {
            serde_json::json!([{
                "template_code": template_code(kind), "notation_id": notation,
                "current_state": "BEGIN", "workflow_states": ["BEGIN"], "state_entered_at": {},
                "respondent_email": "client@example.com", "signature_request_id": null,
                "last_transition_at": null,
            }])
        };
        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), ONBOARDING);
        let answers = root.path().join(".git/answers.yaml");
        std::fs::write(&answers, "client_name: Sample Contact\n").unwrap();
        {
            let _open = board(row(ONBOARDING)).await;
            // The site has no answer route yet, so nothing is reported filled.
            assert_eq!(
                super::onboard(host, root.path(), Some(&answers), None).await,
                ExitCode::FAILURE
            );
            let requests = server.received_requests().await.unwrap();
            let asked = notation.to_string();
            assert!(requests
                .iter()
                .any(|request| request.url.path().contains(&asked)));
            assert!(!requests
                .iter()
                .any(|request| request.url.path().ends_with("/notations/new")));
        }

        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), OFFBOARDING);
        let none = super::Disengagement::default();
        let cancel = super::OffboardOptions {
            filed: false,
            cancel: true,
        };
        let offboard = || super::offboard(host, root.path(), None, &none, &cancel);
        {
            let _empty = board(serde_json::json!([])).await;
            assert_eq!(offboard().await, ExitCode::FAILURE);
            super::retire_begin_notation(host, "acme", template_code(OFFBOARDING))
                .await
                .unwrap();
        }
        let retirement = format!("/app/api/notations/{notation}/retirement");
        answer(&server, "POST", &retirement, 409, serde_json::json!({})).await;
        let _begin = board(row(OFFBOARDING)).await;
        assert_eq!(offboard().await, ExitCode::FAILURE);
        let requests = server.received_requests().await.unwrap();
        let retired = |request: &&wiremock::Request| request.url.path() == retirement;
        assert_eq!(requests.iter().filter(retired).count(), 1);
    }

    #[test]
    fn a_draft_code_is_its_utf8_filename_stem() {
        use std::os::unix::ffi::OsStrExt as _;
        let code = super::draft_code(Path::new("drafts/onboarding__letter.md")).unwrap();
        assert_eq!(code, "onboarding__letter");
        for unnamed in [
            Path::new("/"),
            Path::new(std::ffi::OsStr::from_bytes(b"\xff.md")),
        ] {
            let error = super::draft_code(unnamed).unwrap_err().to_string();
            assert!(error.contains("no UTF-8 filename stem"), "{error}");
        }
    }

    /// A Git command that cannot start is named with the repository it was for,
    /// and an unreachable remote names the Draft it would have refreshed.
    #[test]
    fn a_git_command_that_cannot_run_is_named() {
        let root = tempfile::tempdir().unwrap();
        init_project_repository(root.path(), ONBOARDING);
        {
            let _broken = crate::projects::test_git::break_command(&["status"]);
            let error = super::git_text(root.path(), &["status", "--short"]).unwrap_err();
            assert!(error.to_string().starts_with("run git "), "{error:#}");
            assert!(super::git_text(root.path(), &["rev-parse", "HEAD"]).is_ok());
        }
        let gone = root.path().join("gone.git");
        git_ok(
            root.path(),
            &["remote", "set-url", "origin", gone.to_str().unwrap()],
        );
        let error = super::published_draft(root.path(), "drafts/onboarding__letter.md")
            .map(|_| ())
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("refresh published Project Draft from origin/main"),
            "{error:#}"
        );
    }

    /// A signed-letter folder the process may not list stops the command.
    #[test]
    fn an_unlistable_signed_letter_folder_is_named() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("blobs/onboarding");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
        let listed = super::has_signed_pointer(root.path(), ONBOARDING);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        let error = listed.unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with(&format!("read {}", folder.display())),
            "{error:#}"
        );
    }
}
