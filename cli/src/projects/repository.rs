//! One Project, one repository: layout and gate validation.
//!
//! A Project's repository is named for its Project code and holds its Drafts
//! under `drafts/` (`templates/` is the alias spelling, one per repository),
//! its document pointers, its seeds, and the `navigator.yaml` whose `pages:`
//! declare the matter pages Navigator renders on the matter show page. It
//! commits source only: nothing in it is built, and no Portal bundle is
//! published from it.
//!
//! ```text
//! <organization>/<project-code>
//! ├── .forgejo/workflows/gate.yml
//! ├── .forgejo/workflows/cd.yml
//! ├── .agents/skills/    # kept identical to Navigator's own canonical copies
//! ├── drafts/            # *.md Drafts; templates/ is the alias spelling
//! ├── blobs/             # *.yaml Blobs only, one per document; bytes stay in the store
//! ├── documents/         # Git-ignored; the bytes each Blob names, staged or pulled down
//! ├── seeds/             # lookup_fields / records YAML for `navigator site import`
//! ├── .gitignore         # ignores root documents/, notes/, and mail/, the local working folders
//! ├── AGENTS.md
//! ├── README.md
//! └── navigator.yaml     # the Project this repository declares
//! ```
//!
//! # Where the Project code comes from
//!
//! [`validate`] uses the repository name, and CI has that name as
//! `github.event.repository.name`.
//!
//! A repository also declares its release and Project coordinates in a root
//! manifest — `navigator.yaml`, with `version:` and a nested `project:` map —
//! and the gate checks the pinned `uses:` ref against it. The reusable
//! workflows themselves read `project`/`host` from that same manifest, so a
//! caller passes neither: the gate rejects any `with:` block on the `ci`,
//! `gate`, and `publish` jobs, closing off the duplicate coming back.
//!
//! [`validate`] runs inside one repository's own CI with no access to the live
//! row, so it cannot tell a repository whose manifest is wrong from one whose
//! name is; `navigator project drift` (`super::drift`) is where that
//! disagreement is reported, against the live rows it needs to judge it.
//!
//! One filename, one key: the earlier `.yml` spelling and its `name:` key are
//! retired.
//! `model::sample_project::MANIFEST_FILE` names the same file for the same
//! reason a locally staged sample reads it — a Project repository's manifest
//! and a staged sample's manifest are the same file, not two schemas that
//! happen to overlap.
//!
//! # Exemptions live here, not per repository
//!
//! [`ALLOWED_ROOTS`] is a closed list, and that is the gate rather than an
//! inconvenience: a Project repository holds client-adjacent source, so
//! "anything unenumerated is refused" is what keeps generated documents,
//! exports, and credentials out of one. A legitimate new root is admitted
//! here — reviewed once, for every repository — never by a per-repository
//! exemption file, which would make the gate advisory and let a repository
//! quietly exempt the thing the gate exists to catch.
//!
//! # The scaffold writes source only
//!
//! It writes the repository shell, the onboarding letter's stub Draft under
//! `drafts/`, and the root `.gitignore` that keeps `notes/` out of Git.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::Context;

/// The alias spelling of [`DRAFT_DIRECTORY`]; the gate warns until it is renamed.
const TEMPLATE_DIRECTORY: &str = "templates";
/// The Drafts Navigator imports as Templates. The canonical spelling.
const DRAFT_DIRECTORY: &str = "drafts";
/// The git-ignored working folder for Communication bodies; see [`ROOT_GITIGNORE`].
const NOTES_DIRECTORY: &str = "notes";
/// The git-ignored working folder for email bodies, drafts, and sent copies;
/// see [`ROOT_GITIGNORE`].
const MAIL_DIRECTORY: &str = "mail";
/// The root `.gitignore` the scaffold writes. `/notes/` holds call notes and
/// memos fed to `navigator project communication create --body-file`; the
/// Communication is the record and its body lives in the store, never in Git.
/// A Notation is a database record, so there is no `notations/` folder.
/// `documents/` holds the bytes each `blobs/` pointer names, staged for
/// `navigator project sync` or pulled down by it; ignoring the whole folder
/// is what keeps a legal document's bytes out of Git.
///
/// It also keeps out the per-machine files every checkout grows:
/// harness-local settings and worktrees, and macOS folder metadata. Each would
/// otherwise be a stageable file the gate refuses. And it is the backstop for
/// "no legal file ever enters a Project repository" (LAW-181): a PDF or Word
/// file saved outside `documents/`, and a `*.local` handoff note.
///
/// `Y024` reports a present root `.gitignore` that lacks any of these lines
/// and never rewrites it; `navigator project repository sync-skills` restores
/// them ([`repair_root_gitignore`]).
///
/// The canonical bytes live in `project-scaffold` so this CLI's scaffold and
/// the server-side repository seeding write the same bytes.
pub use project_scaffold::ROOT_GITIGNORE;
/// The [`ROOT_GITIGNORE`] lines whose absence is an error rather than drift:
/// without them private matter records or document bytes can be committed
/// (LAW-181).
const ROOT_GITIGNORE_PROTECTIONS: &[&str] = &[
    "/documents/",
    "/notes/",
    "/mail/",
    "*.pdf",
    "*.docx",
    "*.local",
];
/// The Git-ignored document bytes; see [`crate::document_sync::DOCUMENT_DIRECTORY`].
const DOCUMENT_DIRECTORY: &str = crate::document_sync::DOCUMENT_DIRECTORY;
/// The committed Blobs; see [`crate::document_sync::POINTER_DIRECTORY`].
const POINTER_DIRECTORY: &str = crate::document_sync::POINTER_DIRECTORY;
/// The legacy Portal's Vite workspace.
const PORTAL_DIRECTORY: &str = "portal";
/// Application workspaces, each declared by `apps/<app>/package.json`.
const APPLICATIONS_DIRECTORY: &str = "apps";
/// The manifest a Project repository declares its Project in.
///
/// `pub` rather than private because [`super::drift`] and
/// [`crate::github_setup`] each read the same file and must not spell it a
/// second time: two constants for one filename is a rename waiting to leave
/// one of them stale. The same filename
/// `model::sample_project::MANIFEST_FILE` names, a Project repository's
/// manifest and a staged sample bundle's manifest are the same file, read by
/// different tools, not two schemas that happen to overlap.
/// The Project manifest's canonical bytes live in `project-scaffold` so this
/// CLI's scaffold and the server-side repository seeding agree on the file.
pub use project_scaffold::PROJECT_MANIFEST;
/// Seed-shaped YAML documents for `navigator site import`, one file per model.
const SEED_DIRECTORY: &str = "seeds";
/// GitHub's repository directory, which a Project repository does not carry.
const GITHUB_DIRECTORY: &str = ".github";
const ALLOWED_ROOTS: &[&str] = &[
    // Forgejo Actions workflows; see [`FORGEJO_GATE_WORKFLOW`].
    ".forgejo",
    ".gitignore",
    ".gitattributes",
    "AGENTS.md",
    "README.md",
    // A Vite application at the repository root (no `apps/` grouping) is named
    // `portal`. These are the files that shape requires at the root.
    "package.json",
    "vite.config.ts",
    "vite.config.js",
    "index.html",
    "pnpm-lock.yaml",
    "package-lock.json",
    "yarn.lock",
    "bun.lockb",
    "tsconfig.json",
    "tsconfig.node.json",
    "tsconfig.app.json",
    ".oxlintrc.json",
    "public",
    "src",
    APPLICATIONS_DIRECTORY,
    "fixtures",
    POINTER_DIRECTORY,
    DOCUMENT_DIRECTORY,
    // The manifest a Project repository declares its Project code in.
    //
    // One entry, not two: `PROJECT_MANIFEST` and `model::sample_project::MANIFEST_FILE`
    // name the same file. The retired `.yml` spelling is not admitted; see
    // `cli/tests/navigator_manifest_retired.rs`.
    PROJECT_MANIFEST,
    PORTAL_DIRECTORY,
    // A seed document names real people and real entities described by this
    // Project's matter — the input to a production write through `navigator
    // site import`, not test scaffolding. That is the one distinction `fixtures/`
    // cannot carry, which is why seed documents get their own root rather
    // than filing under it: one file per model, using the standard
    // `lookup_fields` / `records` shape, and nothing generated.
    SEED_DIRECTORY,
    // Trademark Applications, one YAML file per mark, checked offline by
    // `navigator project trademark check`.
    model::trademark::DIRECTORY,
    TEMPLATE_DIRECTORY,
    DRAFT_DIRECTORY,
    // Unfinished source outside the published blueprint directories.
    "draft-only",
    "tests",
    // Navigator's own agent skills, synced in by `sync_skills` from this
    // binary's compiled-in copies (see [`SYNCED_SKILLS`]). Refusing it would
    // make the layout unsatisfiable for the thing ENG-383 exists to let a
    // Project repository carry: a Project's portal is client-facing legal
    // copy, and the skills synced here are the review councils that critique
    // exactly that. One catalog root, matching Navigator's own: a
    // harness-specific mirror beside it is what this repository retired.
    ".agents",
    // Only the exact `.claude/settings.json` permission file is allowed;
    // `retired_mirror` rejects all other `.claude/` content.
    ".claude",
];
/// The harness-specific agent-instruction mirrors this layout retired, paired
/// with what to do about one that comes back.
///
/// `AGENTS.md` is the contract and `.agents/skills/` the catalog: one file and
/// one directory, read directly by whichever harness is pointed at the tree. A
/// `CLAUDE.md`, a `.claude/`, or a `.codex/` beside them is the same
/// instructions under a name only one harness reads, and keeping two copies in
/// sync is the job nobody does — the mirrored-symlink arrangement Navigator
/// itself retired failed silently, checking out on a clone without symlink
/// support as a nine-byte `CLAUDE.md` whose *contents* were the string
/// `AGENTS.md`.
///
/// Named here rather than left to [`ALLOWED_ROOTS`] because that list reads
/// only a path's first component and says nothing about what to do: a root
/// `CLAUDE.md` or `.claude/` would be refused as an anonymous unenumerated
/// root, and an `apps/portal/CLAUDE.md` sits under an allowed root. Matched
/// on any path component, like [`FORBIDDEN_COMPONENTS`], so an
/// `apps/portal/CLAUDE.md` does not walk around a root-only rule — and over
/// the same git-visible files every other layout rule reads, so a developer's
/// own untracked, ignored `.claude/` — harness-local state, and where a
/// worktree checkout lives — is not this gate's business.
const RETIRED_AGENT_MIRRORS: &[(&str, &str)] = &[
    (
        "CLAUDE.md",
        "`CLAUDE.md` is a retired agent-instruction mirror; `AGENTS.md` is the \
         whole contract for this repository, so delete it rather than keep a \
         second copy in sync",
    ),
    (
        ".claude",
        "`.claude/` is a retired agent-instruction mirror; `.agents/skills/` \
         is the whole catalog, so delete it",
    ),
    (
        ".codex",
        "`.codex/` is a retired agent-instruction mirror; `.agents/skills/` is \
         the whole catalog, so delete it",
    ),
];
/// Claude Code's shared project permissions file is the narrow exception to
/// the retired `.claude/` instruction mirror. It supplies actual tool denial;
/// `AGENTS.md` remains the portable contract.
const CLAUDE_SETTINGS: &str = ".claude/settings.json";
const CLAUDE_SETTINGS_CONTENTS: &str = include_str!("claude_settings.json");
const FORBIDDEN_COMPONENTS: &[&str] = &[
    "answers",
    "build",
    "client_uploads",
    "dependencies",
    "dist",
    "generated",
    "node_modules",
    "output",
    "secrets",
    "target",
    "uploads",
    "vendor",
];
const FORBIDDEN_CREDENTIAL_EXTENSIONS: &[&str] = &["env", "key", "pem", "p12", "pfx"];
const FORBIDDEN_DOCUMENT_EXTENSIONS: &[&str] = &["doc", "docx", "odt", "pdf"];

/// The Project Agent Skills emitted by both the CLI and server scaffold.
pub use project_scaffold::SYNCED_SKILLS;

#[derive(Debug)]
struct Finding {
    path: PathBuf,
    message: String,
}

impl Finding {
    fn at(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

/// Whether `dir` is a Project repository: it carries [`PROJECT_MANIFEST`] and
/// that manifest declares a `project`.
///
/// This is the one admission check every write into a repository's agent
/// contract owes before it touches disk — `cli/src/commands.rs` applies the same
/// check before both `project gate`'s Project-repository layout pass and its
/// own document-pointer pass, so a tree with no `navigator.yaml` is read as
/// ordinary source, never as a Project repository missing its manifest.
#[must_use]
pub fn is_project_repository(dir: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(dir.join(PROJECT_MANIFEST)) else {
        return false;
    };
    serde_yaml::from_str::<serde_yaml::Value>(&raw)
        .ok()
        .and_then(|value| value.get("project").cloned())
        .is_some()
}

/// What [`validate_gate`] found, so a caller composing it with another pass
/// (LAW-86) can report one combined, accurate verdict instead of treating
/// this pass's own "0 error(s)" summary as though it spoke for the whole
/// `navigator project gate` run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutOutcome {
    pub errors: usize,
    pub warnings: usize,
}

/// Validate one Project's repository.
///
/// Templates are intentionally passed to the rule engine under bare filenames:
/// they are Project blueprints, not members of Navigator's shared
/// `templates/notations/neon_law` / `templates/notations/forms` catalog. This mirrors
/// `model::template_source::persist_from_repo` exactly.
///
/// Templates and applications are independently optional, and a repository
/// carrying neither is reported distinctly rather than failed. A Project may
/// legitimately have opened before either half exists.
/// Commit-state rules read the files Git would carry, not the files on disk:
/// the gate judges what a pull request proposes, and an untracked scratch file
/// is not part of that.
#[must_use]
pub fn validate_gate(root: &Path, repository: Option<&str>, write_fixes: bool) -> LayoutOutcome {
    validate_gate_with_base(root, repository, write_fixes, None)
}

pub(crate) fn validate_gate_for_review(
    root: &Path,
    write_fixes: bool,
    all_client_visibility: bool,
) -> LayoutOutcome {
    let base = if all_client_visibility {
        None
    } else {
        client_visibility_base(root)
    };
    validate_gate_with_base(root, None, write_fixes, base.as_deref())
}

fn validate_gate_with_base(
    root: &Path,
    repository: Option<&str>,
    write_fixes: bool,
    client_visibility_base: Option<&str>,
) -> LayoutOutcome {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if !root.is_dir() {
        eprintln!(
            "navigator: Project repository root is not a directory: {}",
            root.display()
        );
        return LayoutOutcome {
            errors: 1,
            warnings: 0,
        };
    }

    // The repository name is the Project code, and that is the value this
    // validator speaks about: a checkout named something a Project code could
    // never be is a checkout it cannot judge.
    //
    // The manifest also declares a code, so the two *can* disagree — see
    // `super::drift`, which reports it. This validator deliberately does not
    // resolve that disagreement. It runs inside one repository's own CI with no
    // access to the live row, and the rule is that the row wins and the
    // repository is corrected; a gate that picked a winner without seeing the
    // row would be guessing, and would fail a repository mid-correction.
    let code = repository_name(root, repository);
    if !model::projects::is_valid_code(&code) {
        errors.push(Finding::at(
            root,
            format!(
                "repository name `{code}` is not a valid Navigator Project code; \
                 the repository name *is* the code"
            ),
        ));
    }

    // The legacy-layout move runs first, so the layout walk below judges the
    // checkout the move leaves rather than the one it found.
    validate_documents_gitignore(root, write_fixes, &mut errors, &mut warnings);
    let manifest_valid = validate_layout(root, &mut errors, &mut warnings);
    validate_tracked_files(root, write_fixes, &mut errors, &mut warnings);
    validate_client_visibility(root, client_visibility_base, &mut warnings);
    validate_firm_role_prose(root, write_fixes, &mut warnings);
    validate_skills(root, &mut errors);
    validate_documented_cli(root, &mut errors);
    let blueprints = blueprint_selection(root, &mut errors, &mut warnings);
    let templates = match blueprints {
        rules::project_blueprints::BlueprintSelection::Selected(directory) if manifest_valid => {
            validate_templates(
                root,
                directory,
                executed_onboarding(root).as_deref(),
                write_fixes,
                &mut errors,
                &mut warnings,
            )
        }
        _ => 0,
    };
    if blueprints == rules::project_blueprints::BlueprintSelection::Absent {
        println!("note: {code} carries no `{DRAFT_DIRECTORY}/` yet");
    }

    for warning in &warnings {
        println!("{}: warning: {}", warning.path.display(), warning.message);
    }
    for error in &errors {
        eprintln!("{}: error: {}", error.path.display(), error.message);
    }
    println!(
        "Validated Project repository `{code}`: {templates} template(s), {} error(s), {} warning(s)",
        errors.len(),
        warnings.len()
    );

    LayoutOutcome {
        errors: errors.len(),
        warnings: warnings.len(),
    }
}

/// The Draft directory a command writes into: `drafts/`, or the
/// `templates/` alias when only that spelling is present. An ambiguous tree
/// gets the canonical spelling, and the gate refuses it.
#[must_use]
pub fn draft_directory(root: &Path) -> &'static str {
    use rules::project_blueprints::{BlueprintDirectory, BlueprintSelection};
    match blueprint_directory(root) {
        BlueprintSelection::Selected(directory) => directory.as_str(),
        BlueprintSelection::Absent | BlueprintSelection::Ambiguous => {
            BlueprintDirectory::Drafts.as_str()
        }
    }
}

pub(super) fn blueprint_directory(root: &Path) -> rules::project_blueprints::BlueprintSelection {
    rules::project_blueprints::select(
        root.join(TEMPLATE_DIRECTORY).is_dir(),
        root.join(DRAFT_DIRECTORY).is_dir(),
    )
}

/// Choose the Draft directory. `drafts/` is canonical and passes silently;
/// the `templates/` alias is accepted with a rename warning until the fleet
/// has moved; both together are refused, because every reader must resolve
/// one directory.
fn blueprint_selection(
    root: &Path,
    errors: &mut Vec<Finding>,
    warnings: &mut Vec<Finding>,
) -> rules::project_blueprints::BlueprintSelection {
    use rules::project_blueprints::{BlueprintDirectory, BlueprintSelection};
    let selection = blueprint_directory(root);
    match selection {
        BlueprintSelection::Ambiguous => errors.push(Finding::at(
            root,
            format!(
                "choose one Project blueprint directory: `{DRAFT_DIRECTORY}/` or `{TEMPLATE_DIRECTORY}/`; both are present"
            ),
        )),
        BlueprintSelection::Selected(BlueprintDirectory::Templates) => warnings.push(Finding::at(
            root.join(TEMPLATE_DIRECTORY),
            format!(
                "`{TEMPLATE_DIRECTORY}/` is the alias spelling of `{DRAFT_DIRECTORY}/`; rename it with \
                 `git mv {TEMPLATE_DIRECTORY} {DRAFT_DIRECTORY}`"
            ),
        )),
        BlueprintSelection::Selected(BlueprintDirectory::Drafts) | BlueprintSelection::Absent => {}
    }
    selection
}

fn validate_documented_cli(root: &Path, errors: &mut Vec<Finding>) {
    let tree = crate::navigator_command();
    for path in super::cli_docs::markdown_paths(root) {
        let Ok(markdown) = fs::read_to_string(&path) else {
            continue;
        };
        for finding in super::cli_docs::unresolved_invocations(&markdown, &tree) {
            errors.push(Finding::at(
                path.clone(),
                format!(
                    "line {}: documented `{}` does not resolve; `{}` is not a subcommand of this navigator",
                    finding.line, finding.command, finding.verb
                ),
            ));
        }
    }
}

fn repository_name(root: &Path, explicit: Option<&str>) -> String {
    if let Some(name) = explicit.map(str::trim).filter(|name| !name.is_empty()) {
        return name.rsplit('/').next().unwrap_or(name).to_string();
    }
    if let Ok(repository) = std::env::var("GITHUB_REPOSITORY") {
        if let Some(name) = repository
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
        {
            return name.to_string();
        }
    }
    if let Ok(contents) = fs::read_to_string(root.join(PROJECT_MANIFEST)) {
        if let Ok(manifest) = super::manifest::parse(&contents) {
            if let Some(code) = manifest
                .project
                .as_deref()
                .map(str::trim)
                .filter(|code| !code.is_empty())
            {
                return code.to_string();
            }
        }
    }
    root.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("<unknown>")
        .to_string()
}

/// Return the files Git considers tracked or stageable, applying every ignore
/// file in the checkout. Git's index is deliberately included even when an
/// ignore rule now matches a tracked path, so a tracked file cannot hide from
/// the source-only layout checks.
fn git_tracked_and_stageable_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()
        .map_err(|error| {
            io::Error::new(error.kind(), format!("could not run git ls-files: {error}"))
        })?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if detail.to_ascii_lowercase().contains("not a git repository") {
            "not a Git repository".to_string()
        } else if detail.is_empty() {
            "git ls-files exited unsuccessfully".to_string()
        } else {
            detail
        };
        return Err(io::Error::other(detail));
    }

    let mut files = Vec::new();
    for path in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        let relative = std::str::from_utf8(path).map_err(|error| {
            io::Error::other(format!("git ls-files returned a non-UTF-8 path: {error}"))
        })?;
        let path = root.join(relative);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_file() => files.push(path),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(files)
}

fn layout_entries(root: &Path, errors: &mut Vec<Finding>) -> Option<Vec<PathBuf>> {
    match git_tracked_and_stageable_files(root) {
        Ok(files) => Some(files),
        Err(error) => {
            errors.push(Finding::at(
                root,
                format!("could not enumerate git-tracked and stageable files: {error}"),
            ));
            None
        }
    }
}

/// Report one path that sits under a [`RETIRED_AGENT_MIRRORS`] entry, and say
/// whether it did.
///
/// Matched at any depth, like [`FORBIDDEN_COMPONENTS`]: an
/// `apps/portal/CLAUDE.md` is the same mirror as a root one, and a rule that
/// only reads the root is one an application directory walks around.
///
/// `seen` carries the mirrors already reported, so the finding is one per
/// mirror, anchored at the mirror itself: a `.claude/skills/` holds a file per
/// skill, and a directory that should not exist is one thing to delete, not
/// nine. A `true` return also suppresses the generic unenumerated-root
/// finding, which would otherwise say something vaguer about the same file.
fn retired_mirror(
    root: &Path,
    components: &[String],
    seen: &mut Vec<PathBuf>,
    errors: &mut Vec<Finding>,
) -> bool {
    if components
        .first()
        .is_some_and(|component| component == ".claude")
        && components.len() == 2
        && components[1] == "settings.json"
    {
        return false;
    }
    let Some((depth, message)) = components
        .iter()
        .enumerate()
        .find_map(|(depth, component)| {
            RETIRED_AGENT_MIRRORS
                .iter()
                .copied()
                .find(|(mirror, _)| *mirror == component.as_str())
                .map(|(_, message)| (depth, message))
        })
    else {
        return false;
    };
    let mirror = root.join(components[..=depth].iter().collect::<PathBuf>());
    if !seen.contains(&mirror) {
        seen.push(mirror.clone());
        errors.push(Finding::at(mirror, message));
    }
    true
}

/// Refuse a path whose first component is outside [`ALLOWED_ROOTS`]. A root
/// file is reported where it sits; a file under an unknown top-level
/// directory is reported once, at that directory.
fn unlisted_root(
    root: &Path,
    path: &Path,
    components: &[String],
    seen: &mut Vec<PathBuf>,
    errors: &mut Vec<Finding>,
) {
    if components.len() == 1 {
        errors.push(Finding::at(
            path,
            "path is outside the source-only Project repository layout",
        ));
        return;
    }
    let directory = root.join(&components[0]);
    if !seen.contains(&directory) {
        seen.push(directory.clone());
        let message = if components[0] == GITHUB_DIRECTORY {
            format!(
                "`{GITHUB_DIRECTORY}/` is not part of a Project repository; its workflows live in \
                 `.forgejo/workflows/`. Run `navigator project repository sync-skills` to remove \
                 the generated files, then delete what remains"
            )
        } else {
            format!(
                "`{}/` is outside the source-only Project repository layout; \
                 a Project repository holds only its listed top-level roots",
                components[0]
            )
        };
        errors.push(Finding::at(directory, message));
    }
}

/// `path` relative to `root`, with `/` separators.
fn repository_relative(root: &Path, path: &Path) -> String {
    slash_separated_path(path.strip_prefix(root).unwrap_or(path))
}

/// A repository-relative path with `/` separators on every platform.
fn slash_separated_path(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Close `.forgejo/` to exactly [`FORGEJO_GATE_WORKFLOW`] and
/// [`FORGEJO_CD_WORKFLOW`], each held byte-exact to this release's generated
/// bytes: they are machine-owned, and they are the two workflow paths the
/// deployment's Forgejo OIDC doors trust.
fn validate_forgejo_path(path: &Path, relative: &Path, errors: &mut Vec<Finding>) {
    let relative = slash_separated_path(relative);
    let workflows = project_scaffold::forgejo_workflow_files();
    match workflows.iter().find(|(owned, _)| *owned == relative) {
        None => errors.push(Finding::at(
            path,
            format!(
                "`{relative}` is outside the closed `.forgejo` file set; only \
                 `{FORGEJO_GATE_WORKFLOW}` and `{FORGEJO_CD_WORKFLOW}` belong here"
            ),
        )),
        Some((owned, expected)) if fs::read_to_string(path).ok().as_ref() != Some(expected) => {
            errors.push(Finding::at(
                path,
                format!(
                    "`{owned}` differs from this release's generated Forgejo workflow; \
                     run `navigator project repository sync-skills` to restore it"
                ),
            ));
        }
        Some(_) => {}
    }
}

/// Require both generated Forgejo workflows. They are the repository's only
/// CI: the gate on each pull request and the publish run on `main`.
fn validate_forgejo_workflows(root: &Path, errors: &mut Vec<Finding>) {
    for (relative, _) in project_scaffold::forgejo_workflow_files() {
        let path = root.join(&relative);
        if !path.is_file() {
            errors.push(Finding::at(
                &path,
                format!(
                    "missing required `{relative}`; run `navigator project repository \
                     sync-skills` to write it"
                ),
            ));
        }
    }
}

fn validate_layout(root: &Path, errors: &mut Vec<Finding>, warnings: &mut Vec<Finding>) -> bool {
    if !root.join("README.md").is_file() {
        errors.push(Finding::at(
            root.join("README.md"),
            "missing required repository README",
        ));
    }

    validate_agent_contract(root, errors, warnings);
    validate_claude_settings(root, errors);
    let manifest_valid = validate_manifest(root, errors, warnings);
    validate_forgejo_workflows(root, errors);

    let Some(entries) = layout_entries(root, errors) else {
        return manifest_valid;
    };

    let mut seen = LayoutWalk::default();
    for path in entries {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let components: Vec<String> = relative
            .components()
            .filter_map(|component| component.as_os_str().to_str().map(str::to_string))
            .collect();
        validate_layout_entry(root, relative, &components, &mut seen, errors, warnings);
    }
    manifest_valid
}

/// The directories [`validate_layout`]'s walk has already reported, so a
/// directory that should not exist is one finding, anchored at the
/// directory, rather than one per file inside it.
#[derive(Default)]
struct LayoutWalk {
    retired_mirrors: Vec<PathBuf>,
    unlisted_roots: Vec<PathBuf>,
    tooling_directories: Vec<PathBuf>,
}

/// Roots whose content the repo-local tooling warning leaves alone: synced
/// agent skills and workflow callers, which Navigator owns, and seed YAML,
/// which is data for `navigator site import`.
const TOOLING_EXEMPT_ROOTS: &[&str] = &[".agents", ".forgejo", SEED_DIRECTORY];
/// Node package-manager files, matched by exact filename.
const NODE_TOOLING_FILES: &[&str] = &[
    "package.json",
    "pnpm-lock.yaml",
    "package-lock.json",
    "yarn.lock",
    ".nvmrc",
];
/// Script and Node source extensions.
const SCRIPT_EXTENSIONS: &[&str] = &["ts", "tsx", "js", "mjs", "cjs", "py", "sh"];
/// A directory of repo-local scripts, warned once at the directory.
const SCRIPTS_DIRECTORY: &str = "scripts";
/// What every tooling warning tells the author to do instead.
const TOOLING_REPLACEMENT: &str =
    "a Project repository runs no tooling of its own: matter pages are \
     declared under `pages:` in `navigator.yaml`, and the only CLI it uses is the \
     public `navigator` release";

/// The depth of the Vite application directory `components` sits inside:
/// the legacy root `portal/` or an `apps/<app>/` workspace.
fn application_depth(components: &[String]) -> Option<usize> {
    match components {
        [first, _, ..] if first == PORTAL_DIRECTORY => Some(1),
        [first, _, _, ..] if first == APPLICATIONS_DIRECTORY => Some(2),
        _ => None,
    }
}

/// Warn on Node and repo-local tooling, and say whether the warning claimed
/// the path's whole top-level directory, so the unlisted-root error does not
/// report the same directory a second time.
///
/// A warning while the fleet moves to `pages:`. A Vite application under
/// `portal/` or `apps/<app>/` is one warning at the application; a
/// `scripts/` directory is one warning at the directory; any other
/// `package.json`, lockfile, `.nvmrc`, `tsconfig*.json`, or Node, Python, or
/// shell source file is a warning where it sits. `node_modules/` is a
/// forbidden component and already an error, so it is not warned again.
/// `components` name a file, so there is always at least one.
fn repo_local_tooling(
    root: &Path,
    components: &[String],
    seen: &mut Vec<PathBuf>,
    warnings: &mut Vec<Finding>,
) -> bool {
    let last = components.len() - 1;
    let (name, parents) = (&components[last], &components[..last]);
    if TOOLING_EXEMPT_ROOTS.contains(&components[0].as_str())
        || components
            .iter()
            .any(|component| FORBIDDEN_COMPONENTS.contains(&component.as_str()))
    {
        return false;
    }
    let mut warn_directory = |depth: usize, what: &str| {
        let directory = root.join(components[..depth].iter().collect::<PathBuf>());
        if !seen.contains(&directory) {
            seen.push(directory.clone());
            let relative = components[..depth].join("/");
            warnings.push(Finding::at(
                directory,
                format!("`{relative}/` is {what}; {TOOLING_REPLACEMENT}"),
            ));
        }
    };
    if let Some(depth) = application_depth(components) {
        warn_directory(depth, "a Vite application");
        return false;
    }
    if let Some(index) = parents
        .iter()
        .position(|component| component == SCRIPTS_DIRECTORY)
    {
        warn_directory(index + 1, "a directory of repo-local scripts");
        return index == 0;
    }
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let tsconfig = name.starts_with("tsconfig") && extension == "json";
    if NODE_TOOLING_FILES.contains(&name.as_str())
        || tsconfig
        || SCRIPT_EXTENSIONS.contains(&extension.as_str())
    {
        warnings.push(Finding::at(
            root.join(components.iter().collect::<PathBuf>()),
            format!(
                "`{}` is repo-local tooling; {TOOLING_REPLACEMENT}",
                components.join("/")
            ),
        ));
    }
    false
}

/// One git-tracked or stageable path's share of [`validate_layout`]'s walk:
/// the retired-mirror check, the closed root-set check, the `.github` closed
/// set, the `documents/` pointer-only check, the forbidden-component check,
/// and the forbidden-extension checks. Split out so `validate_layout` itself
/// stays a short list of passes rather than the loop body that runs them.
///
/// The closed root-set check reads a path's first component at any depth.
/// An unknown top-level directory is refused once, at the directory, however
/// deep its files sit; a `foo/bar.txt` is as far outside the layout as a root
/// `foo.txt`. Each allowed root is then walked by its own rules — `.github/`
/// by its closed file set, `documents/` by its pointer-only rule, and every
/// root by the forbidden-component and forbidden-extension checks — rather
/// than by a second closed list of nested paths. [`repo_local_tooling`]
/// reads every root the same way, and a root `scripts/` is its warning
/// rather than an unlisted-root error.
#[allow(clippy::too_many_lines)] // One rule per layout finding, read top to bottom.
fn validate_layout_entry(
    root: &Path,
    relative: &Path,
    components: &[String],
    seen: &mut LayoutWalk,
    errors: &mut Vec<Finding>,
    warnings: &mut Vec<Finding>,
) {
    let first = &components[0];
    let path = &root.join(relative);
    let mirrored = retired_mirror(root, components, &mut seen.retired_mirrors, errors);
    let tooling_root =
        repo_local_tooling(root, components, &mut seen.tooling_directories, warnings);
    // A root licence file is [`LICENCE_FILE_CODE`]'s finding, which names the
    // path and says to delete it. The generic unlisted-root wording would
    // report the same file a second time.
    let licence_root = components.len() == 1 && root_licence_file(first);
    if !mirrored
        && !tooling_root
        && !licence_root
        && first != NOTES_DIRECTORY
        && first != MAIL_DIRECTORY
        && !ALLOWED_ROOTS.contains(&first.as_str())
    {
        unlisted_root(root, path, components, &mut seen.unlisted_roots, errors);
    }
    if first == ".forgejo" {
        validate_forgejo_path(path, relative, errors);
    }
    if first == NOTES_DIRECTORY {
        errors.push(Finding::at(
            path,
            "`notes/` must stay git-ignored; a note feeds `navigator project communication create --body-file`, and the Communication's body lives in Navigator's store, never in Git",
        ));
    }
    if first == MAIL_DIRECTORY {
        errors.push(Finding::at(
            path,
            "`mail/` must stay git-ignored; email bodies, drafts, and saved copies of sent mail are matter facts and never enter Git",
        ));
    }
    // A tracked path already gone from the working tree is a removal waiting
    // to be committed — what the legacy-layout move leaves — not a file to
    // delete.
    if first == DOCUMENT_DIRECTORY && fs::symlink_metadata(path).is_ok() {
        // A pointer or guard the layout before `blobs/` committed is a
        // warning for one release, so an upgraded Project does not go red
        // before its move is committed (LAW-189). Bytes, and a pointer in a
        // matter folder, are refused.
        let below: PathBuf = components[1..].iter().collect();
        let legacy = (components.len() == 2 && components[1] == ".gitignore")
            || (crate::document_sync::is_pointer_path(path)
                && crate::document_layout::matter_folder_of(&below).is_none());
        if legacy {
            warnings.push(Finding::at(
                path,
                "document pointers now live under `blobs/`; run `navigator project sync` or `navigator project repository migrate-documents` and commit the move. The next release refuses it here",
            ));
        } else {
            errors.push(Finding::at(
                path,
                "`documents/` is Git-ignored: legal documents and raw document bytes must not be committed, and each document's `*.yaml` pointer belongs under `blobs/`",
            ));
        }
    }
    if first == POINTER_DIRECTORY && !crate::document_sync::is_pointer_path(path) {
        errors.push(Finding::at(
            path,
            "`blobs/` holds only `*.yaml` document pointers; the bytes they name belong under the Git-ignored `documents/`",
        ));
    }
    // A pointer whose document is an editor's lock file or folder metadata
    // names something that was never a document (LAW-697).
    if first == POINTER_DIRECTORY {
        let named = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(crate::document_sync::strip_pointer_extension);
        if let Some(artifact) = named.and_then(model::editor_files::classify) {
            errors.push(Finding::at(
                path,
                format!(
                    "this pointer names an editor or system file, and {}; remove the pointer and retire its live row with `navigator site document retire`",
                    artifact.rule()
                ),
            ));
        }
    }
    if let Some(component) = components
        .iter()
        .find(|component| FORBIDDEN_COMPONENTS.contains(&component.as_str()))
    {
        errors.push(Finding::at(
            path,
            format!("forbidden `{component}` path; repositories hold source, never client material or build output"),
        ));
    }
    let name = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    if name == ".env" || name.starts_with(".env.") || name.starts_with("answers.") {
        errors.push(Finding::at(
            path,
            "client answers and environment secrets must not be committed",
        ));
    }
    if FORBIDDEN_CREDENTIAL_EXTENSIONS.contains(&extension) {
        errors.push(Finding::at(
            path,
            "credential material must not be committed",
        ));
    }
    if FORBIDDEN_DOCUMENT_EXTENSIONS.contains(&extension) {
        errors.push(Finding::at(
            path,
            "legal documents and rendered output must not be committed",
        ));
    }
}

/// Hold `AGENTS.md` to the one canonical contract every Project repository
/// receives. Project-specific coordinates belong in `navigator.yaml` and the
/// live Project row; checked-in agent instructions must not vary by matter.
fn validate_agent_contract(root: &Path, errors: &mut Vec<Finding>, warnings: &mut Vec<Finding>) {
    let agents_path = root.join("AGENTS.md");
    let Ok(agents) = fs::read_to_string(&agents_path) else {
        errors.push(Finding::at(
            agents_path,
            "missing required AGENTS.md; it is the agent contract for this repository",
        ));
        return;
    };
    if agents != AGENT_CONTRACT_BASE {
        errors.push(Finding::at(
            agents_path,
            format!(
                "AGENTS.md must match the canonical contract embedded in Navigator CLI {}; \
                 restore it with `navigator project repository sync-skills`",
                crate::cli_version()
            ),
        ));
    }
    let _ = warnings;
}

/// Require the checked-in Claude project permissions that deny email delivery
/// tools while leaving draft creation available.
fn validate_claude_settings(root: &Path, errors: &mut Vec<Finding>) {
    let path = root.join(CLAUDE_SETTINGS);
    if fs::read(&path).ok().as_deref() != Some(CLAUDE_SETTINGS_CONTENTS.as_bytes()) {
        errors.push(Finding::at(
            path,
            format!(
                "`{CLAUDE_SETTINGS}` must match Navigator's canonical email-send denial policy"
            ),
        ));
    }
}

/// Hold a Project repository's `navigator.yaml` to the closed key set and
/// value shapes [`super::manifest::lint`] owns. There is no per-repository
/// exemption mechanism.
fn validate_manifest(root: &Path, errors: &mut Vec<Finding>, warnings: &mut Vec<Finding>) -> bool {
    let mut valid = true;
    for finding in super::manifest::lint(root) {
        if !finding.warning {
            valid = false;
        }
        let converted = Finding::at(
            finding.path,
            format!("{}: {}", finding.code, finding.message),
        );
        if finding.warning {
            warnings.push(converted);
        } else {
            errors.push(converted);
        }
    }
    valid
}

/// A synced skill that is missing, or whose content has drifted from the
/// canonical copy.
///
/// Freshness is judged against the copy compiled into *this* binary, not a
/// live `.agents/skills` clone or a fetch of the pinned release. That mirrors
/// [`validate_workflow`]'s own pin check exactly (see ENG-356): CI runs the
/// validate action at the version the gate pins, so the binary performing
/// this comparison already *is* "the canonical copy at the pinned CLI
/// version" in the one place this check runs for real.
///
/// ## `.agents/` is the opt-in, and it is opt-in to the whole catalog
///
/// Absence of `templates/` or `portal/` is silent: not adopted is not broken.
/// That reasoning stops holding once a repository has an `.agents/` directory,
/// because then an agent *is* working in it under whatever skills it finds,
/// and the ones it does not find are the conventions nobody told it about.
///
/// The catalog carries conventions that would otherwise live only in a
/// comment. `deadline` is the worked example: a rule that a date is recorded
/// once through `navigator project deadline`, kept as a header comment, cannot
/// stop the file it sits in from hand-writing a second copy. A convention an
/// agent cannot see drifts.
///
/// So: no `.agents/` directory, no findings — a repository that has not
/// adopted agent tooling is not failed for it. With one, every skill in the
/// catalog is required, copied byte-for-byte from Navigator's own
/// `.agents/skills/`.
///
/// This only reaches a repository when it bumps the validate action's pin, so
/// adoption stays staged rather than turning the fleet red at once.
fn validate_skills(root: &Path, errors: &mut Vec<Finding>) {
    let agent_directory = root.join(".agents");
    if !agent_directory.is_dir() {
        return;
    }
    for (name, canonical) in SYNCED_SKILLS {
        let path = root.join(".agents/skills").join(name).join("SKILL.md");
        match fs::read_to_string(&path) {
            Ok(contents) if contents == *canonical => {}
            Ok(_) => errors.push(Finding::at(
                &path,
                format!("synced skill `{name}` has drifted from the canonical copy"),
            )),
            Err(_) => errors.push(Finding::at(
                &path,
                format!(
                    "this repository has an `.agents/` directory but is missing synced skill \
                     `{name}`"
                ),
            )),
        }
    }
}

/// The repository that hosts the reusable GitHub `project-gate.yml` workflow.
/// A GitHub workflow whose `ci` job calls it posts the compound `ci / ci`
/// context; see `github_setup::required_check_context_in`.
pub const DEFAULT_WORKFLOW_HOME: &str = "neon-law/navigator";

/// The `uses:` prefix a `ci.yml` job calling the reusable Project gate
/// workflow must start with, for an arbitrary `workflow_home`.
#[must_use]
pub fn gate_workflow_prefix(workflow_home: &str) -> String {
    format!("{workflow_home}/.github/workflows/project-gate.yml@")
}

fn validate_templates(
    root: &Path,
    blueprint_directory: rules::project_blueprints::BlueprintDirectory,
    executed_onboarding: Option<&Path>,
    write_fixes: bool,
    errors: &mut Vec<Finding>,
    warnings: &mut Vec<Finding>,
) -> usize {
    let name = blueprint_directory.as_str();
    let directory = root.join(name);
    let mut paths = Vec::new();
    let entries = fs::read_dir(&directory).and_then(Iterator::collect::<io::Result<Vec<_>>>);
    let entries = match entries {
        Ok(entries) => entries,
        Err(error) => {
            errors.push(Finding::at(directory, format!("read {name}: {error}")));
            return 0;
        }
    };
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            errors.push(Finding::at(
                path,
                format!("Project templates must be direct `{name}/<code>.md` files"),
            ));
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("md") {
            paths.push(path);
        } else {
            errors.push(Finding::at(
                path,
                format!("only Markdown template blueprints belong in `{name}/`"),
            ));
        }
    }
    paths.sort();
    if paths.is_empty() {
        errors.push(Finding::at(
            directory,
            format!("`{name}/` is present but empty; at least one `{name}/<code>.md` blueprint is required"),
        ));
        return 0;
    }

    let rules = templates_rule_set(executed_onboarding.is_some());
    let legal_plan = super::manifest::read(root).and_then(|manifest| manifest.legal_plan);
    // An unsynced or unlinked workspace has no Firm Library to compare with.
    let firm_library = super::firm_workspace::project_clauses(root).unwrap_or_default();
    let mut declared_codes = BTreeMap::new();
    for path in &paths {
        lint_project_template(
            path,
            &rules,
            write_fixes,
            &mut declared_codes,
            errors,
            warnings,
        );
        if let Some(evidence) = executed_onboarding {
            if let Some(finding) = retirable_onboarding(path, evidence) {
                warnings.push(finding);
            }
        } else if let Ok(contents) = fs::read_to_string(path) {
            warnings.extend(
                rules::clauses::onboarding_clause_advisories(&contents, legal_plan.as_deref())
                    .into_iter()
                    .map(|message| Finding::at(path, format!("N132: {message}"))),
            );
            warnings.extend(
                rules::retainers::advisories(&contents, &firm_library)
                    .into_iter()
                    .map(|message| Finding::at(path, format!("N132: {message}"))),
            );
        }
    }
    paths.len()
}

/// The N132 warning for an onboarding template the executed onboarding has
/// made retirable: one that lacks `engagement_arbitration` and would fail
/// N132 on an unexecuted onboarding. Adding the Clause now would only make the
/// template disagree with what the client signed, so the gate points at the
/// signed copy instead. An unreadable template is left to
/// `lint_project_template`, which already reports it.
fn retirable_onboarding(path: &Path, evidence: &Path) -> Option<Finding> {
    let contents = fs::read_to_string(path).ok()?;
    rules::clauses::onboarding_lacks_engagement_arbitration(&contents).then(|| {
        Finding::at(
            path,
            format!(
                "N132: the onboarding is executed (`{}` is its signed copy), so this template is \
                 not required to carry `{}`; the signed copy is the record, so retire this \
                 template and drop any page `draft:` line that names it",
                evidence.display(),
                rules::clauses::ENGAGEMENT_ARBITRATION
            ),
        )
    })
}

/// The rule set `validate_templates` lints Project templates with. When the
/// Project's onboarding is executed, N132 runs in its executed variant, which
/// waives the onboarding engagement-arbitration requirement the same way
/// `navigator_default_rules_with_codes` swaps in the registry-backed N104.
fn templates_rule_set(engagement_executed: bool) -> Vec<Box<dyn rules::Rule>> {
    let mut rules = rules::navigator_default_rules_with_codes(&rules::canonical_question_codes());
    if engagement_executed {
        for rule in &mut rules {
            if rule.code() == "N132" {
                *rule = Box::new(rules::clauses::ClauseReferences::executed(true));
            }
        }
    }
    rules
}

/// The committed signed copy of the Project's onboarding, as a path relative
/// to `root`, or `None` while the onboarding is unexecuted.
///
/// The evidence is a `kind: onboarding` pointer under `blobs/` carrying a
/// `docusign_envelope_id`: the `<name>_signed.pdf` record the completed
/// envelope files. A signed document of any other kind says nothing about the
/// onboarding. The template pass is offline in every run, `--ci` and local
/// alike, so it reads only this committed record; whether the envelope belongs
/// to the Firm's account and completed is the live `OnboardingStatus`
/// reading, which `project status` and `project lifecycle` report.
///
/// A pointer that fails to parse counts as no evidence: the unwaived
/// requirement stands, and the parse fault surfaces through the pointer
/// checks that already judge `blobs/`.
pub(super) fn executed_onboarding(root: &Path) -> Option<PathBuf> {
    let mut entries = walkdir(&root.join(POINTER_DIRECTORY)).ok()?;
    entries.sort();
    entries
        .into_iter()
        .filter(|path| crate::document_sync::is_pointer_path(path))
        .filter(|path| {
            path.file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with("_signed.pdf") || name.ends_with("_signed"))
        })
        .find(|path| {
            crate::document_sync::read_pointer(path)
                .ok()
                .flatten()
                .is_some_and(|pointer| {
                    pointer.kind == "onboarding" && pointer.docusign_envelope_id.is_some()
                })
        })
        .map(|path| path.strip_prefix(root).unwrap_or(&path).to_path_buf())
}

/// Every file under `root`, recursively; a missing root is the empty list.
fn walkdir(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out)?;
            } else {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    if root.is_dir() {
        walk(root, &mut out)?;
    }
    Ok(out)
}

/// `Y014` — a Project repository's document pointers live under `blobs/`,
/// never beside their bytes under the Git-ignored `documents/`.
///
/// The legacy layout committed `documents/<slug>.yaml` next to the bytes at
/// `documents/<slug>`, guarded by a four-line `documents/.gitignore`. A
/// pointer still there is one the root `.gitignore` now hides from the next
/// `git add`, so it must move.
pub const DOCUMENT_GITIGNORE_CODE: &str = "Y014";

/// When `documents/` still holds pointers or the retired `documents/.gitignore`,
/// local `project gate` moves them to `blobs/`
/// ([`crate::document_sync::migrate_legacy_layout`]); `--ci` reports and
/// leaves the checkout alone.
///
/// For one release (LAW-189) `--ci` reports the legacy layout as a warning,
/// so an upgraded Project stays green until its move is committed. Bytes
/// left under `documents/mail/` are a warning too, for one release: every
/// `mail/…` slug keeps its bytes in the root `mail/`, and `project sync`
/// moves them there.
fn validate_documents_gitignore(
    root: &Path,
    write_fixes: bool,
    errors: &mut Vec<Finding>,
    warnings: &mut Vec<Finding>,
) {
    let documents = root.join(DOCUMENT_DIRECTORY);
    let legacy_mail = documents.join(MAIL_DIRECTORY);
    if legacy_mail.is_dir() {
        warnings.push(Finding::at(
            legacy_mail,
            format!("{DOCUMENT_GITIGNORE_CODE}: bytes still sit under `documents/mail/`; every `mail/…` document keeps its bytes in the root `mail/`. Run `navigator project sync` or `navigator project repository migrate-documents` to move them; the next release refuses them"),
        ));
    }
    let (legacy, guard) = match crate::document_sync::legacy_layout(root) {
        Ok(found) => found,
        Err(error) => {
            errors.push(Finding::at(
                &documents,
                format!("{DOCUMENT_GITIGNORE_CODE}: could not read `documents/`: {error:#}"),
            ));
            return;
        }
    };
    if legacy.is_empty() && guard.is_none() {
        return;
    }
    if write_fixes {
        match crate::document_sync::migrate_legacy_layout(root) {
            Ok(moved) => println!(
                "fixed {}: moved {moved} pointer(s) to {POINTER_DIRECTORY}/; commit the move",
                documents.display()
            ),
            Err(error) => errors.push(Finding::at(
                &documents,
                format!("{DOCUMENT_GITIGNORE_CODE}: could not move the legacy pointers to `blobs/`: {error:#}"),
            )),
        }
        return;
    }
    warnings.push(Finding::at(
        documents,
        format!(
            "{DOCUMENT_GITIGNORE_CODE}: {} still sit under `documents/`; pointers belong under `blobs/`. Run `navigator project sync` or `navigator project repository migrate-documents` and commit the move; the next release refuses it",
            crate::document_sync::describe_legacy_layout(legacy.len(), guard.is_some())
        ),
    ));
}

/// `Y024` — a Project repository commits only Markdown and YAML (ENG-1136).
///
/// Its pages are declared under `pages:` in `navigator.yaml` and drawn by
/// Navigator; its documents live in Navigator's store. So a tracked or
/// stageable file is `*.md`, `*.yml`, or `*.yaml`, or it is one of
/// [`CANONICAL_TRACKED_FILES`], whose bytes the release itself supplies. No
/// `package.json` or lockfile, no TypeScript, JavaScript, Python, or shell, no
/// `tests/` code, and no binaries. Each offending path is its own finding,
/// so the refusal names every file to delete.
pub const TRACKED_FILE_CODE: &str = "Y024";

/// The extensions a Project repository commits, matched exactly.
const TRACKED_EXTENSIONS: &[&str] = &["md", "yml", "yaml"];

/// Node package-manager files that happen to be YAML, refused by filename
/// at any depth: a lockfile is tooling, whatever its syntax.
const REFUSED_YAML_TOOLING: &[&str] = &["pnpm-lock.yaml", "pnpm-workspace.yaml", ".yarnrc.yml"];

/// The canonical `.gitattributes`: every text file is normalized to LF.
pub const CANONICAL_GITATTRIBUTES: &str = "* text=auto eol=lf\n";

/// The only tracked files that are neither Markdown nor YAML, each paired
/// with the bytes this release holds it to, or `None` where another pass
/// already owns the byte check and names its own fix: `.claude/settings.json`
/// (`validate_claude_settings`).
const CANONICAL_TRACKED_FILES: &[(&str, Option<&str>)] = &[
    (".gitignore", Some(ROOT_GITIGNORE)),
    (".gitattributes", Some(CANONICAL_GITATTRIBUTES)),
    (CLAUDE_SETTINGS, None),
];

/// `Y028` — a Project repository is private matter work product. A root file
/// whose name begins with `LICENSE`, `COPYING`, or `UNLICENSE` is a licence
/// file: the finding names the path and says to delete it. The match is
/// case-insensitive. A file under another directory is judged by the
/// Markdown-and-YAML rule.
pub const LICENCE_FILE_CODE: &str = "Y028";

const LICENCE_PREFIXES: &[&str] = &["LICENSE", "COPYING", "UNLICENSE"];

pub(super) fn root_licence_file(relative: &str) -> bool {
    if relative.contains('/') {
        return false;
    }
    let name = relative.to_ascii_uppercase();
    LICENCE_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Remove the untracked root licence files [`LICENCE_FILE_CODE`] refuses, from
/// a checkout with an empty source, and name each one removed. Nothing is
/// tracked there, so these are scaffold remnants and not the matter's record.
pub fn remove_root_licence_files(root: &Path) -> anyhow::Result<Vec<String>> {
    anyhow::ensure!(
        is_empty_source(root),
        "only an empty-source checkout has remnants to remove"
    );
    let mut removed = Vec::new();
    for entry in std::fs::read_dir(root)?.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_ok_and(|kind| kind.is_file()) && root_licence_file(&name) {
            std::fs::remove_file(entry.path())?;
            removed.push(name);
        }
    }
    removed.sort();
    Ok(removed)
}

/// Whether `relative` (slash-separated) may be committed at all.
fn tracked_file_admitted(relative: &str) -> bool {
    if CANONICAL_TRACKED_FILES
        .iter()
        .any(|(canonical, _)| *canonical == relative)
    {
        return true;
    }
    let name = relative.rsplit('/').next().unwrap_or(relative);
    if REFUSED_YAML_TOOLING.contains(&name) {
        return false;
    }
    name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty() && TRACKED_EXTENSIONS.contains(&extension)
    })
}

/// Ignored mail exists only on a working checkout. Match its bytes to a
/// trackable pointer, including originals filed under a different name.
fn validate_saved_mail(
    root: &Path,
    files: &[PathBuf],
    errors: &mut Vec<Finding>,
) -> anyhow::Result<()> {
    let mail = root.join(MAIL_DIRECTORY);
    if !mail.is_dir() {
        return Ok(());
    }
    let mut hashes = std::collections::HashSet::new();
    for path in files
        .iter()
        .filter(|p| p.starts_with(root.join(POINTER_DIRECTORY)))
    {
        let Some(slug) = crate::document_sync::slug_for_pointer(path.strip_prefix(root)?) else {
            continue;
        };
        if slug
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("eml"))
        {
            hashes.extend(
                crate::document_sync::read_pointer(path)?.map(|p| p.current_version.sha256),
            );
        }
    }
    for entry in walkdir::WalkDir::new(mail).follow_root_links(false) {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type().is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("eml"))
            && !hashes.contains(&crate::downloads::file_sha256(path)?)
        {
            errors.push(Finding::at(path, "saved .eml has no matching document pointer; file it with navigator mail parse and include the pointer under blobs/"));
        }
    }
    Ok(())
}

/// Hold every git-tracked or stageable file to [`TRACKED_FILE_CODE`], and
/// each present [`CANONICAL_TRACKED_FILES`] entry to its canonical bytes.
/// Local `project gate` writes a drifted `.gitignore` or `.gitattributes`
/// back to canonical; `--ci` reports it.
fn validate_tracked_files(
    root: &Path,
    write_fixes: bool,
    errors: &mut Vec<Finding>,
    warnings: &mut Vec<Finding>,
) {
    let files = match git_tracked_and_stageable_files(root) {
        Ok(files) => files,
        Err(error) => {
            errors.push(Finding::at(
                root,
                format!("{TRACKED_FILE_CODE}: could not enumerate git-tracked and stageable files: {error}"),
            ));
            return;
        }
    };
    if let Err(error) = validate_saved_mail(root, &files, errors) {
        errors.push(Finding::at(
            root.join(MAIL_DIRECTORY),
            format!("check saved mail: {error:#}"),
        ));
    }
    for path in files {
        let relative = repository_relative(root, &path);
        if root_licence_file(&relative) {
            errors.push(Finding::at(
                &path,
                format!(
                    "{LICENCE_FILE_CODE}: `{relative}` is a licence file at the repository root. \
                     Delete it. A Project repository is private matter work product"
                ),
            ));
            continue;
        }
        if !tracked_file_admitted(&relative) {
            errors.push(Finding::at(
                &path,
                format!(
                    "{TRACKED_FILE_CODE}: `{relative}` cannot be committed; a Project \
                     repository commits only `*.md`, `*.yml`, and `*.yaml` (no package-manager \
                     lockfile or config, whatever its syntax), plus the canonical \
                     `.gitignore`, `.gitattributes`, and `.claude/settings.json`. Delete it: matter pages \
                     are declared under `pages:` in `navigator.yaml`, documents live in \
                     Navigator (`navigator project sync`), and the only CLI a Project uses is \
                     the public `navigator` release"
                ),
            ));
        }
    }
    for (relative, canonical) in CANONICAL_TRACKED_FILES {
        let Some(canonical) = canonical else {
            continue;
        };
        let path = root.join(relative);
        let Ok(current) = fs::read(&path) else {
            continue;
        };
        if current == canonical.as_bytes() {
            continue;
        }
        // LAW-181: the root `.gitignore` is the Project's own file, so the
        // gate reports it and never rewrites it.
        if *relative == ".gitignore" {
            root_gitignore_drift(&path, &current, errors, warnings);
            continue;
        }
        if write_fixes {
            match fs::write(&path, canonical) {
                Ok(()) => println!("fixed {}", path.display()),
                Err(error) => errors.push(Finding::at(
                    &path,
                    format!("{TRACKED_FILE_CODE}: could not write canonical `{relative}`: {error}"),
                )),
            }
            continue;
        }
        errors.push(Finding::at(
            &path,
            format!(
                "{TRACKED_FILE_CODE}: `{relative}` must match this release's canonical copy byte \
                 for byte; run `navigator project gate` locally to write it"
            ),
        ));
    }
}

/// The [`ROOT_GITIGNORE`] lines `contents` lacks, as written there. Comments
/// and blank lines do not count, and neither do lines the Project added.
fn missing_root_gitignore_lines(contents: &str) -> Vec<&'static str> {
    let present: std::collections::BTreeSet<&str> = contents.lines().map(str::trim).collect();
    ROOT_GITIGNORE
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter(|line| !present.contains(line))
        .collect()
}

/// Report a root `.gitignore` that lacks canonical lines: an error when it
/// lacks one of [`ROOT_GITIGNORE_PROTECTIONS`], a warning otherwise. A file
/// that only adds lines of its own is not drift.
fn root_gitignore_drift(
    path: &Path,
    current: &[u8],
    errors: &mut Vec<Finding>,
    warnings: &mut Vec<Finding>,
) {
    let contents = String::from_utf8_lossy(current);
    let missing = missing_root_gitignore_lines(&contents);
    if missing.is_empty() {
        return;
    }
    let quote = |lines: &[&str]| {
        lines
            .iter()
            .map(|line| format!("`{line}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let unprotected: Vec<&str> = missing
        .iter()
        .copied()
        .filter(|line| ROOT_GITIGNORE_PROTECTIONS.contains(line))
        .collect();
    let repair = "run `navigator project repository sync-skills` to restore them; the gate never rewrites this file";
    if unprotected.is_empty() {
        warnings.push(Finding::at(
            path,
            format!(
                "{TRACKED_FILE_CODE}: `.gitignore` has drifted from this release's copy and lacks {}; {repair}",
                quote(&missing)
            ),
        ));
    } else {
        errors.push(Finding::at(
            path,
            format!(
                "{TRACKED_FILE_CODE}: `.gitignore` lacks {}; without {} private matter records or document bytes can be committed; {repair}",
                quote(&missing),
                quote(&unprotected)
            ),
        ));
    }
}

/// Restore the [`ROOT_GITIGNORE`] lines a Project's root `.gitignore` lacks,
/// keeping every line it added after them: dropping an ignore rule is how a
/// legal file reaches Git (LAW-181). A missing file is written whole.
fn repair_root_gitignore(root: &Path, repaired: &mut Vec<String>) -> anyhow::Result<()> {
    let path = root.join(".gitignore");
    let current = match fs::read_to_string(&path) {
        Ok(current) => current,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    if !current.is_empty() && missing_root_gitignore_lines(&current).is_empty() {
        return Ok(());
    }
    let canonical: std::collections::BTreeSet<&str> =
        ROOT_GITIGNORE.lines().map(str::trim).collect();
    let obsolete = ["notes/", "mail/"];
    let kept: Vec<&str> = current
        .lines()
        .filter(|line| {
            let line = line.trim();
            !line.is_empty()
                && !line.starts_with('#')
                && !canonical.contains(line)
                && !obsolete.contains(&line)
        })
        .collect();
    let mut contents = ROOT_GITIGNORE.to_string();
    if !kept.is_empty() {
        contents.push_str("\n# Kept from this repository's own .gitignore.\n");
        for line in kept {
            contents.push_str(line);
            contents.push('\n');
        }
    }
    fs::write(&path, contents)?;
    repaired.push(".gitignore".to_string());
    Ok(())
}

/// `navigator project gate --tracked-files`: [`TRACKED_FILE_CODE`] and
/// [`LICENCE_FILE_CODE`], for the shared workflow's required `ci` job.
/// Nothing is written. Prints each finding and returns how many there were.
#[must_use]
pub fn validate_tracked_files_only(root: &Path) -> usize {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    validate_tracked_files(root, false, &mut errors, &mut warnings);
    for warning in &warnings {
        println!("{}: warning: {}", warning.path.display(), warning.message);
    }
    for error in &errors {
        eprintln!("{}: error: {}", error.path.display(), error.message);
    }
    let markdown_findings = errors
        .iter()
        .filter(|error| error.message.starts_with(TRACKED_FILE_CODE))
        .count();
    println!(
        "{TRACKED_FILE_CODE}: {markdown_findings} finding(s) against the Markdown-and-YAML rule"
    );
    errors.len()
}

/// `Y025` — a pointer a checkout proposes carries `visibility: client`.
///
/// The reviewer sees what becomes client-visible in the proposed change.
/// Without a review base, the warning covers every client-visible pointer.
pub const CLIENT_VISIBILITY_CODE: &str = "Y025";

/// Whether a tracked relative path is a committed document pointer.
fn is_pointer_path(relative: &str) -> bool {
    let mut components = relative.split('/');
    components.next() == Some("blobs")
        && std::path::Path::new(relative)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml"))
}

fn client_visibility_base(root: &Path) -> Option<String> {
    super::lifecycle::git_text(root, &["merge-base", "HEAD", "refs/remotes/origin/main"]).ok()
}

/// The [`CLIENT_VISIBILITY_CODE`] check warns for newly client-visible Pointers
/// under `blobs/` or all client-visible Pointers when no base is available.
/// Unparseable Pointers stay silent here — the
/// layout pass already judges pointer validity, and a warning built from a
/// pointer this one cannot read would invent its fields.
fn validate_client_visibility(root: &Path, base: Option<&str>, warnings: &mut Vec<Finding>) {
    let Ok(files) = git_tracked_and_stageable_files(root) else {
        // The enumeration failure is already an error in the tracked-file
        // pass; reporting it twice adds noise, not information.
        return;
    };
    for path in files {
        let relative = repository_relative(root, &path);
        if !is_pointer_path(&relative) {
            continue;
        }
        let Ok(contents) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(pointer) = model::document_pointers::DocumentPointer::from_yaml(&contents) else {
            continue;
        };
        if pointer.visibility != "client" {
            continue;
        }
        if base.is_some_and(|base| client_visible_at_base(root, base, &relative)) {
            continue;
        }
        warnings.push(Finding::at(
            path,
            format!(
                "{CLIENT_VISIBILITY_CODE}: `{relative}` carries `visibility: client`: this \
                 revision reaches the client the moment it lands. Confirm the \
                 client-visibility review is a deliberate choice (LAW-144) — especially \
                 while the matter is still a pitch, when substantive client-visible work \
                 has no engagement behind it yet"
            ),
        ));
    }
}

fn client_visible_at_base(root: &Path, base: &str, relative: &str) -> bool {
    super::lifecycle::git(root, &["show", &format!("{base}:{relative}")])
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|yaml| model::document_pointers::DocumentPointer::from_yaml(&yaml).ok())
        .is_some_and(|pointer| pointer.visibility == "client")
}

/// `Y010` — a Project template names `Neon Law` with a corporate suffix that is
/// not the firm entity of record.
///
/// `Neon Law` is a mark, and a mark may head any sentence in a template. The
/// mark followed by `, Inc.`, `LLC`, `PLLC`, or another corporate suffix is a
/// claim about which legal person the client is engaging, and on an
/// engagement letter that claim sits above a signature block. The one legal
/// person is [`model::seed::FIRM_ENTITY_NAME`]; this compares against that
/// constant and never against a literal of its own, so the gate cannot become
/// a further spelling. `Neon Law IP LLC`, the Licensor, is a different name
/// with a different word after the mark, not a suffix case.
pub const ENTITY_CODE: &str = "Y010";
/// `Y017` — an onboarding or offboarding template must name the Firm by its
/// legal entity, not describe the mark as its trade name.
pub const FIRM_TRADE_NAME_CODE: &str = "Y017";
/// `Y018` — a California onboarding or offboarding template must not name an
/// LLC as the lawyer providing legal services. The firm of record and the
/// individual California lawyer both remain valid parties.
pub const CALIFORNIA_LAW_FIRM_ENTITY_CODE: &str = "Y018";

/// The mark a template may trade under without naming a legal person.
const FIRM_MARK: &str = "Neon Law";

/// Corporate suffixes that turn the mark into an entity claim. Longer
/// spellings precede the shorter spelling they contain, so `Incorporated` is
/// read whole rather than as `Inc` with letters after it.
const CORPORATE_SUFFIXES: &[&str] = &[
    "Incorporated",
    "Inc.",
    "Inc",
    "P.L.L.C.",
    "PLLC",
    "L.L.C.",
    "LLC",
    "L.L.P.",
    "LLP",
    "Corporation",
    "Corp.",
    "Corp",
    "Limited",
    "Ltd.",
    "Ltd",
    "P.C.",
    "PC",
    "Co.",
];

/// Every `(line, spelling)` at which `contents` names the mark with a
/// corporate suffix and the result is not `firm`, the entity of record.
///
/// Lines are one-based, as the finding prints them. The spelling is the mark
/// plus the suffix as the template wrote it, with one space between, so the
/// message names what the file says rather than a normalized form.
fn misnamed_firm_entities(contents: &str, firm: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (index, line) in contents.lines().enumerate() {
        for (at, _) in line.match_indices(FIRM_MARK) {
            let rest = &line[at + FIRM_MARK.len()..];
            let Some(suffix) = entity_suffix(rest) else {
                continue;
            };
            let spelled = format!("{FIRM_MARK}{suffix}");
            if spelled != firm {
                found.push((index + 1, spelled));
            }
        }
    }
    found
}

/// Every `(line, spelling)` where an onboarding/offboarding template presents
/// Neon Law as the Firm's trade name. Contact-channel references remain valid.
fn firm_trade_name_claims(contents: &str) -> Vec<(usize, String)> {
    let Some(frontmatter) = rules::frontmatter::extract(contents) else {
        return Vec::new();
    };
    let kind = rules::frontmatter::field(frontmatter, "kind");
    if !matches!(kind.as_deref(), Some("onboarding" | "offboarding")) {
        return Vec::new();
    }

    // The Firm's current spelling and every former one it was renamed from.
    let firms: Vec<String> = std::iter::once(model::seed::FIRM_ENTITY_NAME)
        .chain(
            model::seed::RENAMED_FIRM_ENTITIES
                .iter()
                .map(|(former, _)| *former),
        )
        .map(str::to_ascii_lowercase)
        .collect();
    let mut found = Vec::new();
    for (index, line) in contents.lines().enumerate() {
        let normalized = line
            .chars()
            .filter(|character| !matches!(character, '*' | '_' | '`'))
            .collect::<String>()
            .to_ascii_lowercase();
        let normalized = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
        let claim = firms.iter().any(|firm| {
            normalized.contains(&format!("neon law, a practice of {firm}"))
                || normalized.contains(&format!("{firm} (\"neon law\")"))
                || normalized.contains(&format!("{firm} ('neon law')"))
        }) || normalized.contains("trading as neon law")
            || normalized.contains("doing business as neon law")
            || normalized.contains("d/b/a neon law")
            || normalized.trim_matches(|character: char| !character.is_ascii_alphanumeric())
                == "neon law";
        if claim {
            found.push((index + 1, "Neon Law".to_string()));
        }
    }
    found
}

/// Find firm-entity claims in California engagement and closing templates.
/// A corporate suffix is reportable only where the line assigns the lawyer's
/// role to that entity; ordinary references to an entity remain allowed.
fn california_law_firm_entity_claims(contents: &str) -> Vec<usize> {
    let Some(frontmatter) = rules::frontmatter::extract(contents) else {
        return Vec::new();
    };
    if rules::frontmatter::field(frontmatter, "jurisdiction").as_deref() != Some("CA")
        || !matches!(
            rules::frontmatter::field(frontmatter, "kind").as_deref(),
            Some("onboarding" | "offboarding")
        )
    {
        return Vec::new();
    }

    // The firm's name without its entity suffix, so a bare signature heading
    // naming the firm as an LLC (`**Guieb & Shook PLLC**`) is a party claim.
    let firm = model::seed::FIRM_ENTITY_NAME.to_ascii_lowercase();
    let firm_stem = firm
        .rsplit_once(' ')
        .map_or(firm.as_str(), |(stem, _)| stem);
    contents
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let normalized = line
                .chars()
                .filter(|character| !matches!(character, '*' | '_' | '`'))
                .collect::<String>()
                .to_ascii_lowercase();
            let is_llc = normalized.contains(" llc") || normalized.contains(" pllc");
            let heading =
                normalized.trim_matches(|character: char| !character.is_ascii_alphanumeric());
            let is_party_claim = normalized.contains("thank you for choosing")
                || normalized.contains("this letter engages")
                || normalized.contains("confirms that")
                    && normalized.contains("completed its work")
                || heading.strip_prefix(firm_stem).is_some_and(|suffix| {
                    matches!(suffix.trim_start_matches(','), " llc" | " pllc")
                });
            (is_llc && is_party_claim).then_some(index + 1)
        })
        .collect()
}

/// The corporate suffix `rest` opens with — an optional comma, at least one
/// whitespace character, and one of [`CORPORATE_SUFFIXES`] ending at a word
/// boundary — rendered as `, Inc.` or ` PLLC`. `None` when the mark ran into
/// more letters (`Neon Lawyers`), ended the sentence (`Neon Law.`), or was
/// followed by any other word (`Neon Law IP LLC`, `Neon Law helps`).
fn entity_suffix(rest: &str) -> Option<String> {
    let (comma, rest) = match rest.strip_prefix(',') {
        Some(rest) => (",", rest),
        None => ("", rest),
    };
    let trimmed = rest.trim_start();
    if trimmed.len() == rest.len() {
        return None;
    }
    CORPORATE_SUFFIXES.iter().find_map(|suffix| {
        let head = trimmed.get(..suffix.len())?;
        if !head.eq_ignore_ascii_case(suffix) {
            return None;
        }
        let boundary = trimmed[suffix.len()..]
            .chars()
            .next()
            .is_none_or(|next| !next.is_alphanumeric());
        boundary.then(|| format!("{comma} {head}"))
    })
}

/// `Y027` — contract prose names the Firm by role. A compiled Brand's legal
/// name in a skill, `README.md`, `AGENTS.md`, or a Draft is a warning, and a
/// local gate rewrites it. A signature block or From line uses
/// `{{firm.legal_name}}`, which render fills from the Brand declared in
/// `navigator.yaml`. A former spelling of the Firm's legal name
/// ([`model::seed::RENAMED_FIRM_ENTITIES`]) is corrected on every line. A
/// definition or fact that identifies a named entity is
/// left as written. A letter-family Draft (`kind: letter` or
/// `kind: onboarding`) keeps its authored prose — the letter identifies the
/// Firm — and the warning stands: only its signature sections and From lines
/// move to the render binding. `signature_line` knows a fixed list of closing
/// formulas; an unrecognized closing is a known gap whose name line is left
/// as written.
pub const FIRM_ROLE_NAME_CODE: &str = "Y027";

/// Legal names the compiled Brand registry publishes. Longer names precede
/// shorter ones so one name is not rewritten inside another.
fn compiled_firm_legal_names() -> Vec<&'static str> {
    let mut names: Vec<&str> = views::brand::BrandKey::ALL
        .iter()
        .copied()
        .map(|key| {
            key.resolve_branding(&views::brand::DEFAULT_BRANDING)
                .firm
                .legal_entity
        })
        .filter(|name| !name.is_empty())
        .collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    names.dedup();
    names
}

fn states_named_entity_fact(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "conversion",
        "converted",
        "sharehold",
        "services agreement",
        "trademark",
        "common-law mark",
        "common law mark",
        " is now ",
        "renamed",
        "formerly",
        "changed its name",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn defines_the_firm(paragraph: &[&str]) -> bool {
    let normalized = paragraph
        .iter()
        .flat_map(|line| line.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
        .replace(['“', '”', '‘', '’', '\''], "\"");
    [
        "called \"the firm\"",
        "referred to as \"the firm\"",
        "hereinafter \"the firm\"",
        "(\"the firm\")",
    ]
    .iter()
    .any(|definition| normalized.contains(definition))
}

fn line_prints_only_the_name(line: &str, name: &str) -> bool {
    let stripped = line
        .trim()
        .trim_matches(|character| matches!(character, '*' | '_' | '`' | '"' | '\'' | '“' | '”'));
    stripped == name
}

fn from_line(line: &str) -> bool {
    line.trim_start()
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("from:"))
}

/// One flag per line of `contents`: whether the line sits in a paragraph
/// that defines the Firm or states a fact about a named entity. Protect the
/// paragraph so wrapping can separate the name from the definition or fact.
fn named_entity_fact_lines(contents: &str) -> Vec<bool> {
    let lines: Vec<&str> = contents.lines().collect();
    let mut flags = vec![false; lines.len()];
    let mut start = 0;
    while start < lines.len() {
        let end = lines[start..]
            .iter()
            .position(|line| line.trim().is_empty())
            .map_or(lines.len(), |offset| start + offset);
        let paragraph = &lines[start..end];
        if paragraph.iter().any(|line| states_named_entity_fact(line))
            || defines_the_firm(paragraph)
        {
            flags[start..end].fill(true);
        }
        start = end + 1;
    }
    flags
}

fn signature_line(line: &str, section: &mut Option<usize>) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    let heading = lower.trim_start_matches('#');
    let level = lower.len() - heading.len();
    if level > 0 && heading.starts_with(' ') {
        if section.is_some_and(|previous| level <= previous) {
            *section = None;
        }
        if ["signature", "acceptance", "execution"]
            .iter()
            .any(|label| heading.contains(label))
        {
            *section = Some(level);
        }
    }
    let label = lower.trim_matches(['*', '_']);
    if matches!(
        label,
        "sincerely,"
            | "respectfully,"
            | "yours truly,"
            | "very truly yours,"
            | "warm regards,"
            | "kind regards,"
            | "best regards,"
            | "agreed and accepted:"
    ) || label.starts_with("in witness whereof")
    {
        *section = Some(usize::MAX);
    }
    section.is_some()
        || ["by:", "signed by:", "signature:"]
            .iter()
            .any(|prefix| label.starts_with(prefix))
}

/// `line` with every former spelling of a Firm's legal name
/// ([`model::seed::RENAMED_FIRM_ENTITIES`]) corrected to the current one.
/// A misspelled name is corrected everywhere, a fact or a letter's authored
/// prose included; only the correct spelling is ever left as written.
fn respell_former_firm_names(line: &str) -> String {
    model::seed::RENAMED_FIRM_ENTITIES
        .iter()
        .fold(line.to_string(), |text, (former, current)| {
            text.replace(former, current)
        })
}

fn names_a_former_firm_spelling(contents: &str) -> bool {
    model::seed::RENAMED_FIRM_ENTITIES
        .iter()
        .any(|(former, _)| contents.contains(former))
}

fn rewrite_firm_role_line(line: &str, names: &[&str], in_fact: bool, in_signature: bool) -> String {
    let respelled = respell_former_firm_names(line);
    if in_fact {
        return respelled;
    }
    let mut rewritten = respelled.clone();
    for name in names {
        if !rewritten.contains(name) {
            continue;
        }
        let replacement =
            if in_signature || line_prints_only_the_name(&respelled, name) || from_line(line) {
                "{{firm.legal_name}}"
            } else {
                "the Firm"
            };
        rewritten = rewritten.replace(name, replacement);
    }
    rewritten
}

/// Rewritten prose when a compiled Firm name appears as a role, or `None`
/// when all occurrences identify named entities.
fn rewrite_firm_role_prose(contents: &str, names: &[&str]) -> Option<String> {
    if !names.iter().any(|name| contents.contains(name)) && !names_a_former_firm_spelling(contents)
    {
        return None;
    }
    let draft = rules::frontmatter::extract(contents)
        .and_then(|frontmatter| rules::frontmatter::field(frontmatter, "kind"))
        .is_some();
    let facts = named_entity_fact_lines(contents);
    let mut changed = false;
    let mut out = String::with_capacity(contents.len());
    let mut signature_section = None;
    for (index, line) in contents.split_inclusive('\n').enumerate() {
        let (body, newline) = line
            .strip_suffix('\n')
            .map_or((line, ""), |body| (body, "\n"));
        let in_fact = facts.get(index).copied().unwrap_or(false);
        let in_signature = draft && signature_line(body, &mut signature_section);
        let rewritten = rewrite_firm_role_line(body, names, in_fact, in_signature);
        if rewritten != body {
            changed = true;
        }
        out.push_str(&rewritten);
        out.push_str(newline);
    }
    changed.then_some(out)
}

/// A letter-family draft — correspondence the Firm sends to the client —
/// keeps its authored prose: the letter identifies the Firm.
fn letter_family_kind(contents: &str) -> bool {
    let kind = rules::frontmatter::extract(contents)
        .and_then(|frontmatter| rules::frontmatter::field(frontmatter, "kind"));
    matches!(kind.as_deref(), Some("letter" | "onboarding"))
}

/// The letter-family write surface: only signature sections and From lines
/// move to the render binding; authored prose is preserved, except that a
/// former spelling of the Firm's legal name is corrected, so the gate never
/// silently destroys client-facing work product. `None` when nothing would
/// move.
fn rewrite_letter_family_prose(contents: &str, names: &[&str]) -> Option<String> {
    if !names.iter().any(|name| contents.contains(name)) && !names_a_former_firm_spelling(contents)
    {
        return None;
    }
    let facts = named_entity_fact_lines(contents);
    let mut changed = false;
    let mut out = String::with_capacity(contents.len());
    let mut signature_section = None;
    for (index, line) in contents.split_inclusive('\n').enumerate() {
        let (body, newline) = line
            .strip_suffix('\n')
            .map_or((line, ""), |body| (body, "\n"));
        let in_signature = signature_line(body, &mut signature_section);
        if !in_signature && !from_line(body) {
            let respelled = respell_former_firm_names(body);
            changed |= respelled != body;
            out.push_str(&respelled);
            out.push_str(newline);
            continue;
        }
        let in_fact = facts.get(index).copied().unwrap_or(false);
        let rewritten = rewrite_firm_role_line(body, names, in_fact, in_signature);
        changed |= rewritten != body;
        out.push_str(&rewritten);
        out.push_str(newline);
    }
    changed.then_some(out)
}

fn firm_role_findings(path: &Path, contents: &str, rewritten: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (index, (original, revised)) in contents.lines().zip(rewritten.lines()).enumerate() {
        if original != revised {
            findings.push(Finding::at(
                path,
                format!(
                    "{FIRM_ROLE_NAME_CODE}: line {} spells a Firm's legal name; name the Firm by role (\"the Firm\"), or `{{{{firm.legal_name}}}}` where the letter must print it. A local gate rewrites it",
                    index + 1
                ),
            ));
        }
    }
    findings
}

fn apply_firm_role_prose(
    path: &Path,
    contents: &str,
    write_fixes: bool,
    warnings: &mut Vec<Finding>,
) {
    let names = compiled_firm_legal_names();
    let letter_family = letter_family_kind(contents);
    // A letter-family draft separates the write from the warning: the write
    // keeps authored prose and only migrates signature sections and From
    // lines to the render binding, while the warning still names every line
    // that spells a legal name.
    let debranded = rewrite_firm_role_prose(contents, &names);
    let rewritten = if letter_family {
        rewrite_letter_family_prose(contents, &names)
    } else {
        debranded.clone()
    };
    if letter_family {
        if let Some(debranded) = debranded.as_ref() {
            warnings.extend(firm_role_findings(path, contents, debranded));
        }
    }
    let Some(rewritten) = rewritten else {
        return;
    };
    if write_fixes {
        let mut rewritten = rules::SourceFile {
            path: path.to_path_buf(),
            contents: rewritten,
        };
        // A shorter role name can leave an under-packed line after the gate's
        // Markdown pass. Reflow the rewritten file without other prose edits.
        crate::commands::format_markdown_source(&mut rewritten, &|_| {
            vec![Box::new(rules::S102LinePacking::default())]
        });
        match fs::write(path, rewritten.contents) {
            Ok(()) => println!(
                "fixed {}: rewrote a Firm's legal name to the role or `{{{{firm.legal_name}}}}`; commit the rewrite",
                path.display()
            ),
            Err(error) => warnings.push(Finding::at(
                path,
                format!("{FIRM_ROLE_NAME_CODE}: could not rewrite the Firm's legal name: {error}"),
            )),
        }
        return;
    }
    if !letter_family {
        warnings.extend(firm_role_findings(path, contents, &rewritten));
    }
}

fn validate_firm_role_prose(root: &Path, write_fixes: bool, warnings: &mut Vec<Finding>) {
    let mut paths = Vec::new();
    for relative in ["AGENTS.md", "README.md"] {
        let path = root.join(relative);
        if path.is_file() {
            paths.push(path);
        }
    }
    if let Ok(entries) = walkdir(&root.join(".agents/skills")) {
        for path in entries {
            if path.extension().and_then(|extension| extension.to_str()) == Some("md") {
                paths.push(path);
            }
        }
    }
    for path in paths {
        let Ok(contents) = fs::read_to_string(&path) else {
            continue;
        };
        apply_firm_role_prose(&path, &contents, write_fixes, warnings);
    }
}

fn lint_project_template(
    path: &Path,
    rules: &[Box<dyn rules::Rule>],
    write_fixes: bool,
    declared_codes: &mut BTreeMap<String, PathBuf>,
    errors: &mut Vec<Finding>,
    warnings: &mut Vec<Finding>,
) {
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) => {
            errors.push(Finding::at(path, format!("read template: {error}")));
            return;
        }
    };
    let filename = path.file_name().map_or_else(PathBuf::new, PathBuf::from);
    let composed = match super::firm_workspace::compose_project_draft(path, &contents) {
        Ok(composed) => composed,
        Err(error) => {
            errors.push(Finding::at(path, format!("N132: {error:#}")));
            return;
        }
    };
    let source = rules::SourceFile {
        path: filename,
        contents: contents.clone(),
    };
    let expanded = composed.map(|contents| rules::SourceFile {
        path: source.path.clone(),
        contents,
    });
    let expanded = expanded.as_ref().unwrap_or(&source);
    for violation in rules
        .iter()
        .flat_map(|rule| rule.lint(rules::source_for_rule(rule.code(), &source, expanded)))
    {
        let finding = Finding::at(path, format!("{}: {}", violation.code, violation.message));
        if rules::severity_for_code(violation.code) == rules::Severity::Error {
            errors.push(finding);
        } else {
            warnings.push(finding);
        }
    }
    if rules::frontmatter::extract(&contents).is_some_and(|fm| {
        rules::frontmatter::field(fm, "output").map_or_else(
            || {
                rules::frontmatter::field(fm, "kind")
                    .and_then(|kind| rules::Kind::parse(&kind))
                    .is_some_and(|kind| kind.default_output() == "pleading")
            },
            |output| output == "pleading",
        )
    }) {
        // A pleading in the repository is a draft: an incomplete caption
        // warns here and refuses at the final render (LAW-361).
        let caption = super::matter::caption_for(path, &contents).err();
        let office = super::matter::counsel_state_mismatch(path, &contents);
        let margin = super::matter::pleading_margin_warning(&contents);
        for message in caption.into_iter().chain(office).chain(margin) {
            warnings.push(Finding::at(
                path,
                format!("{}: {message}", super::matter::CODE),
            ));
        }
    }
    for (line, spelling) in misnamed_firm_entities(&contents, model::seed::FIRM_ENTITY_NAME) {
        errors.push(Finding::at(
            path,
            format!(
                "{ENTITY_CODE}: line {line} names `{spelling}` as the firm, but the entity of \
                 record is `{}`; a template that gives the mark a corporate suffix must name \
                 the contracting entity exactly",
                model::seed::FIRM_ENTITY_NAME
            ),
        ));
    }
    for (line, spelling) in firm_trade_name_claims(&contents) {
        errors.push(Finding::at(
            path,
            format!(
                "{FIRM_TRADE_NAME_CODE}: line {line} names `{spelling}` as the Firm's trade name; use the Firm's legal entity, `{}`, as the contracting party",
                model::seed::FIRM_ENTITY_NAME
            ),
        ));
    }
    for line in california_law_firm_entity_claims(&contents) {
        errors.push(Finding::at(
            path,
            format!(
                "{CALIFORNIA_LAW_FIRM_ENTITY_CODE}: line {line} names an LLC as the law firm in a California template; name the firm of record, `{}`, or the individual California lawyer",
                model::seed::FIRM_ENTITY_NAME
            ),
        ));
    }
    apply_firm_role_prose(path, &contents, write_fixes, warnings);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    if let Some(first) = declared_codes.insert(stem.to_string(), path.to_path_buf()) {
        errors.push(Finding::at(
            path,
            format!(
                "duplicate template filename stem `{stem}`; first declared in {}",
                first.display()
            ),
        ));
    }
}

/// The one `AGENTS.md` every Project repository carries. Project-specific
/// coordinates belong in `navigator.yaml` and Navigator's live Project row,
/// not in checked-in agent instructions.
const AGENT_CONTRACT_BASE: &str = include_str!("agent_contract.md");

/// Emit the canonical shell for a newly opened Project using resources
/// embedded in this CLI release. No checkout of Navigator is needed. The
/// repository's CI is [`FORGEJO_GATE_WORKFLOW`] and [`FORGEJO_CD_WORKFLOW`].
pub fn emit_scaffold(
    root: &Path,
    code: &str,
    host: &str,
    lawyer_dri: &str,
    client_dri: &str,
) -> anyhow::Result<()> {
    if !model::projects::is_valid_code(code) {
        anyhow::bail!("invalid immutable Project code `{code}`");
    }
    fs::create_dir_all(root)?;
    // The forge-agnostic files — README, .gitignore, navigator.yaml, the
    // onboarding Draft placeholder — are the shared module's bytes, the same
    // set the server commits when it seeds a Project repository.
    let source = project_scaffold::ScaffoldSource {
        code,
        host,
        lawyer_dri,
        client_dri,
        legal_plan: None,
        version: crate::cli_version(),
    };
    let files = [
        ("AGENTS.md".to_string(), AGENT_CONTRACT_BASE.to_string()),
        (
            CLAUDE_SETTINGS.to_string(),
            CLAUDE_SETTINGS_CONTENTS.to_string(),
        ),
    ];
    for (relative, contents) in project_scaffold::canonical_files(&source)
        .into_iter()
        .chain(files)
        .chain(project_scaffold::forgejo_workflow_files())
    {
        restore_canonical(root, &relative, &contents, &mut Vec::new())?;
    }
    emit_synced_skills(root)?;
    if !root.join(".git").exists() {
        let status = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(root)
            .status()
            .context("initialize the generated repository")?;
        if !status.success() {
            anyhow::bail!("git init failed in {}", root.display());
        }
    }
    // The gate owns machine-generated files such as the root .gitignore.
    // Generate those through the same gate used in production.
    let outcome = validate_gate(root, Some(code), true);
    if outcome.errors != 0 {
        anyhow::bail!(
            "generated Project scaffold failed its gate ({} errors)",
            outcome.errors
        );
    }
    Ok(())
}

/// Write Navigator's canonical Agent Skills. The scaffold always writes them;
/// [`repair_skills`] restores a drifted copy and reports what changed.
pub fn emit_synced_skills(root: &Path) -> anyhow::Result<()> {
    for (relative, contents) in project_scaffold::synced_skill_files() {
        restore_canonical(root, &relative, &contents, &mut Vec::new())?;
    }
    Ok(())
}

/// A checkout whose repository was opened with an empty source: a `.git` with
/// nothing tracked, and neither a README nor a manifest. A version bump cannot
/// repair it; the scaffold resume can.
#[must_use]
pub fn is_empty_source(root: &Path) -> bool {
    let has_readme = std::fs::read_dir(root).is_ok_and(|entries| {
        entries
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().starts_with("README"))
    });
    root.join(".git").exists()
        && !root.join(PROJECT_MANIFEST).exists()
        && !has_readme
        && super::lifecycle::git(root, &["ls-files", "--cached"])
            .is_ok_and(|output| output.status.success() && output.stdout.is_empty())
}

/// The refusal for an empty-source checkout, naming the exact command that
/// finishes it, or `None` when the checkout is not one. The code is the last
/// segment of `origin` (the forge path is `<firm>/<code>`), else the
/// directory's name; a placeholder stands in when neither is a Project code.
#[must_use]
pub fn needs_scaffold_resume(root: &Path) -> Option<String> {
    if !is_empty_source(root) {
        return None;
    }
    let from_origin =
        super::lifecycle::git_text(root, &["config", "--local", "--get", "remote.origin.url"])
            .ok()
            .and_then(|url| {
                url.trim_end_matches('/')
                    .rsplit(['/', ':'])
                    .next()
                    .map(|segment| segment.trim_end_matches(".git").to_owned())
            });
    let from_directory = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let code = [from_origin, from_directory]
        .into_iter()
        .flatten()
        .find(|code| model::projects::is_valid_code(code))
        .unwrap_or_else(|| "<project-code>".to_owned());
    let path = root.display().to_string();
    let path = if path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-~+@:=,".contains(c))
    {
        path
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    };
    Some(format!(
        "{} needs scaffold resume: its repository was opened with an empty source (nothing tracked, no \
         README or navigator.yaml). Run `navigator project scaffold --resume {code} --dir {path}` \
         to emit the scaffold and import the source, then retry",
        root.display()
    ))
}

/// Require an existing Project checkout before the skills repair command can
/// write. The Navigator source root and arbitrary folders are refused.
///
/// Restores `AGENTS.md`, Claude permissions, each canonical skill, and both
/// Forgejo workflows to the copy embedded in this CLI release, and removes
/// the GitHub files an earlier release generated ([`GENERATED_GITHUB_FILES`]).
/// Returns the repository-relative paths whose bytes changed. Custom skills
/// and every other Project file stay untouched.
pub fn repair_skills(root: &Path) -> anyhow::Result<Vec<String>> {
    let root = root.canonicalize()?;
    let navigator_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(|path| path.canonicalize().ok());
    anyhow::ensure!(
        navigator_root.as_deref() != Some(root.as_path()),
        "refusing to repair skills in the Navigator repository root"
    );
    anyhow::ensure!(
        root.join(".git").exists(),
        "not an existing Project repository: missing .git"
    );
    if let Some(message) = needs_scaffold_resume(&root) {
        anyhow::bail!("{message}");
    }
    anyhow::ensure!(
        root.join("README.md").is_file(),
        "not an existing Project repository: missing README.md"
    );
    anyhow::ensure!(
        root.join(PROJECT_MANIFEST).is_file(),
        "not an existing Project repository: missing {PROJECT_MANIFEST}"
    );
    let manifest = super::manifest::read(&root).ok_or_else(|| {
        anyhow::anyhow!("not an existing Project repository: invalid {PROJECT_MANIFEST}")
    })?;
    let project_code = manifest.project.as_deref();
    anyhow::ensure!(
        project_code.is_some_and(model::projects::is_valid_code),
        "not an existing Project repository: missing project.name in {PROJECT_MANIFEST}"
    );
    let mut repaired = Vec::new();
    restore_canonical(&root, "AGENTS.md", AGENT_CONTRACT_BASE, &mut repaired)?;
    repair_root_gitignore(&root, &mut repaired)?;
    restore_canonical(
        &root,
        CLAUDE_SETTINGS,
        CLAUDE_SETTINGS_CONTENTS,
        &mut repaired,
    )?;
    for (name, contents) in SYNCED_SKILLS {
        let relative = format!(".agents/skills/{name}/SKILL.md");
        restore_canonical(&root, &relative, contents, &mut repaired)?;
    }
    for (relative, contents) in project_scaffold::forgejo_workflow_files() {
        restore_canonical(&root, &relative, &contents, &mut repaired)?;
    }
    remove_generated_github_files(&root, &mut repaired)?;
    for (name, canonical) in project_scaffold::WORKSPACE_SKILLS {
        if project_scaffold::workspace_skills::MIGRATED_WORKSPACE_SKILLS.contains(name) {
            let published = model::documents::sha256_hex(canonical.as_bytes());
            remove_published_skill(&root, name, &[&published], &mut repaired)?;
        }
    }
    // Firm-practice skills moved to each Firm's own rules; drop the copies Navigator synced.
    for (name, published) in MOVED_TO_FIRM_SKILLS {
        remove_published_skill(&root, name, published, &mut repaired)?;
    }
    for name in RETIRED_SYNCED_SKILLS {
        remove_retired_skill(&root, name, &mut repaired)?;
    }
    Ok(repaired)
}

/// Remove a release copy, named by the SHA-256 of each `published` version,
/// while preserving local edits, links, and companion files.
fn remove_published_skill(
    root: &Path,
    name: &str,
    published: &[&str],
    repaired: &mut Vec<String>,
) -> anyhow::Result<()> {
    let relative = format!(".agents/skills/{name}/SKILL.md");
    let file = root.join(&relative);
    if file.ancestors().take(4).all(|path| {
        path.symlink_metadata()
            .is_ok_and(|metadata| !metadata.is_symlink())
    }) && fs::read(&file)
        .is_ok_and(|bytes| published.contains(&model::documents::sha256_hex(&bytes).as_str()))
    {
        fs::remove_file(&file)?;
        if let Some(directory) = file.parent() {
            let _ = fs::remove_dir(directory);
        }
        repaired.push(relative);
    }
    Ok(())
}

/// Skills this catalog once synced and has since retired (ENG-1075: the
/// Portal's `portal-chrome` and `server`). `sync-skills` deletes each from a
/// Project repository, so dropping a name from [`SYNCED_SKILLS`] retires it
/// fleet-wide rather than leaving a stale copy no gate checks.
/// Skills Navigator once synced into Project checkouts that now live in a
/// Firm's own rules, with the SHA-256 of every published version. A matching
/// copy is a release copy and goes; an edited copy stays.
const MOVED_TO_FIRM_SKILLS: &[(&str, &[&str])] = &[
    (
        "analyze-memo",
        &[
            "bde95dbe0b4c577865eadb987efcffb0cccad05a7c699774007f905dddc05db7",
            "ec5a1f9f894e060420ee1ad765c10be734b71229ea77d807855273d01e1074ed",
        ],
    ),
    (
        "legal-council",
        &[
            "d3e4d5afd00a21c436b34fdba88a659ab2f05544beaef126b2ffb07d4f24134c",
            "d2e3517089c81594981ec7c997583ec6f34db0b5fa7e4272ffb300e9b2fbe8dc",
            "d7ed82583f1422560423badc5db84c282b35792ae47717e8340a69ed1e1fe2cd",
            "f66150fb1e0249ad321e5b328d2a5dad6aaf549ffa94a32a6298cdde731c95ac",
        ],
    ),
    (
        "legal-writing",
        &[
            "1f670ae36d8807ac258e87c953f778917f654f9f1d5a543fecf3fc741c62d90b",
            "94714b9004c286f669a08e0d29c9a4c56619d9ba549c2ee3946671784c0ae453",
            "81d3aed6e0a3d58131c678ebb7c0f1f46f45cf9aedf851e209e2f07a7ec8c0bb",
            "45783b599da42db20b214212978bce80a60916af01b68f2aa60ef890a5f9d31b",
            "3270f5d42799077a7a3a255e5ff8b1672497471b83e0677978d369347a321429",
            "402c7bafb30a42d0b2674b6674434039f983c373e7c56a0339686e46218efc2c",
            "e75bb09a70bf859453b3cb2b1cb48bc9100ced0fbce715829441e92df07df473",
            "0fe9a7a1988f190d5adde01689a691a9e4e2221b7a6a9197102133c103462bcd",
            "798244739ecf336b247d949e15c48c99bb98789b6466e1f12026973eab4f5a8b",
            "55ec397e670d0975d74d2db2b8dd8ea171f9f493be48dac4c3b0b2677c4785d8",
            "fc0a5f33e767b432370b9a08784d4b9ad4cd855eb0b03bd38bdda5767f5f44ae",
        ],
    ),
    (
        "opposing-communication-review",
        &[
            "8f2dbf12767903b2e951fe8f6d829a30490331a64607b58335bbb101f2939287",
            "fcf46fbbd01f090d4ae0e779b1e5ec1c79e3b0747cd5dea79183732c80415f2f",
            "938a935060b3e2ab14ee6933c0c24ef52a5d264d4b44c090d7eb2c7d7b95d9d4",
        ],
    ),
];

const RETIRED_SYNCED_SKILLS: &[&str] = &["portal-chrome", "server"];

/// Delete `.agents/skills/<name>/` when its `SKILL.md` is a synced copy: it
/// names itself `name` in its frontmatter and says its canonical copy lives in
/// Navigator. A Project's own skill that happens to share the name is left
/// alone.
fn remove_retired_skill(root: &Path, name: &str, removed: &mut Vec<String>) -> anyhow::Result<()> {
    let relative = format!(".agents/skills/{name}");
    let directory = root.join(&relative);
    let Ok(contents) = fs::read_to_string(directory.join("SKILL.md")) else {
        return Ok(());
    };
    let normalized = contents.split_whitespace().collect::<Vec<_>>().join(" ");
    let names_itself = contents
        .lines()
        .any(|line| line.trim() == format!("name: {name}"));
    if names_itself && normalized.contains("this canonical copy lives in Navigator's own") {
        fs::remove_dir_all(&directory)?;
        removed.push(relative);
    }
    Ok(())
}

/// The GitHub files an earlier release generated in every Project repository,
/// each with a test that recognizes the generated copy. [`repair_skills`]
/// deletes a recognized copy; a hand-written file at the same path stays for
/// the gate to report.
/// A generated path and the test that recognizes its generated bytes.
type GeneratedFile = (&'static str, fn(&str) -> bool);

const GENERATED_GITHUB_FILES: &[GeneratedFile] = &[
    (".github/CODEOWNERS", |contents| {
        contents == "# CODEOWNERS\n\n* @shicholas\n"
    }),
    (".github/workflows/ci.yml", calls_navigator_workflow),
    (".github/workflows/cd.yml", calls_navigator_workflow),
    (".github/workflows/gate.yml", calls_navigator_workflow),
    (".github/workflows/publish.yml", calls_navigator_workflow),
    (".github/workflows/automerge.yml", |contents| {
        contents.starts_with("name: automerge\n") && contents.contains("enable-automerge:")
    }),
];

/// Whether a workflow is a thin caller of Navigator's reusable Project gate
/// or publish workflow.
fn calls_navigator_workflow(contents: &str) -> bool {
    contents.contains("/.github/workflows/project-gate.yml@")
        || contents.contains("/.github/workflows/project-publish.yml@")
}

/// Delete each recognized [`GENERATED_GITHUB_FILES`] copy, then the
/// `.github/workflows/` and `.github/` directories when that leaves them empty.
fn remove_generated_github_files(root: &Path, removed: &mut Vec<String>) -> anyhow::Result<()> {
    for (relative, generated) in GENERATED_GITHUB_FILES {
        let path = root.join(relative);
        if fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file())
            && fs::read_to_string(&path).is_ok_and(|contents| generated(&contents))
        {
            fs::remove_file(&path)?;
            removed.push((*relative).to_string());
        }
    }
    for directory in [".github/workflows", GITHUB_DIRECTORY] {
        let path = root.join(directory);
        if fs::read_dir(&path).is_ok_and(|mut entries| entries.next().is_none()) {
            fs::remove_dir(&path)?;
        }
    }
    Ok(())
}

/// Write `contents` to `relative` when the file is missing or different.
/// `relative` is a fixed canonical path, the same set [`emit_synced_skills`]
/// writes, plus `AGENTS.md`.
fn restore_canonical(
    root: &Path,
    relative: &str,
    contents: &str,
    repaired: &mut Vec<String>,
) -> anyhow::Result<()> {
    let path = root.join(relative);
    let parent = path
        .parent()
        .filter(|parent| parent.starts_with(root))
        .context("refusing to repair a path outside the Project repository")?;
    fs::create_dir_all(parent)?;
    let bytes = contents.as_bytes();
    if fs::read(&path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    fs::write(&path, bytes)?;
    repaired.push(relative.to_string());
    Ok(())
}

/// The required check is named by the gate tests and by Forgejo deployment
/// fixtures; no production path re-derives it.
#[cfg(test)]
pub use project_scaffold::FORGEJO_REQUIRED_CHECK;
/// The gate and publish workflows every Project repository carries. The canonical bytes live in
/// `project-scaffold` so this CLI's scaffold and the server-side repository
/// seeding write the same workflow.
pub use project_scaffold::{FORGEJO_CD_WORKFLOW, FORGEJO_GATE_WORKFLOW};

#[cfg(test)]
mod tests {
    #[test]
    fn every_headless_import_root_is_admitted_by_the_project_gate() {
        for root in rules::source_archive::HEADLESS_ROOTS {
            assert!(
                super::ALLOWED_ROOTS.contains(root),
                "{root} is importable but the gate would refuse it"
            );
        }
    }

    use super::{
        apply_firm_role_prose, blueprint_selection, california_law_firm_entity_claims,
        compiled_firm_legal_names, emit_scaffold, firm_trade_name_claims, lint_project_template,
        misnamed_firm_entities, missing_root_gitignore_lines, repair_root_gitignore, repair_skills,
        repository_name, rewrite_firm_role_prose, rewrite_letter_family_prose, signature_line,
        validate_agent_contract, validate_client_visibility, validate_documents_gitignore,
        validate_gate, validate_layout, validate_skills, validate_templates, Finding,
        LayoutOutcome, AGENT_CONTRACT_BASE, ALLOWED_ROOTS, CLAUDE_SETTINGS,
        CLAUDE_SETTINGS_CONTENTS, DRAFT_DIRECTORY, ENTITY_CODE, FIRM_TRADE_NAME_CODE,
        FORGEJO_CD_WORKFLOW, FORGEJO_GATE_WORKFLOW, PROJECT_MANIFEST, RETIRED_SYNCED_SKILLS,
        ROOT_GITIGNORE, SYNCED_SKILLS, TEMPLATE_DIRECTORY,
    };
    use super::{tracked_file_admitted, validate_tracked_files, CANONICAL_GITATTRIBUTES};
    use std::fs;
    use std::path::{Path, PathBuf};

    /// The warnings `validate_layout` reports for one checkout.
    fn layout_warnings(root: &Path) -> Vec<String> {
        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings: Vec<Finding> = Vec::new();
        validate_layout(root, &mut errors, &mut warnings);
        warnings
            .into_iter()
            .map(|warning| warning.message)
            .collect()
    }

    /// The smallest checkout `validate_layout` accepts, so a test adding one
    /// file measures that file and nothing else.
    fn scaffold_minimal(root: &Path) {
        std::fs::write(root.join("README.md"), "# fixture\n").unwrap();
        for (relative, contents) in project_scaffold::forgejo_workflow_files() {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        std::fs::write(root.join("AGENTS.md"), AGENT_CONTRACT_BASE).unwrap();
        std::fs::create_dir_all(root.join(".claude")).unwrap();
        std::fs::write(root.join(CLAUDE_SETTINGS), CLAUDE_SETTINGS_CONTENTS).unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success(), "git init failed in {}", root.display());
    }

    fn layout_findings(root: &Path) -> Vec<String> {
        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings = Vec::new();
        validate_layout(root, &mut errors, &mut warnings);
        errors.into_iter().map(|error| error.message).collect()
    }

    #[test]
    fn repository_name_prefers_the_explicit_coordinate() {
        assert_eq!(
            repository_name(Path::new("/tmp/renamed"), Some("org/example")),
            "example"
        );
    }

    #[test]
    fn repository_name_uses_github_repository_before_the_manifest() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::repository_name_uses_github_repository_before_the_manifest"
        )) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(PROJECT_MANIFEST),
            "project: acme\nhost: www.neonlaw.com\n",
        )
        .unwrap();
        std::env::set_var("GITHUB_REPOSITORY", "org/from-ci");
        assert_eq!(repository_name(dir.path(), None), "from-ci");
    }

    /// With no usable CI name and no declared Project, the folder names itself.
    #[test]
    fn repository_name_falls_back_to_the_folder() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::repository_name_falls_back_to_the_folder"
        )) {
            return;
        }
        std::env::set_var("GITHUB_REPOSITORY", "org/");
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("sample-estate");
        std::fs::create_dir(&checkout).unwrap();
        for contents in ["host: www.neonlaw.com\n", "project: [\n"] {
            std::fs::write(checkout.join(PROJECT_MANIFEST), contents).unwrap();
            assert_eq!(repository_name(&checkout, None), "sample-estate");
        }
        assert_eq!(repository_name(Path::new("/"), None), "<unknown>");
    }

    #[test]
    fn repository_name_uses_the_manifest_when_github_is_unset() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::repository_name_uses_the_manifest_when_github_is_unset"
        )) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(PROJECT_MANIFEST),
            "project: acme\nhost: www.neonlaw.com\n",
        )
        .unwrap();
        std::env::remove_var("GITHUB_REPOSITORY");
        assert_eq!(repository_name(dir.path(), None), "acme");
    }

    #[test]
    fn a_licence_at_the_root_is_outside_the_layout() {
        for name in ["LICENSE.md", "LICENSE", "LICENSE-APACHE-2", "LICENSE-MIT"] {
            assert!(
                !ALLOWED_ROOTS.contains(&name),
                "{name} is not a Project repository root"
            );
        }
    }

    #[test]
    fn gitattributes_at_the_root_is_part_of_the_layout() {
        assert!(ALLOWED_ROOTS.contains(&".gitattributes"));
    }

    /// Six Project repositories declare their Project in a root manifest. The
    /// layout gate refused it, which is why the pinned action had to be pulled
    /// from every one of their gates.
    #[test]
    fn the_project_manifest_is_part_of_the_layout() {
        assert!(ALLOWED_ROOTS.contains(&"navigator.yaml"));
    }

    /// `seeds/` is where a Project repository's `navigator site import` documents
    /// belong. Refusing it left nowhere in the layout for real actors a
    /// matter names, and `fixtures/` is the wrong root: a fixture is invented
    /// or firm-owned, while a seed document is the input to a production
    /// write.
    #[test]
    fn the_seed_directory_is_part_of_the_layout() {
        assert!(ALLOWED_ROOTS.contains(&"seeds"));
    }

    #[test]
    fn a_checkout_carrying_seeds_has_no_layout_finding() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::create_dir_all(root.path().join("seeds")).unwrap();
        std::fs::write(
            root.path().join("seeds/Person.yaml"),
            "lookup_fields:\n  - email\nrecords: []\n",
        )
        .unwrap();

        assert_eq!(layout_findings(root.path()), Vec::<String>::new());
    }

    #[test]
    fn a_checkout_carrying_a_trademark_application_has_no_layout_finding() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::create_dir_all(root.path().join("trademarks")).unwrap();
        std::fs::write(
            root.path().join("trademarks/examplemark.yaml"),
            "mark:\n  text: EXAMPLEMARK\n  type: standard_characters\n",
        )
        .unwrap();

        assert_eq!(layout_findings(root.path()), Vec::<String>::new());
    }

    #[test]
    fn a_checkout_carrying_the_manifest_has_no_layout_finding() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::write(
            root.path().join("navigator.yaml"),
            "host: www.neonlaw.com\nproject: acme\n",
        )
        .unwrap();

        assert_eq!(layout_findings(root.path()), Vec::<String>::new());
    }

    #[test]
    fn a_checkout_without_agents_md_is_refused() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::remove_file(root.path().join("AGENTS.md")).unwrap();
        let found = layout_findings(root.path());
        assert!(
            found
                .iter()
                .any(|finding| finding.contains("missing required AGENTS.md")),
            "{found:?}"
        );
    }

    /// The generator and the gate have to agree on the bytes, or the check is
    /// theatre: a freshly scaffolded repository must be clean under the very
    /// rule that reads the file `scaffold` just wrote.
    #[test]
    fn the_scaffolded_contract_is_the_canonical_shared_file() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        assert_eq!(
            fs::read_to_string(root.path().join("AGENTS.md")).unwrap(),
            AGENT_CONTRACT_BASE
        );
        let warnings = layout_warnings(root.path());
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn a_fresh_scaffold_routes_pdf_work_product_through_notation() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        let contract = fs::read_to_string(root.path().join("AGENTS.md")).unwrap();
        assert!(contract.contains("Author new work-product PDFs in a Draft"));
        assert!(contract.contains("`navigator notation pdf`"));
        assert!(contract.contains("form Notation pinned to the exact blank"));
        let guide = include_str!("../../../docs/notation-authoring.md");
        assert!(guide.contains("Author new work-product PDFs through the Notation renderer"));
    }

    /// The drift this catches is the quiet kind: the contract still *reads*
    /// correctly and still names the feedback destination, so every check that
    /// existed before this one passes. Only the byte comparison notices that
    /// one repository now tells an agent something slightly different from the
    /// other eighteen.
    #[test]
    fn a_reworded_contract_is_reported_as_an_error() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        let reworded = AGENT_CONTRACT_BASE.replace(
            "When Navigator's CLI is missing or wrong, open a Linear issue on the Lawyers team",
            "When Navigator's CLI is missing or wrong, just work around it",
        );
        std::fs::write(root.path().join("AGENTS.md"), reworded).unwrap();

        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings = Vec::new();
        validate_layout(root.path(), &mut errors, &mut warnings);
        assert!(
            errors
                .iter()
                .any(|finding| finding.path.ends_with("AGENTS.md")
                    && finding.message.contains("canonical contract")),
            "{errors:?}"
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    /// Any hand-written contract is drift, including one that omits the
    /// canonical feedback and safety guidance.
    #[test]
    fn a_contract_without_the_canonical_content_is_refused() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::write(root.path().join("AGENTS.md"), "# Working in acme\n").unwrap();

        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings = Vec::new();
        validate_layout(root.path(), &mut errors, &mut warnings);
        assert!(
            errors
                .iter()
                .any(|finding| finding.message.contains("canonical contract")),
            "{errors:?}"
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    /// `AGENTS.md` is the contract, so a `CLAUDE.md` beside it is a retired
    /// mirror rather than a second copy to keep in sync. Refusing it by name —
    /// not as one more anonymous unenumerated root — is what tells the person
    /// reading CI which file to delete and which one survives.
    #[test]
    fn a_claude_md_is_refused_as_a_retired_mirror() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::write(root.path().join("CLAUDE.md"), "AGENTS.md").unwrap();

        // Asserted on the path as well as the message: the message alone would
        // not say which file carried the finding, and the path alone would keep
        // passing if `CLAUDE.md` fell back to the generic unenumerated-root
        // wording this test exists to replace.
        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings = Vec::new();
        validate_layout(root.path(), &mut errors, &mut warnings);
        assert!(
            errors
                .iter()
                .any(|finding| finding.path.ends_with("CLAUDE.md")
                    && finding.message.contains("retired agent-instruction mirror")
                    && finding
                        .message
                        .contains("`AGENTS.md` is the whole contract")),
            "{errors:?}"
        );
    }

    /// `blobs/` holds pointers only: stray bytes there are refused, and key
    /// material is refused wherever it sits.
    #[test]
    fn stray_bytes_under_blobs_and_key_material_are_refused() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::create_dir_all(root.path().join("blobs")).unwrap();
        std::fs::write(root.path().join("blobs/stray.pdf"), b"%PDF-synthetic").unwrap();
        std::fs::write(root.path().join("blobs/signing.pem"), b"synthetic").unwrap();
        let status = std::process::Command::new("git")
            .args(["add", "--all"])
            .current_dir(root.path())
            .status()
            .unwrap();
        assert!(status.success());

        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings = Vec::new();
        validate_layout(root.path(), &mut errors, &mut warnings);
        let at = |name: &str, message: &str| {
            errors
                .iter()
                .any(|finding| finding.path.ends_with(name) && finding.message.contains(message))
        };
        assert!(
            at("blobs/stray.pdf", "holds only `*.yaml` document pointers"),
            "{errors:?}"
        );
        assert!(
            at("blobs/stray.pdf", "legal documents and rendered output"),
            "{errors:?}"
        );
        assert!(at("blobs/signing.pem", "credential material"), "{errors:?}");
    }

    /// A committed `.claude/` or `.codex/` is the same mirror one directory
    /// deep, and it is the half that used to pass: nothing checked a path below
    /// its first component against [`ALLOWED_ROOTS`], so a mirrored `skills/`
    /// was admitted in full while a root `CLAUDE.md` was refused.
    #[test]
    fn a_committed_mirror_directory_is_refused_once() {
        for mirror in [".claude", ".codex"] {
            let root = tempfile::tempdir().unwrap();
            scaffold_minimal(root.path());
            let path = root.path().join(mirror).join("skills/council");
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("SKILL.md"), "# mirror\n").unwrap();
            let status = std::process::Command::new("git")
                .args(["add", "--all"])
                .current_dir(root.path())
                .status()
                .unwrap();
            assert!(status.success(), "git add failed");

            let mut errors: Vec<Finding> = Vec::new();
            let mut warnings = Vec::new();
            validate_layout(root.path(), &mut errors, &mut warnings);
            let mirrored: Vec<&Finding> = errors
                .iter()
                .filter(|finding| finding.message.contains("retired agent-instruction mirror"))
                .collect();
            assert_eq!(
                mirrored.len(),
                1,
                "one directory to delete, not one finding per skill: {errors:?}"
            );
            assert!(mirrored[0].path.ends_with(mirror), "{mirrored:?}");
            assert!(
                mirrored[0].message.contains(".agents/skills/"),
                "the finding must name the canonical catalog: {mirrored:?}"
            );
        }
    }

    /// A developer's own ignored `.claude/` state remains outside the gate.
    #[test]
    fn an_ignored_claude_directory_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::write(root.path().join(".gitignore"), ".claude/\n").unwrap();
        std::fs::create_dir_all(root.path().join(".claude/worktrees")).unwrap();
        std::fs::write(root.path().join(".claude/settings.json"), "{}\n").unwrap();

        let found = layout_findings(root.path());
        assert!(
            !found
                .iter()
                .any(|message| message.contains("retired agent-instruction mirror")),
            "{found:?}"
        );
    }

    #[test]
    fn only_root_claude_settings_is_allowed_and_it_must_be_canonical() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        fs::create_dir_all(root.path().join(".claude")).unwrap();
        fs::write(
            root.path().join(".claude/settings.json"),
            CLAUDE_SETTINGS_CONTENTS,
        )
        .unwrap();
        let findings = layout_findings(root.path());
        assert!(findings.is_empty(), "{findings:?}");

        fs::write(root.path().join(".claude/settings.json"), "{}\n").unwrap();
        assert!(layout_findings(root.path())
            .iter()
            .any(|finding| finding.contains("canonical email-send denial policy")));

        fs::write(
            root.path().join(".claude/settings.json"),
            CLAUDE_SETTINGS_CONTENTS,
        )
        .unwrap();
        fs::write(root.path().join(".claude/CLAUDE.md"), "instructions\n").unwrap();
        assert!(layout_findings(root.path())
            .iter()
            .any(|finding| finding.contains("retired agent-instruction mirror")));
    }

    /// A mirror inside an application directory is the same mirror. The root
    /// is where one is written by hand today, but `apps/<app>/` is a whole
    /// workspace with its own tooling, and a rule that reads only the root is
    /// one an application walks around.
    #[test]
    fn a_mirror_inside_an_application_is_refused_where_it_sits() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        let application = root.path().join("apps/portal");
        std::fs::create_dir_all(&application).unwrap();
        std::fs::write(application.join("CLAUDE.md"), "AGENTS.md").unwrap();

        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings = Vec::new();
        validate_layout(root.path(), &mut errors, &mut warnings);
        assert!(
            errors
                .iter()
                .any(|finding| finding.path.ends_with("apps/portal/CLAUDE.md")
                    && finding.message.contains("retired agent-instruction mirror")),
            "the finding is anchored where the mirror sits, not at the root: {errors:?}"
        );
    }

    /// The catalog that survives is still accepted: this is a rename of the
    /// mirror check, not a refusal of agent tooling.
    #[test]
    fn the_canonical_agents_directory_is_not_a_retired_mirror() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        let path = root.path().join(".agents/skills/council");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("SKILL.md"), "# council\n").unwrap();

        let found = layout_findings(root.path());
        assert!(found.is_empty(), "{found:?}");
    }

    /// Synced skills are copied into Project repositories that do not carry
    /// Navigator's `docs/` tree. A relative link that only resolves here
    /// becomes `M057` the moment `project gate` scans `.agents/`.
    #[test]
    fn synced_skills_resolve_relative_links_outside_navigator() {
        use rules::{M057RelativeLinkResolves, Rule, SourceFile};

        // Every synced skill lands together, so a link from one synced skill
        // to a sibling resolves; only a path outside the set is Navigator-only.
        let root = tempfile::tempdir().unwrap();
        for (name, contents) in SYNCED_SKILLS {
            let path = root
                .path()
                .join(".agents/skills")
                .join(name)
                .join("SKILL.md");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
        }
        for (name, contents) in SYNCED_SKILLS {
            let path = root
                .path()
                .join(".agents/skills")
                .join(name)
                .join("SKILL.md");
            let violations = M057RelativeLinkResolves.lint(&SourceFile {
                path: path.clone(),
                contents: (*contents).to_string(),
            });
            assert!(
                violations.is_empty(),
                "{name} still points at a Navigator-only path: {violations:?}"
            );
        }
    }

    /// ENG-870: a synced skill's documented `navigator …` invocation must
    /// resolve against *this build's* live clap tree, checked here — in
    /// Navigator's own test suite — rather than only when `project gate`
    /// happens to run inside a Project repository that carries the synced
    /// copy. That gap is exactly how a retired verb (`project repository
    /// sync-skills`, `project repository deliver`) survived in synced
    /// skill text after the command it named was removed: the caller lived
    /// in a Project repository, "not searchable from the Navigator
    /// checkout" (ENG-870's own words) — until now.
    #[test]
    fn every_synced_skill_documents_only_commands_that_resolve() {
        let tree = crate::navigator_command();
        for (name, contents) in SYNCED_SKILLS {
            assert!(
                contents.contains("Find the term first"),
                "synced skill `{name}` must point Project contributors to glossary guidance"
            );
            let found = crate::projects::cli_docs::unresolved_invocations(contents, &tree);
            assert!(
                found.is_empty(),
                "synced skill `{name}` documents a command that does not resolve: {found:?}"
            );
        }
    }

    #[test]
    fn workspace_skill_repair_retires_the_canonical_copy_and_preserves_local_shadows() {
        let root = tempfile::tempdir().unwrap();
        emit_scaffold(
            root.path(),
            "matter-one",
            "www.neonlaw.com",
            "lawyer@example.com",
            "client@example.com",
        )
        .unwrap();
        let old_dir = root.path().join(".agents/skills/case-timeline");
        let custom_dir = root.path().join(".agents/skills/record-search");
        assert!(!old_dir.exists());
        assert!(!custom_dir.exists());
        for dir in [&old_dir, &custom_dir] {
            fs::create_dir_all(dir).unwrap();
        }
        let (_, canonical) = project_scaffold::WORKSPACE_SKILLS
            .iter()
            .find(|(name, _)| *name == "case-timeline")
            .unwrap();
        fs::write(old_dir.join("SKILL.md"), canonical).unwrap();
        fs::write(custom_dir.join("SKILL.md"), "Local review procedure\n").unwrap();
        repair_skills(root.path()).unwrap();
        assert!(!old_dir.join("SKILL.md").exists());
        assert_eq!(
            fs::read_to_string(custom_dir.join("SKILL.md")).unwrap(),
            "Local review procedure\n"
        );
        let mut findings = Vec::new();
        validate_skills(root.path(), &mut findings);
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn working_notes_is_synced_and_preserves_handoff_state() {
        let (_, canonical) = SYNCED_SKILLS
            .iter()
            .find(|(name, _)| *name == "working-notes")
            .expect("working-notes is a synced skill");
        for required in [
            "notes/HANDOFF-<topic>.md.local",
            "near compaction",
            "never append a contradiction",
            "## Plan",
            "## Files",
            "## Drafts waiting",
            "## Deadlines",
            "## Reminders",
            "## Open items",
            "absolute dates with a time zone",
            "Navigator Communication",
            "delete the note",
        ] {
            assert!(canonical.contains(required), "skill must name `{required}`");
        }
        assert!(AGENT_CONTRACT_BASE.contains(".agents/skills/working-notes/SKILL.md"));
    }

    #[test]
    fn working_notes_syncs_exactly_and_the_gate_refuses_drift() {
        let root = tempfile::tempdir().unwrap();
        super::emit_synced_skills(root.path()).unwrap();
        let path = root.path().join(".agents/skills/working-notes/SKILL.md");
        let canonical = include_str!("../../../.agents/skills/working-notes/SKILL.md");
        assert_eq!(fs::read_to_string(&path).unwrap(), canonical);
        let mut findings = Vec::new();
        validate_skills(root.path(), &mut findings);
        assert!(findings.is_empty(), "{findings:?}");
        fs::write(&path, format!("{canonical}drift\n")).unwrap();
        validate_skills(root.path(), &mut findings);
        assert_eq!(findings.len(), 1);
        assert_eq!(
            findings[0].message,
            "synced skill `working-notes` has drifted from the canonical copy"
        );
    }

    /// LAW-126: the fleet's `deadline` skill writes through the Deadline verbs,
    /// keeps reminders in the private channel, and never computes a date.
    #[test]
    fn deadline_is_synced_and_records_through_project_deadline() {
        let (_, canonical) = SYNCED_SKILLS
            .iter()
            .find(|(name, _)| *name == "deadline")
            .expect("deadline is a synced skill");
        for expected in [
            "navigator project deadline list",
            "navigator project deadline create",
            "navigator project deadline update",
            "navigator project deadline complete",
            "navigator project deadline cancel",
            "navigator glossary show \"Deadline\"",
            "private_slack_channel",
            "--client-lead-days",
            "Never compute court days",
            "Court appearance registration is separate",
        ] {
            assert!(canonical.contains(expected), "skill must name `{expected}`");
        }
        assert!(
            !canonical.contains("shared_slack_channel"),
            "a deadline reminder never goes to the client-shared channel"
        );
    }

    /// LAW-133: the fleet's `case-timeline` skill keeps the case record as
    /// Docket Entries through the docket verbs, hands dates to the deadline
    /// skill, and never keeps a memo.
    #[test]
    fn case_timeline_is_synced_and_records_through_project_docket() {
        let (_, canonical) = project_scaffold::WORKSPACE_SKILLS
            .iter()
            .find(|(name, _)| *name == "case-timeline")
            .expect("case-timeline is a synced skill");
        for expected in [
            "navigator project docket list",
            "navigator project docket add",
            "navigator project docket link-document",
            "navigator project docket retitle",
            "navigator project docket supersede",
            "navigator project docket ingest",
            "navigator glossary show \"Docket Entry\"",
            "--scheduled-on",
            "--dry-run",
            "A hearing is a Docket Entry",
            "Do not write a memo",
            "navigator project communication create",
            "Communications stay server-only",
            "Entry only when its Document is client-visible",
            "a deadline only when it has a client lead time",
        ] {
            assert!(canonical.contains(expected), "skill must name `{expected}`");
        }
        assert!(
            !canonical.contains("kind: memo"),
            "the timeline is never a memo document"
        );
    }

    /// LAW-94: the fleet's `case-downloader` skill files an Authority through
    /// the one current verb, and a repository carrying a drifted copy is
    /// refused like any other synced skill.
    #[test]
    fn case_downloader_is_synced_and_files_authorities_through_project_sync() {
        let (_, canonical) = SYNCED_SKILLS
            .iter()
            .find(|(name, _)| *name == "case-downloader")
            .expect("case-downloader is a synced skill");
        for expected in [
            "navigator project sync",
            "navigator site authorities create",
            "navigator site authorities update",
            ".authority.yaml",
            "documents/cases/",
            "documents/rules/",
            "SHA256SUMS",
            "analyzeLaw",
            "get_case_pdf",
        ] {
            assert!(canonical.contains(expected), "skill must name `{expected}`");
        }
        for retired in [
            "hudson site sync",
            "hudson site pull",
            "hudson site authorities",
        ] {
            assert!(
                !canonical.contains(retired),
                "skill still names `{retired}`"
            );
        }

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(".agents/skills/case-downloader/SKILL.md");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("{canonical}drift\n")).unwrap();
        let mut findings = Vec::new();
        validate_skills(root.path(), &mut findings);
        assert!(
            findings.iter().any(|f| f.message
                == "synced skill `case-downloader` has drifted from the canonical copy"),
            "{findings:?}"
        );
    }

    #[test]
    fn project_setup_skill_is_synced_and_uses_current_commands() {
        let (_, canonical) = SYNCED_SKILLS
            .iter()
            .find(|(name, _)| *name == "project-setup")
            .expect("project-setup is a synced skill");
        for required in [
            "navigator project scaffold",
            "navigator project setup <code>",
            "navigator project doctor --project <code>",
            "navigator project gate",
        ] {
            assert!(canonical.contains(required), "skill must name `{required}`");
        }
        for retired in [
            "copy them from Navigator",
            "gcloud iam",
            "ops application publisher",
            "WIF_PROVIDER",
            "queued",
        ] {
            assert!(
                !canonical.contains(retired),
                "skill must not direct `{retired}`"
            );
        }
    }

    /// ENG-870 named this doc specifically: it still documented the
    /// retired `hudson site document verify` after that verb moved onto
    /// `navigator project gate --check`.
    #[test]
    fn project_repositories_doc_documents_only_commands_that_resolve() {
        let tree = crate::navigator_command();
        let contents = include_str!("../../../docs/project-repositories.md");
        let found = crate::projects::cli_docs::unresolved_invocations(contents, &tree);
        assert!(
            found.is_empty(),
            "docs/project-repositories.md documents a command that does not resolve: {found:?}"
        );
    }

    /// An older `AGENTS.md` fails the gate, `sync-skills` restores the embedded
    /// contract, and a Project's own skill is left in place.
    #[test]
    fn an_old_contract_fails_the_gate_until_sync_skills_restores_it() {
        let root = tempfile::tempdir().unwrap();
        emit_scaffold(
            root.path(),
            "matter-one",
            "www.neonlaw.com",
            "lawyer@example.com",
            "client@example.com",
        )
        .unwrap();
        let custom = root.path().join(".agents/skills/custom/SKILL.md");
        fs::create_dir_all(custom.parent().unwrap()).unwrap();
        fs::write(&custom, "# custom skill\n").unwrap();
        fs::write(root.path().join("AGENTS.md"), "# older project contract\n").unwrap();

        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        validate_agent_contract(root.path(), &mut errors, &mut warnings);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].message.contains(&format!(
                "canonical contract embedded in Navigator CLI {}",
                crate::cli_version()
            )),
            "{errors:?}"
        );
        assert!(
            errors[0]
                .message
                .contains("navigator project repository sync-skills"),
            "{errors:?}"
        );
        assert!(validate_gate(root.path(), Some("matter-one"), false).errors > 0);

        let repaired = repair_skills(root.path()).unwrap();
        assert!(repaired.contains(&"AGENTS.md".to_string()), "{repaired:?}");
        assert_eq!(
            fs::read_to_string(root.path().join("AGENTS.md")).unwrap(),
            AGENT_CONTRACT_BASE
        );
        assert_eq!(fs::read(&custom).unwrap(), b"# custom skill\n");
        assert_eq!(
            validate_gate(root.path(), Some("matter-one"), false).errors,
            0
        );
        assert!(repair_skills(root.path()).unwrap().is_empty());
    }

    #[test]
    fn agents_md_must_match_the_canonical_contract() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::write(root.path().join("AGENTS.md"), "# Working in acme\n").unwrap();
        let found = layout_findings(root.path());
        assert!(
            found
                .iter()
                .any(|finding| finding.contains("canonical contract")),
            "{found:?}"
        );
    }

    #[test]
    fn claude_settings_deny_email_delivery_and_preserve_draft_creation() {
        let settings: serde_json::Value =
            serde_json::from_str(CLAUDE_SETTINGS_CONTENTS).expect("valid Claude settings JSON");
        let denied = settings["permissions"]["deny"]
            .as_array()
            .expect("deny list");
        let denied: Vec<&str> = denied
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert_eq!(
            denied,
            [
                "mcp__*__send_message",
                "mcp__*__send_draft",
                "mcp__*__reply",
                "mcp__*__forward",
                "mcp__codex_apps__gmail_send*",
                "mcp__codex_apps__gmail_reply*",
                "mcp__codex_apps__gmail_forward*"
            ]
        );
        // Claude Code globs `*` over any run of characters, including the
        // connector's server segment (a UUID in the desktop app).
        let glob = |rule: &str, tool: &str| {
            let mut parts = rule.split('*');
            let first = parts.next().unwrap_or_default();
            let Some(mut rest) = tool.strip_prefix(first) else {
                return false;
            };
            let parts: Vec<&str> = parts.collect();
            let Some((last, middle)) = parts.split_last() else {
                return rest.is_empty();
            };
            for part in middle {
                match rest.find(part) {
                    Some(at) => rest = &rest[at + part.len()..],
                    None => return false,
                }
            }
            rest.ends_with(last)
        };
        assert!(glob("mail", "mail") && !glob("mail", "mails"));
        assert!(!glob("mcp__*", "gmail") && !glob("a*b*c", "a-c"));
        let matches = |tool: &str| denied.iter().any(|rule| glob(rule, tool));
        for blocked in [
            "mcp__claude_ai_Gmail__send_message",
            "mcp__claude_ai_Gmail__send_draft",
            "mcp__claude_ai_Gmail__reply",
            "mcp__claude_ai_Gmail__forward",
            "mcp__749f0d2d-8707-4882-911c-d98a553a3925__send_message",
            "mcp__749f0d2d-8707-4882-911c-d98a553a3925__reply",
            "mcp__749f0d2d-8707-4882-911c-d98a553a3925__forward",
            "mcp__codex_apps__gmail_send_email",
            "mcp__codex_apps__gmail_send_draft",
            "mcp__codex_apps__gmail_reply_email",
            "mcp__codex_apps__gmail_forward_emails",
        ] {
            assert!(matches(blocked), "delivery tool remains enabled: {blocked}");
        }
        for allowed in [
            "mcp__claude_ai_Gmail__create_draft",
            "mcp__claude_ai_Gmail__update_draft",
            "mcp__claude_ai_Gmail__list_drafts",
            "mcp__claude_ai_Gmail__get_thread",
            "mcp__claude_ai_Gmail__search_threads",
            "mcp__749f0d2d-8707-4882-911c-d98a553a3925__create_draft",
            "mcp__claude_ai_Slack__slack_send_message_draft",
            "mcp__codex_apps__gmail_create_draft",
            "mcp__codex_apps__gmail_update_draft",
            "mcp__codex_apps__gmail_list_drafts",
            "mcp__codex_apps__gmail_read_email",
            "mcp__codex_apps__gmail_search_emails",
        ] {
            assert!(!matches(allowed), "read/draft tool is denied: {allowed}");
        }
    }
    #[test]
    fn synced_push_skills_use_the_same_project_delivery_command() {
        for name in ["push-changes", "push-to-navigator"] {
            let (_, skill) = SYNCED_SKILLS
                .iter()
                .find(|(key, _)| *key == name)
                .expect("Project checkout includes the delivery skill");
            assert!(skill.contains("navigator jj push"));
            assert!(crate::projects::cli_docs::unresolved_invocations(
                skill,
                &crate::navigator_command()
            )
            .is_empty());
        }
        assert!(AGENT_CONTRACT_BASE.contains(".agents/skills/push-changes/SKILL.md"));
    }

    #[test]
    fn scaffold_and_sync_share_the_push_and_save_delivery_rule() {
        let root = tempfile::tempdir().unwrap();
        emit_scaffold(
            root.path(),
            "matter-one",
            "www.neonlaw.com",
            "lawyer@example.com",
            "client@example.com",
        )
        .unwrap();

        let contract = root.path().join("AGENTS.md");
        let skill = root.path().join(".agents/skills/push-changes/SKILL.md");
        let read_delivery_instructions = || {
            [&contract, &skill].map(|path| {
                fs::read_to_string(path)
                    .unwrap()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase()
            })
        };
        let fresh = read_delivery_instructions();
        for path in [&contract, &skill] {
            fs::write(path, "# Older delivery instructions\n").unwrap();
        }
        repair_skills(root.path()).unwrap();
        assert_eq!(read_delivery_instructions(), fresh);

        for instructions in fresh {
            assert!(instructions
                .contains(r#""push changes", "push this", "ship it", "land it", and "save work""#));
            assert!(instructions.contains("merge commit"));
            assert!(instructions.contains("deployment"));
        }
    }

    #[test]
    fn canonical_contract_requires_deliberate_client_visibility_review() {
        assert!(AGENT_CONTRACT_BASE.contains("## Branches"));
        assert!(AGENT_CONTRACT_BASE.contains("squash-merged"));
        assert!(AGENT_CONTRACT_BASE.contains("\"Pull changes\" means rebase"));
        assert!(AGENT_CONTRACT_BASE.contains("--force-with-lease"));
        assert!(AGENT_CONTRACT_BASE.contains(".agents/skills/pull-changes/SKILL.md"));
        assert!(AGENT_CONTRACT_BASE.contains("deleted on merge"));
        assert!(AGENT_CONTRACT_BASE.contains("Open pull requests ready for review by default"));
        assert!(AGENT_CONTRACT_BASE.contains("visibility: internal"));
        assert!(!AGENT_CONTRACT_BASE.contains("apps/portal/"));
        assert!(AGENT_CONTRACT_BASE.contains("Deadline"));
    }

    #[test]
    fn repair_skills_restores_only_canonical_files_and_is_idempotent() {
        let root = tempfile::tempdir().unwrap();
        emit_scaffold(
            root.path(),
            "matter-one",
            "www.neonlaw.com",
            "lawyer@example.com",
            "client@example.com",
        )
        .unwrap();
        let custom = root.path().join(".agents/skills/custom/SKILL.md");
        fs::create_dir_all(custom.parent().unwrap()).unwrap();
        fs::write(&custom, "# custom\n").unwrap();
        let (name, expected) = SYNCED_SKILLS[0];
        let canonical = root
            .path()
            .join(".agents/skills")
            .join(name)
            .join("SKILL.md");
        fs::remove_file(&canonical).unwrap();
        let (drifted_name, _) = SYNCED_SKILLS[1];
        fs::write(
            root.path()
                .join(".agents/skills")
                .join(drifted_name)
                .join("SKILL.md"),
            "drift\n",
        )
        .unwrap();
        let manifest_before = fs::read(root.path().join(PROJECT_MANIFEST)).unwrap();

        repair_skills(root.path()).unwrap();
        let first_run = fs::read(&canonical).unwrap();
        repair_skills(root.path()).unwrap();

        assert_eq!(first_run, expected.as_bytes());
        assert_eq!(fs::read(&canonical).unwrap(), first_run);
        assert_eq!(
            fs::read(
                root.path()
                    .join(".agents/skills")
                    .join(drifted_name)
                    .join("SKILL.md")
            )
            .unwrap(),
            SYNCED_SKILLS[1].1.as_bytes()
        );
        assert_eq!(fs::read(&custom).unwrap(), b"# custom\n");
        assert_eq!(
            fs::read(root.path().join(PROJECT_MANIFEST)).unwrap(),
            manifest_before
        );
    }

    /// ENG-1075: `sync-skills` deletes a retired synced skill, keeps a
    /// Project's own skill that shares the name, and no longer scaffolds one.
    #[test]
    fn repair_skills_deletes_retired_synced_skills_only() {
        let root = tempfile::tempdir().unwrap();
        emit_scaffold(
            root.path(),
            "matter-one",
            "www.neonlaw.com",
            "lawyer@example.com",
            "client@example.com",
        )
        .unwrap();
        let skills = root.path().join(".agents/skills");
        for name in RETIRED_SYNCED_SKILLS {
            assert!(!skills.join(name).exists(), "`{name}` is still scaffolded");
            assert!(SYNCED_SKILLS.iter().all(|(synced, _)| synced != name));
        }
        let synced = skills.join("portal-chrome");
        fs::create_dir_all(&synced).unwrap();
        fs::write(
            synced.join("SKILL.md"),
            "---\nname: portal-chrome\ndescription: >\n  Kept identical; this canonical copy\n  lives in Navigator's own `.agents/skills/`.\n---\n",
        )
        .unwrap();
        let custom = skills.join("server");
        fs::create_dir_all(&custom).unwrap();
        fs::write(custom.join("SKILL.md"), "---\nname: server\n---\n# ours\n").unwrap();
        // A copy of a skill that left the release, edited since, is the Firm's own.
        let edited: Vec<_> = super::MOVED_TO_FIRM_SKILLS
            .iter()
            .map(|(name, _)| skills.join(name).join("SKILL.md"))
            .collect();
        for file in &edited {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "# Edited by the Firm\n").unwrap();
        }

        let removed = repair_skills(root.path()).unwrap();

        assert_eq!(removed, vec![".agents/skills/portal-chrome".to_string()]);
        assert!(!synced.exists());
        assert!(custom.join("SKILL.md").is_file());
        assert!(edited.iter().all(|file| file.is_file()));
        assert!(repair_skills(root.path()).unwrap().is_empty());

        fs::write(root.path().join(PROJECT_MANIFEST), ": [").unwrap();
        let error = repair_skills(root.path()).unwrap_err().to_string();
        assert!(error.contains("invalid navigator.yaml"), "{error}");
    }

    #[test]
    fn a_gate_refuses_a_root_that_is_not_a_directory() {
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("navigator.yaml");
        fs::write(&file, "project: matter-one\n").unwrap();
        let refused = LayoutOutcome {
            errors: 1,
            warnings: 0,
        };
        assert_eq!(validate_gate(&file, None, false), refused);
        assert_eq!(super::validate_gate_for_review(&file, false, true), refused);
    }

    #[test]
    fn repair_skills_refuses_navigator_root_and_non_project_before_writing() {
        let navigator_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap();
        assert!(repair_skills(navigator_root).is_err());

        let arbitrary = tempfile::tempdir().unwrap();
        fs::create_dir_all(arbitrary.path().join(".agents/skills/custom")).unwrap();
        fs::write(
            arbitrary.path().join(".agents/skills/custom/SKILL.md"),
            "custom\n",
        )
        .unwrap();
        assert!(repair_skills(arbitrary.path()).is_err());
        assert!(!arbitrary
            .path()
            .join(".agents/skills/council/SKILL.md")
            .exists());
        assert_eq!(
            fs::read(arbitrary.path().join(".agents/skills/custom/SKILL.md")).unwrap(),
            b"custom\n"
        );
    }

    #[test]
    fn generated_project_is_byte_canonical_and_passes_its_gate() {
        let root = tempfile::tempdir().unwrap();
        emit_scaffold(
            root.path(),
            "matter-one",
            "www.neonlaw.com",
            "lawyer@example.com",
            "client@example.com",
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(root.path().join(FORGEJO_GATE_WORKFLOW)).unwrap(),
            project_scaffold::forgejo_gate_workflow()
        );
        assert_eq!(
            fs::read_to_string(root.path().join(FORGEJO_CD_WORKFLOW)).unwrap(),
            project_scaffold::forgejo_cd_workflow()
        );
        assert!(!root.path().join(".github").exists());
        assert_eq!(
            fs::read_to_string(root.path().join(PROJECT_MANIFEST)).unwrap(),
            format!(
                "version: {}\nproject:\n  host: www.neonlaw.com\n  name: matter-one\n  lawyer_dri: lawyer@example.com\n  client_dri: client@example.com\n  private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n",
                crate::cli_version()
            )
        );
        for (name, canonical) in SYNCED_SKILLS {
            assert_eq!(
                fs::read_to_string(
                    root.path()
                        .join(".agents/skills")
                        .join(name)
                        .join("SKILL.md")
                )
                .unwrap(),
                *canonical
            );
        }
        assert_eq!(
            validate_gate(root.path(), Some("matter-one"), false).errors,
            0
        );
        assert_eq!(
            fs::read_to_string(root.path().join(".gitignore")).unwrap(),
            ROOT_GITIGNORE
        );
        let (draft, stub) =
            super::super::lifecycle::scaffold_draft(super::super::lifecycle::ONBOARDING);
        assert!(draft.starts_with("drafts/"), "{draft}");
        assert_eq!(fs::read_to_string(root.path().join(&draft)).unwrap(), stub);
        assert!(!root.path().join(TEMPLATE_DIRECTORY).exists());
        assert!(!root.path().join("notations").exists());
        assert_eq!(
            validate_gate(root.path(), Some("matter-one"), false),
            LayoutOutcome {
                errors: 0,
                warnings: 0
            }
        );
    }

    /// Write one Draft under `directory/` so the blueprint pass has a file.
    fn write_blueprint(root: &Path, directory: &str) {
        let path = root.join(directory).join("engagement__letter.md");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            "---\nkind: letter\ntitle: Engagement letter\n---\n\nBody.\n",
        )
        .unwrap();
    }

    fn blueprint_findings(root: &Path) -> (Vec<String>, Vec<String>) {
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        blueprint_selection(root, &mut errors, &mut warnings);
        let messages = |findings: Vec<Finding>| {
            findings
                .into_iter()
                .map(|finding| finding.message)
                .collect::<Vec<_>>()
        };
        (messages(errors), messages(warnings))
    }

    #[test]
    fn a_drafts_directory_is_canonical_and_clean() {
        let root = tempfile::tempdir().unwrap();
        write_blueprint(root.path(), DRAFT_DIRECTORY);
        assert_eq!(blueprint_findings(root.path()), (vec![], vec![]));
    }

    #[test]
    fn a_templates_directory_warns_with_a_rename_hint() {
        let root = tempfile::tempdir().unwrap();
        write_blueprint(root.path(), TEMPLATE_DIRECTORY);
        let (errors, warnings) = blueprint_findings(root.path());
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("git mv templates drafts"),
            "{warnings:?}"
        );
    }

    #[test]
    fn both_blueprint_directories_are_refused() {
        let root = tempfile::tempdir().unwrap();
        write_blueprint(root.path(), DRAFT_DIRECTORY);
        write_blueprint(root.path(), TEMPLATE_DIRECTORY);
        let (errors, warnings) = blueprint_findings(root.path());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("both are present"), "{errors:?}");
    }

    #[test]
    fn ignored_notes_stay_out_of_the_layout_and_unignored_notes_are_refused() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        fs::create_dir(root.path().join("notes")).unwrap();
        fs::write(root.path().join("notes/call.md"), "Synthetic call note.\n").unwrap();
        assert_eq!(
            layout_findings(root.path()),
            vec!["`notes/` must stay git-ignored; a note feeds `navigator project communication create --body-file`, and the Communication's body lives in Navigator's store, never in Git".to_string()],
            "an unignored notes/ file must not reach Git"
        );

        fs::write(root.path().join(".gitignore"), ROOT_GITIGNORE).unwrap();
        assert_eq!(layout_findings(root.path()), Vec::<String>::new());
    }

    #[test]
    fn ignored_mail_stays_out_of_the_layout_and_unignored_mail_is_refused() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        fs::create_dir(root.path().join("mail")).unwrap();
        fs::write(
            root.path().join("mail/2026-01-01-outbound-synthetic.eml"),
            "Subject: Synthetic\n",
        )
        .unwrap();
        assert_eq!(
            layout_findings(root.path()),
            vec!["`mail/` must stay git-ignored; email bodies, drafts, and saved copies of sent mail are matter facts and never enter Git".to_string()],
            "an unignored mail/ file must not reach Git"
        );

        fs::write(root.path().join(".gitignore"), ROOT_GITIGNORE).unwrap();
        assert_eq!(layout_findings(root.path()), Vec::<String>::new());
        assert!(ROOT_GITIGNORE.lines().any(|line| line == "/mail/"));
    }

    /// An unknown key, including a retired exemption key, is refused and names
    /// the accepted set. There is no per-repository exemption mechanism.
    #[test]
    fn a_manifest_carrying_an_unknown_key_is_refused() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::write(
            root.path().join("navigator.yaml"),
            "host: www.neonlaw.com\nproject: acme\nexempt_roots:\n  - documents\n  - evidence\n",
        )
        .unwrap();

        let found = layout_findings(root.path());
        assert!(
            found.iter().any(|finding| finding.contains("Y006")
                && finding.contains("exempt_roots")
                && finding.contains("host")),
            "{found:?}"
        );
    }

    #[test]
    fn a_manifest_carrying_an_arbitrary_unknown_key_is_refused() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::write(
            root.path().join("navigator.yaml"),
            "host: www.neonlaw.com\nproject: acme\ntotally_made_up_key: whatever\n",
        )
        .unwrap();

        let found = layout_findings(root.path());
        assert!(
            found
                .iter()
                .any(|finding| finding.contains("Y006") && finding.contains("totally_made_up_key")),
            "{found:?}"
        );
    }

    /// Admitting the manifest must not make the closed list permissive: the
    /// point of `ALLOWED_ROOTS` is that anything unenumerated is refused.
    #[test]
    fn an_unlisted_root_is_still_refused() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::write(root.path().join("notes.md"), "scratch\n").unwrap();

        assert_eq!(
            layout_findings(root.path()),
            vec!["path is outside the source-only Project repository layout".to_string()]
        );
    }

    /// An unknown top-level directory is refused however deep its files sit,
    /// once, at the directory: nesting a file one level down must not walk
    /// around the closed root list.
    #[test]
    fn an_unlisted_top_level_directory_is_refused_once_at_any_depth() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        fs::create_dir_all(root.path().join("foo/deeper")).unwrap();
        fs::write(root.path().join("foo/bar.txt"), "scratch\n").unwrap();
        fs::write(root.path().join("foo/deeper/baz.txt"), "scratch\n").unwrap();

        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings = Vec::new();
        validate_layout(root.path(), &mut errors, &mut warnings);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].path, root.path().join("foo"));
        assert!(
            errors[0].message.contains("`foo/` is outside"),
            "{errors:?}"
        );
    }

    /// Write each of `rels` under `root` with synthetic contents.
    fn write_files(root: &Path, rels: &[&str]) {
        for rel in rels {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "synthetic\n").unwrap();
        }
    }

    /// Every Node and repo-local tooling file kind warns where it sits, and
    /// none of them is an error yet.
    #[test]
    fn node_and_script_files_warn_and_name_pages() {
        let rels = [
            "tests/package.json",
            "tests/pnpm-lock.yaml",
            "tests/package-lock.json",
            "tests/yarn.lock",
            "tests/.nvmrc",
            "tests/tsconfig.json",
            "tests/tsconfig.base.json",
            "tests/check.ts",
            "tests/view.tsx",
            "tests/check.js",
            "tests/check.mjs",
            "tests/check.cjs",
            "tests/render.py",
            "tests/check.sh",
        ];
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        write_files(root.path(), &rels);

        assert_eq!(layout_findings(root.path()), Vec::<String>::new());
        let warnings = layout_warnings(root.path());
        assert_eq!(warnings.len(), rels.len(), "{warnings:?}");
        for warning in &warnings {
            assert!(warning.contains("`pages:`"), "{warning}");
            assert!(warning.contains("public `navigator` release"), "{warning}");
        }
    }

    /// A `scripts/` directory warns once, at the directory, and a root one is
    /// that warning rather than an unlisted-root error.
    #[test]
    fn a_scripts_directory_warns_once_instead_of_being_refused() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        write_files(
            root.path(),
            &[
                "scripts/README.md",
                "scripts/render.py",
                "tests/scripts/x.sh",
            ],
        );

        assert_eq!(layout_findings(root.path()), Vec::<String>::new());
        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings = Vec::new();
        validate_layout(root.path(), &mut errors, &mut warnings);
        let paths: Vec<PathBuf> = warnings.into_iter().map(|w| w.path).collect();
        assert_eq!(
            paths,
            vec![
                root.path().join("scripts"),
                root.path().join("tests/scripts")
            ]
        );
    }

    /// Synced `.agents/` and `.forgejo/` content and `seeds/` data are exempt.
    #[test]
    fn synced_content_and_seeds_are_exempt_from_the_tooling_warning() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        write_files(
            root.path(),
            &[".agents/skills/council/run.sh", "seeds/lookup.js"],
        );
        assert_eq!(layout_warnings(root.path()), Vec::<String>::new());
    }

    /// Every `Y024` finding, as messages, over a tree whose files are all
    /// stageable.
    fn tracked_file_findings(root: &Path, write_fixes: bool) -> Vec<String> {
        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings: Vec<Finding> = Vec::new();
        validate_tracked_files(root, write_fixes, &mut errors, &mut warnings);
        errors
            .into_iter()
            .chain(warnings)
            .map(|finding| finding.message)
            .collect()
    }

    #[test]
    fn the_tracked_files_gate_counts_every_finding() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        assert_eq!(super::validate_tracked_files_only(root.path()), 0);
        write_files(root.path(), &["notes/sample.txt", "LICENSE"]);
        // A non-Markdown note and a root licence file are each an error.
        assert_eq!(super::validate_tracked_files_only(root.path()), 2);

        // The gate reports a rewritten attributes file and never repairs it.
        std::fs::write(root.path().join(".gitattributes"), "# local\n").unwrap();
        assert_eq!(super::validate_tracked_files_only(root.path()), 3);
        assert_eq!(
            std::fs::read_to_string(root.path().join(".gitattributes")).unwrap(),
            "# local\n"
        );

        // A Pointer that cannot be read leaves saved mail unchecked.
        write_files(root.path(), &["mail/request.eml", "blobs/saved.eml.yaml"]);
        assert!(super::validate_tracked_files_only(root.path()) > 3);
    }

    /// The scaffold-shaped minimal tree is Markdown, YAML, and
    /// `.claude/settings.json`, and passes.
    #[test]
    fn markdown_and_yaml_only_tree_passes_y024() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        write_files(
            root.path(),
            &[
                "drafts/onboarding.md",
                "blobs/letter.pdf.yaml",
                "seeds/people.yaml",
                "tests/README.md",
                ".agents/skills/council/SKILL.md",
            ],
        );
        fs::write(root.path().join(".gitignore"), ROOT_GITIGNORE).unwrap();
        fs::write(root.path().join(".gitattributes"), CANONICAL_GITATTRIBUTES).unwrap();
        assert_eq!(
            tracked_file_findings(root.path(), false),
            Vec::<String>::new()
        );
    }

    /// LAW-697: a committed pointer for an editor's lock file fails the gate.
    #[test]
    fn a_pointer_naming_an_editor_lock_file_fails() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::create_dir_all(root.path().join("blobs/memos")).unwrap();
        for name in ["~$a.docx.yaml", "a.docx.yaml"] {
            std::fs::write(
                root.path().join("blobs/memos").join(name),
                pointer_yaml("internal"),
            )
            .unwrap();
        }
        let found = layout_findings(root.path());
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("Office lock file"), "{found:?}");
    }

    /// One `visibility: client` pointer under `blobs/`, as YAML text.
    fn pointer_yaml(visibility: &str) -> String {
        format!(
            "kind: agreement\nvisibility: {visibility}\ncurrent_version:\n  version: 1\n  \
             asset_id: 018f1a2b-3c4d-7e5f-8a9b-0c1d2e3f4a5b\n  \
             created_at: \"2026-10-30T00:00:00Z\"\n  \
             sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n  \
             size_bytes: 42\n"
        )
    }

    #[test]
    fn saved_mail_requires_a_trackable_pointer_to_the_same_bytes() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        fs::create_dir(root.join("mail")).unwrap();
        fs::create_dir(root.join("blobs")).unwrap();
        let eml = root.join("mail/2026.10.30_request.eml");
        fs::write(&eml, b"synthetic message").unwrap();
        let mut errors = Vec::new();
        super::validate_saved_mail(root, &[], &mut errors).unwrap();
        assert_eq!(errors.len(), 1);
        let pointer = root.join("blobs/saved.eml.yaml");
        let mut parsed =
            model::document_pointers::DocumentPointer::from_yaml(&pointer_yaml("internal"))
                .unwrap();
        parsed.current_version.sha256 = model::documents::sha256_hex(b"synthetic message");
        fs::write(&pointer, parsed.to_yaml().unwrap()).unwrap();
        errors.clear();
        // A pointer to another kind of document says nothing about mail.
        let letter = root.join("blobs/letter.pdf.yaml");
        fs::write(&letter, pointer_yaml("internal")).unwrap();
        super::validate_saved_mail(root, &[letter, pointer.clone()], &mut errors).unwrap();
        assert!(errors.is_empty());
        fs::write(eml, b"different message").unwrap();
        super::validate_saved_mail(root, &[pointer], &mut errors).unwrap();
        assert_eq!(errors.len(), 1);
    }

    fn client_visibility_warnings(root: &Path) -> Vec<String> {
        let mut warnings: Vec<Finding> = Vec::new();
        let base = super::client_visibility_base(root);
        validate_client_visibility(root, base.as_deref(), &mut warnings);
        warnings
            .into_iter()
            .map(|finding| finding.message)
            .collect()
    }

    /// LAW-144 ask #3: the gate names every `visibility: client` pointer the
    /// checkout proposes, so the reviewer sees exactly what newly reaches the
    /// client.
    #[test]
    fn a_client_visible_pointer_warns() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        write_files(root.path(), &["blobs/complaint.pdf.yaml"]);
        fs::write(
            root.path().join("blobs/complaint.pdf.yaml"),
            pointer_yaml("client"),
        )
        .unwrap();

        let warnings = client_visibility_warnings(root.path());
        assert_eq!(warnings.len(), 1, "{warnings:#?}");
        assert!(
            warnings[0].starts_with("Y025: `blobs/complaint.pdf.yaml`"),
            "{warnings:#?}"
        );
        assert!(warnings[0].contains("visibility: client"), "{warnings:#?}");
    }

    #[test]
    fn only_new_client_visibility_warns_against_the_review_base() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        scaffold_minimal(root);
        let unchanged = "blobs/existing.pdf.yaml";
        let edited = "blobs/edited.pdf.yaml";
        let promoted = "blobs/promoted.pdf.yaml";
        let new = "blobs/new.pdf.yaml";
        write_files(root, &[unchanged, edited, promoted]);
        fs::write(root.join(unchanged), pointer_yaml("client")).unwrap();
        fs::write(root.join(edited), pointer_yaml("client")).unwrap();
        fs::write(root.join(promoted), pointer_yaml("internal")).unwrap();
        for args in [
            &["add", "blobs"][..],
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.com",
                "commit",
                "--no-gpg-sign",
                "-m",
                "fixture",
            ],
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        ] {
            assert!(super::super::lifecycle::git(root, args)
                .unwrap()
                .status
                .success());
        }

        fs::write(root.join(edited), format!("{}\n", pointer_yaml("client"))).unwrap();
        fs::write(
            root.join("blobs/internal.pdf.yaml"),
            pointer_yaml("internal"),
        )
        .unwrap();
        assert!(client_visibility_warnings(root).is_empty());

        fs::write(root.join(new), pointer_yaml("client")).unwrap();
        fs::write(root.join(promoted), pointer_yaml("client")).unwrap();
        let warnings = client_visibility_warnings(root);
        assert_eq!(warnings.len(), 2, "{warnings:#?}");
        for path in [new, promoted] {
            assert!(warnings.iter().any(|warning| warning.contains(path)));
        }

        let mut all = Vec::new();
        validate_client_visibility(root, None, &mut all);
        assert_eq!(all.len(), 4, "{all:#?}");
    }

    /// The default posture is internal: an all-internal checkout — a matter
    /// still a pitch included — collects no Y025 warning at all.
    #[test]
    fn internal_pointers_and_non_pointer_yaml_stay_silent() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        write_files(
            root.path(),
            &[
                "blobs/retainer.pdf.yaml",
                "blobs/memos/notes.md.yaml",
                "seeds/people.yaml",
            ],
        );
        fs::write(
            root.path().join("blobs/retainer.pdf.yaml"),
            pointer_yaml("internal"),
        )
        .unwrap();
        fs::write(
            root.path().join("blobs/memos/notes.md.yaml"),
            pointer_yaml("internal"),
        )
        .unwrap();
        fs::write(
            root.path().join("seeds/people.yaml"),
            "kind: not a pointer\n",
        )
        .unwrap();

        assert_eq!(
            client_visibility_warnings(root.path()),
            Vec::<String>::new()
        );
    }

    /// A pointer this check cannot parse is the layout pass's finding, not
    /// this one: Y025 never invents a visibility for a file it cannot read.
    #[test]
    fn an_unparseable_pointer_is_not_reported_as_client_visible() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        write_files(root.path(), &["blobs/broken.pdf.yaml"]);
        fs::write(
            root.path().join("blobs/broken.pdf.yaml"),
            "kind: agreement\n",
        )
        .unwrap();

        assert_eq!(
            client_visibility_warnings(root.path()),
            Vec::<String>::new()
        );
    }

    /// One fixture per refused class: Node package files and lockfiles,
    /// TypeScript and JavaScript, Python, shell, `tests/` code, and a binary.
    /// Each is its own `Y024` error naming the path, wherever it sits —
    /// synced `.agents/` and `seeds/` included.
    #[test]
    fn every_refused_class_is_a_y024_error_naming_its_path() {
        let refused = [
            "package.json",
            "pnpm-lock.yaml",
            "portal/.yarnrc.yml",
            "apps/portal/package-lock.json",
            "portal/yarn.lock",
            "portal/src/main.ts",
            "portal/src/view.tsx",
            "portal/vite.config.js",
            "tests/render.test.mjs",
            "scripts/render.py",
            "scripts/check.sh",
            "tests/a.mjs",
            "tests/conventions.py",
            "documents/exhibit.png",
            ".agents/skills/server/run.sh",
            "seeds/lookup.js",
            "Makefile",
        ];
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        write_files(root.path(), &refused);
        fs::write(root.path().join("logo.bin"), [0_u8, 159, 146, 150]).unwrap();

        let findings = tracked_file_findings(root.path(), false);
        assert_eq!(findings.len(), refused.len() + 1, "{findings:#?}");
        for relative in refused.iter().chain(&["logo.bin"]) {
            assert!(
                findings
                    .iter()
                    .any(|finding| finding.starts_with(&format!("Y024: `{relative}` "))),
                "no finding names `{relative}`: {findings:#?}"
            );
        }
        assert!(findings.iter().all(|finding| finding.contains("`pages:`")));
    }

    /// A root licence file is refused by name, including when its bytes are the
    /// product's own text, and the gate never rewrites it.
    #[test]
    fn a_root_licence_file_is_refused_by_name() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        let licence = include_str!("../../../LICENSE");
        fs::write(root.path().join("LICENSE"), licence).unwrap();
        for name in ["LICENSE.md", "COPYING", "UNLICENSE", "license.txt"] {
            fs::write(root.path().join(name), "rights\n").unwrap();
        }
        fs::create_dir_all(root.path().join("drafts")).unwrap();
        fs::write(root.path().join("drafts/LICENSE.md"), "A draft title.\n").unwrap();

        let findings = tracked_file_findings(root.path(), true);
        for name in [
            "LICENSE",
            "LICENSE.md",
            "COPYING",
            "UNLICENSE",
            "license.txt",
        ] {
            assert!(
                findings.iter().any(|finding| {
                    finding.starts_with(&format!("Y028: `{name}` "))
                        && finding.contains("Delete it")
                }),
                "no finding names `{name}`: {findings:#?}"
            );
        }
        assert!(
            findings
                .iter()
                .all(|finding| !finding.contains("drafts/LICENSE.md")),
            "{findings:#?}"
        );
        assert_eq!(
            fs::read_to_string(root.path().join("LICENSE")).unwrap(),
            licence
        );
    }

    /// The canonical non-text files are admitted only by their exact path:
    /// a `.gitignore` anywhere but the root — the retired `documents/.gitignore`
    /// included — or a second `settings.json`, is refused.
    #[test]
    fn canonical_exceptions_are_exact_paths() {
        assert!(tracked_file_admitted(".gitignore"));
        assert!(!tracked_file_admitted("documents/.gitignore"));
        assert!(!tracked_file_admitted(".github/CODEOWNERS"));
        assert!(tracked_file_admitted(".claude/settings.json"));
        assert!(!tracked_file_admitted("LICENSE"));
        assert!(!tracked_file_admitted("drafts/.gitignore"));
        assert!(!tracked_file_admitted("CODEOWNERS"));
        assert!(!tracked_file_admitted(".agents/settings.json"));
        assert!(!tracked_file_admitted("drafts/.md"));
        assert!(!tracked_file_admitted("README.MD"));
        assert!(tracked_file_admitted("drafts/engagement.letter.md"));
        assert!(!tracked_file_admitted("portal/pnpm-lock.yaml"));
        assert!(!tracked_file_admitted("pnpm-workspace.yaml"));
    }

    /// A drifted `.gitattributes` fails under `--ci` and is rewritten to the
    /// release's bytes locally. A root `.gitignore` without the protections
    /// fails too, and is never rewritten (LAW-181).
    #[test]
    fn drifted_canonical_files_fail_in_ci_and_only_gitattributes_is_fixed_locally() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        fs::write(root.path().join(".gitignore"), "node_modules\n").unwrap();
        fs::write(root.path().join(".gitattributes"), "*.pdf binary\n").unwrap();
        fs::write(root.path().join("LICENSE"), "All rights reserved.\n").unwrap();

        let findings = tracked_file_findings(root.path(), false);
        assert_eq!(findings.len(), 3, "{findings:#?}");
        assert!(
            findings
                .iter()
                .any(|finding| finding.starts_with("Y024: `.gitattributes` must match")),
            "{findings:#?}"
        );
        assert!(
            findings.iter().any(|finding| {
                finding.starts_with("Y028: `LICENSE` ") && finding.contains("Delete it")
            }),
            "{findings:#?}"
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.starts_with("Y024: `.gitignore` lacks")
                    && finding.contains("`/notes/`, `/mail/`")
                    && finding.contains("private matter records or document bytes")
                    && finding.contains("sync-skills")),
            "{findings:#?}"
        );

        // A checkout that cannot be written keeps the finding with the reason.
        let attributes = root.path().join(".gitattributes");
        let writable = fs::metadata(&attributes).unwrap().permissions();
        let mut locked = writable.clone();
        locked.set_readonly(true);
        fs::set_permissions(&attributes, locked).unwrap();
        let refused = tracked_file_findings(root.path(), true);
        fs::set_permissions(&attributes, writable).unwrap();
        assert!(
            refused
                .iter()
                .any(|finding| finding.contains("could not write canonical `.gitattributes`")),
            "{refused:#?}"
        );

        let local = tracked_file_findings(root.path(), true);
        assert_eq!(local.len(), 2, "{local:#?}");
        assert_eq!(
            fs::read_to_string(root.path().join(".gitignore")).unwrap(),
            "node_modules\n",
            "the gate never rewrites the root .gitignore"
        );
        assert_eq!(
            fs::read_to_string(root.path().join("LICENSE")).unwrap(),
            "All rights reserved.\n"
        );
        assert_eq!(
            fs::read_to_string(root.path().join(".gitattributes")).unwrap(),
            CANONICAL_GITATTRIBUTES
        );
    }

    /// LAW-181: a custom root `.gitignore` that keeps the protections but
    /// lacks another canonical line is left byte-identical, and its drift is
    /// a warning. One that only adds its own lines is not drift at all.
    #[test]
    fn the_gate_reports_root_gitignore_drift_and_leaves_the_file_byte_identical() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        let custom =
            "# Our own ignores.\n/documents/\n/notes/\n/mail/\n*.pdf\n*.docx\n*.local\nnode_modules\n";
        fs::write(root.path().join(".gitignore"), custom).unwrap();

        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings: Vec<Finding> = Vec::new();
        validate_tracked_files(root.path(), true, &mut errors, &mut warnings);
        assert!(errors.is_empty(), "{errors:#?}");
        assert_eq!(warnings.len(), 1, "{warnings:#?}");
        assert_eq!(super::validate_tracked_files_only(root.path()), 0);
        assert!(
            warnings[0].message.contains("has drifted")
                && warnings[0].message.contains("`.DS_Store`")
                && warnings[0].message.contains("never rewrites"),
            "{warnings:?}"
        );
        assert_eq!(
            fs::read_to_string(root.path().join(".gitignore")).unwrap(),
            custom
        );

        let extended = format!("{ROOT_GITIGNORE}node_modules\n");
        fs::write(root.path().join(".gitignore"), &extended).unwrap();
        assert_eq!(
            tracked_file_findings(root.path(), true),
            Vec::<String>::new()
        );
        assert_eq!(
            fs::read_to_string(root.path().join(".gitignore")).unwrap(),
            extended
        );
    }

    /// `sync-skills` restores the canonical lines and keeps every line the
    /// Project added, so a repair never drops an ignore rule.
    #[test]
    fn repairing_the_root_gitignore_restores_protections_and_keeps_project_lines() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join(".gitignore"),
            "notes/\nmail/\nnode_modules\ndist\n",
        )
        .unwrap();
        let mut repaired = Vec::new();
        repair_root_gitignore(root.path(), &mut repaired).unwrap();
        assert_eq!(repaired, vec![".gitignore".to_string()]);
        let contents = fs::read_to_string(root.path().join(".gitignore")).unwrap();
        assert!(contents.starts_with(ROOT_GITIGNORE), "{contents}");
        assert!(contents.ends_with("node_modules\ndist\n"), "{contents}");
        assert!(contents.lines().any(|line| line == "/notes/"), "{contents}");
        assert!(contents.lines().any(|line| line == "/mail/"), "{contents}");
        assert!(!contents.lines().any(|line| line == "notes/"), "{contents}");
        assert!(!contents.lines().any(|line| line == "mail/"), "{contents}");
        assert!(missing_root_gitignore_lines(&contents).is_empty());

        let mut again = Vec::new();
        repair_root_gitignore(root.path(), &mut again).unwrap();
        assert!(again.is_empty(), "a repaired file is left alone");
    }

    /// LAW-189: a pointer the layout before `blobs/` committed is a warning
    /// for one release; bytes and a pointer inside a matter folder are not.
    #[test]
    fn the_gate_refuses_a_stray_pointer_and_only_warns_on_a_flat_one() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        write_files(
            root.path(),
            &["blobs/complaint.pdf.yaml", "documents/flat.pdf.yaml"],
        );
        assert_eq!(layout_findings(root.path()), Vec::<String>::new());
        let warnings = layout_warnings(root.path());
        assert_eq!(warnings.len(), 1, "{warnings:#?}");
        assert!(warnings[0].contains("migrate-documents"), "{}", warnings[0]);

        write_files(
            root.path(),
            &[
                "documents/Discovery/stray.pdf.yaml",
                "documents/Work Product/memo.txt",
            ],
        );
        let errors = layout_findings(root.path());
        assert_eq!(errors.len(), 2, "{errors:#?}");
        assert!(
            errors
                .iter()
                .all(|error| error.contains("belongs under `blobs/`")),
            "{errors:#?}"
        );
    }

    /// `Y014`: under `--ci` the legacy layout is a warning for one release,
    /// and the checkout is left alone.
    #[test]
    fn the_legacy_layout_warns_in_ci_for_one_release() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("documents")).unwrap();
        fs::write(
            root.path().join("documents/.gitignore"),
            "*\n!*/\n!*.yaml\n!.gitignore\n",
        )
        .unwrap();
        let (mut errors, mut warnings) = (Vec::new(), Vec::new());
        validate_documents_gitignore(root.path(), false, &mut errors, &mut warnings);
        assert!(errors.is_empty(), "{errors:#?}");
        assert_eq!(warnings.len(), 1, "{warnings:#?}");
        assert!(root.path().join("documents/.gitignore").is_file());
    }

    #[test]
    fn a_local_gate_moves_the_legacy_layout_instead_of_warning() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("documents")).unwrap();
        fs::write(
            root.path().join("documents/.gitignore"),
            "*\n!*/\n!*.yaml\n!.gitignore\n",
        )
        .unwrap();
        let (mut errors, mut warnings) = (Vec::new(), Vec::new());
        validate_documents_gitignore(root.path(), true, &mut errors, &mut warnings);
        assert!(
            errors.is_empty() && warnings.is_empty(),
            "{errors:#?} {warnings:#?}"
        );
        assert!(!root.path().join("documents/.gitignore").exists());
    }

    /// `Y014`: bytes left under `documents/mail/` warn, in CI and locally,
    /// and stay where they are for `project sync` to move.
    #[test]
    fn mail_bytes_under_documents_warn_for_one_release() {
        let root = tempfile::tempdir().unwrap();
        let legacy = root.path().join("documents/mail/message/file.pdf");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, b"%PDF").unwrap();
        for write_fixes in [false, true] {
            let (mut errors, mut warnings) = (Vec::new(), Vec::new());
            validate_documents_gitignore(root.path(), write_fixes, &mut errors, &mut warnings);
            assert!(errors.is_empty(), "{errors:#?}");
            assert_eq!(warnings.len(), 1, "{warnings:#?}");
            assert!(
                warnings[0].message.contains("root `mail/`"),
                "{warnings:#?}"
            );
        }
        assert!(legacy.is_file());
    }

    #[test]
    fn a_vite_application_warns_once_with_a_pointer_to_pages() {
        for app in ["portal", "apps/portal"] {
            let root = tempfile::tempdir().unwrap();
            scaffold_minimal(root.path());
            let rels: Vec<String> = [
                "package.json",
                "pnpm-lock.yaml",
                "tsconfig.json",
                "src/main.tsx",
                "scripts/build.sh",
            ]
            .iter()
            .map(|file| format!("{app}/{file}"))
            .collect();
            write_files(
                root.path(),
                &rels.iter().map(String::as_str).collect::<Vec<_>>(),
            );

            let mut errors: Vec<Finding> = Vec::new();
            let mut warnings = Vec::new();
            validate_layout(root.path(), &mut errors, &mut warnings);
            assert_eq!(warnings.len(), 1, "{app}: {warnings:?}");
            assert_eq!(warnings[0].path, root.path().join(app));
            assert!(warnings[0].message.contains("`pages:`"), "{warnings:?}");
        }
    }

    /// The allowed roots are walked by their own rules, not refused for
    /// carrying nested files.
    #[test]
    fn nested_files_under_allowed_roots_are_not_unlisted() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        for rel in ["drafts/will.md", "seeds/Person.yaml", "tests/README.md"] {
            let path = root.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "synthetic\n").unwrap();
        }
        assert_eq!(layout_findings(root.path()), Vec::<String>::new());
    }

    #[test]
    fn a_documented_cli_verb_that_does_not_resolve_is_refused() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::write(
            root.path().join("AGENTS.md"),
            "# contract\n\nRun `navigator template render file.md` then `hudson notation preview`.\n",
        )
        .unwrap();
        let mut errors: Vec<Finding> = Vec::new();
        super::validate_documented_cli(root.path(), &mut errors);
        let found: Vec<String> = errors.into_iter().map(|error| error.message).collect();
        assert!(
            found.iter().any(|finding| finding.contains("template")
                && finding.contains("does not resolve")),
            "{found:?}"
        );
        assert!(
            found
                .iter()
                .all(|finding| !finding.contains("notation preview")),
            "{found:?}"
        );
    }

    /// The forbidden-path checks run independently of the allowed-root list, so
    /// admitting a new root cannot open a door for build output beside it.
    #[test]
    fn a_forbidden_component_still_wins() {
        let root = tempfile::tempdir().unwrap();
        scaffold_minimal(root.path());
        std::fs::write(
            root.path().join("navigator.yaml"),
            "host: www.neonlaw.com\nproject: acme\n",
        )
        .unwrap();
        std::fs::write(root.path().join(".env"), "SECRET=1\n").unwrap();

        let found = layout_findings(root.path());
        assert!(
            found
                .iter()
                .any(|finding| finding.contains("must not be committed")),
            "{found:?}"
        );
    }

    /// `Y010`: the mark with a corporate suffix is an entity claim, and the
    /// claim is measured against the entity of record the caller passes, so
    /// the spelling that *is* the entity passes and every other one fails.
    #[test]
    fn a_template_naming_the_mark_with_a_corporate_suffix_is_refused() {
        for (body, spelling) in [
            (
                "The Company, Neon Law, Inc., engages the Client.",
                "Neon Law, Inc.",
            ),
            ("**Neon Law PLLC** (the \"Firm\")", "Neon Law PLLC"),
            ("between Neon Law LLC and the Client", "Neon Law LLC"),
            ("Neon Law,   P.L.L.C.", "Neon Law, P.L.L.C."),
            (
                "engaged Neon Law Incorporated today",
                "Neon Law Incorporated",
            ),
            ("Neon Law, inc. signs below", "Neon Law, inc."),
        ] {
            assert_eq!(
                misnamed_firm_entities(body, "Guieb & Shook P.C."),
                vec![(1, spelling.to_string())],
                "{body}"
            );
        }
        assert_eq!(
            misnamed_firm_entities(
                "---\ntitle: x\n---\n\nNeon Law, Inc.\n",
                "Guieb & Shook P.C."
            ),
            vec![(5, "Neon Law, Inc.".to_string())]
        );
        // The comparison is against the entity of record, not against every
        // suffix: were the firm itself `Neon Law PLLC`, that spelling passes.
        assert_eq!(
            misnamed_firm_entities("engages Neon Law PLLC", "Neon Law PLLC"),
            Vec::new()
        );
    }

    /// The bare mark, the Licensor's own name, a longer word that merely
    /// starts with the mark, and the entity of record itself are not entity
    /// claims: a template may trade under the mark and may cite
    /// `Neon Law IP LLC` as the Licensor.
    #[test]
    fn the_mark_alone_and_the_licensor_are_not_entity_claims() {
        for body in [
            "Neon Law",
            "Neon Law.",
            "Neon Law helps you.",
            "Neon Law, a practice of Guieb & Shook P.C., will",
            "Neon Law IP LLC licenses the mark.",
            "Neon Lawyers Inc",
            "Neon Law Incorporates the terms",
            "Guieb & Shook P.C.",
        ] {
            assert_eq!(
                misnamed_firm_entities(body, "Guieb & Shook P.C."),
                Vec::new(),
                "{body}"
            );
        }
    }

    #[test]
    fn onboarding_and_offboarding_templates_refuse_neon_law_as_a_trade_name() {
        for kind in ["onboarding", "offboarding"] {
            let body = format!(
                "---\nkind: {kind}\ntitle: Letter\n---\n\n\
                 Thank you for choosing Neon Law, a practice of Guieb & Shook P.C.\n\
                 Guieb & Shook P.C., trading as Neon Law\n\
                 Guieb & Shook P.C. (\"Neon Law\")\n\
                 Neon Law\n\
                 Write to contact@neonlaw.com or use the Neon Law portal.\n"
            );
            let claims = firm_trade_name_claims(&body);
            assert_eq!(claims.len(), 4, "{body}: {claims:?}");
            assert!(claims.iter().all(|(_, claim)| claim == "Neon Law"));
        }
    }

    #[test]
    fn firm_trade_name_rule_ignores_other_kinds_and_contact_references() {
        for body in [
            "---\nkind: letter\ntitle: Letter\n---\n\nGuieb & Shook P.C., trading as Neon Law\n",
            "---\nkind: onboarding\ntitle: Letter\n---\n\nWrite to contact@neonlaw.com or use the Neon Law portal.\n",
        ] {
            assert!(firm_trade_name_claims(body).is_empty(), "{body}");
        }
    }

    /// The template lint reports an LLC named as a California firm of record,
    /// a second template with the same stem, and a template it cannot read.
    #[test]
    fn project_template_lint_reports_california_llc_duplicate_stems_and_unreadable_files() {
        let dir = tempfile::tempdir().unwrap();
        let letter = concat!(
            "---\nkind: onboarding\ntitle: Letter\njurisdiction: CA\n---\n",
            "Thank you for choosing Example Law PLLC.\n",
        );
        for folder in ["templates", "drafts"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
            std::fs::write(dir.path().join(folder).join("engagement.md"), letter).unwrap();
        }
        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings: Vec<Finding> = Vec::new();
        let mut declared = std::collections::BTreeMap::new();
        for folder in ["templates", "drafts"] {
            let path = dir.path().join(folder).join("engagement.md");
            lint_project_template(&path, &[], false, &mut declared, &mut errors, &mut warnings);
        }
        let messages: Vec<&str> = errors.iter().map(|error| error.message.as_str()).collect();
        assert!(
            messages.iter().any(|message| message.starts_with(&format!(
                "{}: line 6",
                super::CALIFORNIA_LAW_FIRM_ENTITY_CODE
            ))),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("duplicate template filename stem `engagement`")),
            "{messages:?}"
        );

        let mut errors: Vec<Finding> = Vec::new();
        let missing = dir.path().join("templates/absent.md");
        lint_project_template(
            &missing,
            &[],
            false,
            &mut declared,
            &mut errors,
            &mut warnings,
        );
        // A Firm binding outside a Git checkout cannot supply a draft's Clauses.
        let bound = dir.path().join("matter");
        std::fs::create_dir(&bound).unwrap();
        std::fs::write(bound.join("navigator.yaml"), "firm: sample-firm\n").unwrap();
        let binding = "<!-- navigator: Firm sample-firm -->\n";
        std::fs::write(bound.join("AGENTS.override.md"), binding).unwrap();
        let draft = bound.join("draft.md");
        std::fs::write(&draft, "---\nkind: letter\n---\n{{> example}}\n").unwrap();
        lint_project_template(
            &draft,
            &[],
            false,
            &mut declared,
            &mut errors,
            &mut warnings,
        );
        assert!(errors[1].message.starts_with("N132: "), "{errors:?}");

        assert!(
            errors[0].message.starts_with("read template:"),
            "{errors:?}"
        );
    }

    #[test]
    fn california_templates_refuse_an_llc_as_the_law_firm_but_allow_nonparty_mentions() {
        let california = concat!(
            "---\nkind: onboarding\ntitle: Letter\njurisdiction: CA\n---\n",
            "Thank you for choosing Example Law PLLC.\n",
            "The attorney's license is held by Nick Shook.\n",
            "The client may have an LLC.\n",
        );
        assert_eq!(california_law_firm_entity_claims(california), vec![6]);

        let nv = california.replace("jurisdiction: CA", "jurisdiction: NV");
        assert!(california_law_firm_entity_claims(&nv).is_empty());

        let client_reference = california.replace(
            "Thank you for choosing Example Law PLLC.",
            "The client may have an LLC.",
        );
        assert!(california_law_firm_entity_claims(&client_reference).is_empty());
    }

    #[test]
    fn firm_role_prose_rewrites_a_role_and_leaves_a_named_entity_fact() {
        let names = compiled_firm_legal_names();
        let name = names
            .iter()
            .copied()
            .find(|name| name.contains('&'))
            .expect("a compiled Firm legal name");
        let role = format!("Prepared by {name}.\nOwned by {name}\n{name}\nFrom: {name}\n");
        let rewritten = rewrite_firm_role_prose(&role, &names).expect("role mentions rewrite");
        assert_eq!(
            rewritten,
            "Prepared by the Firm.\nOwned by the Firm\n{{firm.legal_name}}\nFrom: {{firm.legal_name}}\n"
        );
        let fact = format!("{name} converted from a PLLC, and its shareholding is unchanged.\n");
        assert!(rewrite_firm_role_prose(&fact, &names).is_none());
        let mark = format!("A common-law mark of {name}.\n");
        assert!(rewrite_firm_role_prose(&mark, &names).is_none());
        // LAW-371: a rename is a fact about the named entity, heading or not.
        for rename in [
            format!("## The firm is now {name}\n"),
            format!("The practice was renamed {name} last year.\n"),
            format!("{name}, formerly a sole proprietorship.\n"),
        ] {
            assert!(
                rewrite_firm_role_prose(&rename, &names).is_none(),
                "{rename}"
            );
        }
        let wrapped = format!("{name}\nconverted from a PLLC.\n\nPrepared by {name}.\n");
        assert_eq!(
            rewrite_firm_role_prose(&wrapped, &names).expect("the role paragraph rewrites"),
            format!("{name}\nconverted from a PLLC.\n\nPrepared by the Firm.\n")
        );
    }

    /// A local gate writes the role rewrite back to the file; a file it
    /// cannot write keeps its text and draws a warning instead.
    #[test]
    fn a_local_gate_writes_the_firm_role_rewrite_or_warns_when_it_cannot() {
        let names = compiled_firm_legal_names();
        let name = names
            .iter()
            .copied()
            .find(|name| name.contains('&'))
            .expect("a compiled Firm legal name");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("README.md");
        let contents = format!("Prepared by {name}.\n");
        std::fs::write(&path, &contents).unwrap();
        let mut warnings = Vec::new();
        apply_firm_role_prose(&path, &contents, true, &mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "Prepared by the Firm.\n"
        );

        apply_firm_role_prose(dir.path(), &contents, true, &mut warnings);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].message.starts_with(super::FIRM_ROLE_NAME_CODE)
                && warnings[0].message.contains("could not rewrite"),
            "{warnings:?}"
        );

        let mut warnings = Vec::new();
        apply_firm_role_prose(&path, &contents, false, &mut warnings);
        assert!(
            !warnings.is_empty()
                && warnings
                    .iter()
                    .all(|warning| warning.message.starts_with(super::FIRM_ROLE_NAME_CODE)),
            "{warnings:?}"
        );
    }

    #[test]
    fn a_former_firm_spelling_is_rewritten_and_the_current_one_is_kept() {
        let names = compiled_firm_legal_names();
        let (former, current) = model::seed::RENAMED_FIRM_ENTITIES[0];
        assert_eq!(current, "Guieb & Shook P.C.");
        assert!(names.contains(&current), "{names:?}");
        assert!(!names.contains(&former), "{names:?}");

        let role = format!("Prepared by {former}.\n{former}\n");
        assert_eq!(
            rewrite_firm_role_prose(&role, &names).expect("the misspelling rewrites"),
            "Prepared by the Firm.\n{{firm.legal_name}}\n"
        );
        let fact = format!("{former} converted from a PLLC.\n");
        assert_eq!(
            rewrite_firm_role_prose(&fact, &names).expect("a misspelled fact is respelled"),
            format!("{current} converted from a PLLC.\n")
        );
        let correct = format!("{current} converted from a PLLC.\n");
        assert!(rewrite_firm_role_prose(&correct, &names).is_none());

        let letter = format!("---\nkind: letter\n---\nThank you for choosing {former}.\n");
        assert_eq!(
            rewrite_letter_family_prose(&letter, &names).expect("the letter is respelled"),
            format!("---\nkind: letter\n---\nThank you for choosing {current}.\n")
        );
        let onboarding = format!("---\nkind: onboarding\n---\n{former} (\"Neon Law\")\n");
        assert_eq!(firm_trade_name_claims(&onboarding).len(), 1);
    }

    #[test]
    fn signature_line_recognizes_the_letter_closings() {
        for closing in [
            "Yours truly,",
            "Very truly yours,",
            "Warm regards,",
            "Kind regards,",
            "Best regards,",
        ] {
            assert!(signature_line(closing, &mut None), "{closing}");
        }
        assert!(!signature_line("Yours faithfully,", &mut None));
    }

    #[test]
    fn a_signature_heading_opens_a_section_that_a_peer_heading_closes() {
        let mut section = None;
        assert!(!signature_line("## Terms", &mut section));
        assert!(signature_line("## Signatures", &mut section));
        assert_eq!(section, Some(2));
        assert!(signature_line("Client name and date", &mut section));
        assert!(signature_line("### Execution details", &mut section));
        assert_eq!(section, Some(3));
        assert!(!signature_line("## Exhibits", &mut section));
        assert_eq!(section, None);
        assert!(signature_line("**By:** Sample Signer", &mut section));
        assert!(signature_line(
            "IN WITNESS WHEREOF the parties sign",
            &mut section
        ));
        assert_eq!(section, Some(usize::MAX));
    }

    #[test]
    fn a_project_repository_is_a_manifest_that_names_a_project() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!super::is_project_repository(dir.path()));
        std::fs::write(dir.path().join(super::PROJECT_MANIFEST), "host: example\n").unwrap();
        assert!(!super::is_project_repository(dir.path()));
        std::fs::write(
            dir.path().join(super::PROJECT_MANIFEST),
            "project: [unclosed\n",
        )
        .unwrap();
        assert!(!super::is_project_repository(dir.path()));
        std::fs::write(
            dir.path().join(super::PROJECT_MANIFEST),
            "project: sample-matter\n",
        )
        .unwrap();
        assert!(super::is_project_repository(dir.path()));
    }

    #[test]
    fn letter_family_prose_keeps_its_name_and_the_signature_takes_the_placeholder() {
        let names = compiled_firm_legal_names();
        let name = names
            .iter()
            .copied()
            .find(|name| name.contains('&'))
            .expect("a compiled Firm legal name");
        let letter = format!(
            "---\nkind: letter\n---\nThank you for choosing {name}.\n\nYours truly,\n\n{name}, Attorneys at Law\n"
        );
        let rewritten =
            rewrite_letter_family_prose(&letter, &names).expect("the signature rewrites");
        assert!(
            rewritten.contains(&format!("Thank you for choosing {name}.")),
            "{rewritten}"
        );
        assert!(
            rewritten.contains("Yours truly,\n\n{{firm.legal_name}}, Attorneys at Law"),
            "{rewritten}"
        );

        for closing in [
            "Very truly yours,",
            "Warm regards,",
            "Kind regards,",
            "Best regards,",
        ] {
            let letter = format!("---\nkind: letter\n---\n{closing}\n\n{name}, Attorneys at Law\n");
            let rewritten = rewrite_letter_family_prose(&letter, &names)
                .unwrap_or_else(|| panic!("{closing} routes the name"));
            assert!(
                rewritten.contains("{{firm.legal_name}}, Attorneys at Law"),
                "{closing}: {rewritten}"
            );
        }

        let unknown =
            format!("---\nkind: letter\n---\nYours faithfully,\n\n{name}, Attorneys at Law\n");
        assert!(
            rewrite_letter_family_prose(&unknown, &names).is_none(),
            "an unrecognized closing is fail-safe"
        );
    }

    #[test]
    fn the_shared_contract_and_letter_templates_name_the_firm_by_role() {
        let names = compiled_firm_legal_names();
        assert!(AGENT_CONTRACT_BASE.contains("the Firm"));
        assert!(AGENT_CONTRACT_BASE.contains("{{firm.legal_name}}"));
        assert!(rewrite_firm_role_prose(AGENT_CONTRACT_BASE, &names).is_none());
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../templates/notations");
        for relative in [
            "neon_law/onboarding__letter.md",
            "neon_law/offboarding__letter.md",
            "neon_law/engagement_letter__nevada.md",
            "neon_law/estate_signing_preparation__letter.md",
        ] {
            let contents = fs::read_to_string(root.join(relative)).unwrap();
            assert!(
                rewrite_firm_role_prose(&contents, &names).is_none(),
                "{relative} still spells a Firm legal name as a role"
            );
        }
    }

    #[test]
    fn california_templates_accept_the_firm_of_record_and_the_individual_lawyer() {
        let template = |body: &str| {
            format!("---\nkind: onboarding\ntitle: Letter\njurisdiction: CA\n---\n{body}\n")
        };
        for party in [
            "Thank you for choosing Guieb & Shook P.C.\n\n**Guieb & Shook P.C.**",
            "Thank you for choosing Nick Shook, Attorney at Law (State Bar No. 000000), called \"the Firm\" in this letter.\n\n**Nick Shook, Attorney at Law**",
        ] {
            assert!(
                california_law_firm_entity_claims(&template(party)).is_empty(),
                "{party}"
            );
        }
        assert_eq!(
            california_law_firm_entity_claims(&template(
                "Thank you for choosing Guieb & Shook PLLC.\n\n**Guieb & Shook PLLC**"
            )),
            vec![6, 8]
        );
    }

    /// Through the real template lint: the finding carries the rule code, the
    /// line, the spelling the file used, and the entity of record.
    /// `Y019`: a pleading in a Project repository is checked against the same
    /// matter and frontmatter fields `notation pdf` and `notation word` compose
    /// from, as a warning, since the final render is what refuses.
    #[test]
    fn lint_project_template_names_a_pleading_s_missing_caption_fields() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/synthetic_matter");
        let manifest = std::fs::read_to_string(fixture.join("navigator.yaml")).unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            manifest.replace("    appears_for: Plaintiff SAMPLE HOLDINGS\n", ""),
        )
        .unwrap();
        std::fs::create_dir(dir.path().join("templates")).unwrap();
        let template = std::fs::read_to_string(fixture.join("templates/rfa_responses.md"))
            .unwrap()
            .replace(
                "footer_title: PLAINTIFF'S RESPONSES TO DEFENDANT'S REQUESTS FOR ADMISSION, SET ONE\n",
                "",
            );
        let path = dir.path().join("templates/rfa_responses.md");
        std::fs::write(&path, template).unwrap();

        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings: Vec<Finding> = Vec::new();
        let mut declared = std::collections::BTreeMap::new();
        lint_project_template(&path, &[], false, &mut declared, &mut errors, &mut warnings);
        assert!(
            errors.is_empty(),
            "a draft pleading's caption warns, never fails the gate"
        );
        let message = warnings
            .iter()
            .map(|warning| warning.message.as_str())
            .find(|message| message.starts_with("Y019: "))
            .expect("a Y019 finding");
        assert!(message.contains("matter.counsel.appears_for"), "{message}");
        assert!(message.contains("footer_title"), "{message}");
    }

    /// A signed copy under `blobs/`, built through the store's own writer so
    /// the fixture cannot drift from the pointer schema.
    fn signed_pointer_yaml(kind: &str) -> String {
        store::document_pointers::DocumentPointer {
            receipt: None,
            checkout_path: None,
            kind: kind.into(),
            visibility: "internal".into(),
            folder: None,
            current_version: store::document_pointers::PointerVersion {
                version: 1,
                asset_id: uuid::Uuid::now_v7(),
                created_at: "2026-10-31T00:00:00Z".into(),
                sha256: "0".repeat(64),
                size_bytes: 1,
                canonical_url: None,
                checked_on: None,
            },
            previous_version: None,
            authority_id: None,
            docusign_envelope_id: Some(uuid::Uuid::now_v7()),
            retainer: None,
            stripe_invoice_id: None,
            source: None,
            external_id: None,
            signing: None,
            notarization: Vec::new(),
            service: Vec::new(),
            evidence: None,
        }
        .to_yaml()
        .unwrap()
    }

    /// Run the template pass over `root` the way the gate does, reading its
    /// execution evidence from `blobs/`; returns `(errors, warnings)`.
    fn template_gate_findings(root: &Path) -> (Vec<String>, Vec<String>) {
        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings: Vec<Finding> = Vec::new();
        validate_templates(
            root,
            rules::project_blueprints::BlueprintDirectory::Templates,
            super::executed_onboarding(root).as_deref(),
            false,
            &mut errors,
            &mut warnings,
        );
        let messages = |findings: Vec<Finding>| {
            findings
                .into_iter()
                .map(|finding| finding.message)
                .collect()
        };
        (messages(errors), messages(warnings))
    }

    #[test]
    fn a_template_directory_holds_only_direct_markdown_blueprints() {
        let dir = tempfile::tempdir().unwrap();
        let (errors, _) = template_gate_findings(dir.path());
        assert!(errors[0].starts_with("read templates:"), "{errors:?}");
        std::fs::create_dir_all(dir.path().join("templates/nested")).unwrap();
        std::fs::write(dir.path().join("templates/notes.txt"), "x").unwrap();
        let unreadable = dir.path().join("templates/letter.md");
        std::fs::write(&unreadable, b"\xff").unwrap();
        let (errors, _) = template_gate_findings(dir.path());
        assert!(
            errors
                .iter()
                .any(|error| error.starts_with("read template:")),
            "{errors:?}"
        );
        std::fs::remove_file(&unreadable).unwrap();
        let (errors, _) = template_gate_findings(dir.path());
        for expected in [
            "must be direct `templates/<code>.md` files",
            "only Markdown template blueprints",
            "is present but empty",
        ] {
            assert!(
                errors.iter().any(|error| error.contains(expected)),
                "{expected}: {errors:?}"
            );
        }
    }

    /// A Project checkout with one onboarding template that lacks
    /// `engagement_arbitration`, and the given pointers under `blobs/`.
    fn onboarding_checkout(pointers: &[(&str, String)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("templates")).unwrap();
        std::fs::write(
            dir.path().join("templates/onboarding__letter.md"),
            "---\nkind: onboarding\nquestionnaire: [entity__company]\n---\nLetter.\n",
        )
        .unwrap();
        for (relative, yaml) in pointers {
            let path = dir.path().join("blobs").join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, yaml).unwrap();
        }
        dir
    }

    #[test]
    fn draft_only_onboarding_is_preserved_outside_the_blueprint_gate() {
        let checkout = onboarding_checkout(&[]);
        let root = checkout.path();
        fs::rename(root.join("templates"), root.join("draft-only")).unwrap();
        assert!(root.join("draft-only/onboarding__letter.md").is_file());
        assert!(super::ALLOWED_ROOTS.contains(&"draft-only"));
    }

    /// An unexecuted onboarding fails N132 for a template without
    /// `engagement_arbitration`, and an envelope id on a document of another
    /// kind is not the onboarding's execution.
    #[test]
    fn an_unexecuted_onboarding_still_fails_n132() {
        for pointers in [
            Vec::new(),
            vec![("letters/notice_signed.yaml", signed_pointer_yaml("letter"))],
            vec![(
                "onboarding/2026.12.04_engagement-letter_certificate.pdf.yaml",
                signed_pointer_yaml("onboarding"),
            )],
        ] {
            let checkout = onboarding_checkout(&pointers);
            assert_eq!(super::executed_onboarding(checkout.path()), None);
            let (errors, warnings) = template_gate_findings(checkout.path());
            assert!(
                errors.iter().any(|finding| finding.starts_with("N132: ")
                    && finding.contains("engagement_arbitration@")),
                "{errors:?}"
            );
            assert!(warnings.is_empty(), "{warnings:?}");
        }
    }

    /// Once a signed `kind: onboarding` copy is committed, the template has
    /// done its job: N132 no longer fails it, and the gate warns that the
    /// template can be retired in favour of the signed copy.
    #[test]
    fn an_executed_onboarding_retires_its_template_instead_of_failing_n132() {
        let checkout = onboarding_checkout(&[(
            "onboarding/retainer_signed.yaml",
            signed_pointer_yaml("onboarding"),
        )]);
        let evidence = super::executed_onboarding(checkout.path()).expect("executed");
        assert_eq!(evidence, Path::new("blobs/onboarding/retainer_signed.yaml"));
        let (errors, warnings) = template_gate_findings(checkout.path());
        assert!(
            !errors.iter().any(|finding| finding.starts_with("N132: ")),
            "{errors:?}"
        );
        let warning = warnings
            .iter()
            .find(|finding| finding.starts_with("N132: "))
            .expect("a retirement warning");
        assert!(
            warning.contains("blobs/onboarding/retainer_signed.yaml") && warning.contains("retire"),
            "{warning}"
        );
    }

    /// Fee terms written beside a pinned retainer are named in a warning.
    #[test]
    fn an_unsigned_onboarding_that_repeats_its_retainers_fees_is_warned() {
        let checkout = onboarding_checkout(&[]);
        std::fs::write(
            checkout.path().join("templates/onboarding__letter.md"),
            "---\nkind: onboarding\nretainer: general@1\n---\nThe fee is $500.\n",
        )
        .unwrap();
        let (_, warnings) = template_gate_findings(checkout.path());
        assert!(
            warnings.iter().any(|warning| warning.starts_with("N132: ")
                && warning.contains("The fee is $500.")
                && warning.contains("general@1")),
            "{warnings:?}"
        );
    }

    /// A draft bound to a synced Firm Library is judged with its Clauses in
    /// place, and an advisory rule warns without failing the gate.
    #[test]
    fn a_draft_is_linted_with_its_firm_clauses_composed() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        let project = root.join("matter");
        let library = root.join(".firm/sample-firm");
        std::fs::create_dir_all(library.join("clauses")).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        for checkout in [&project, &library] {
            super::super::lifecycle::git(checkout, &["init", "--quiet"]).unwrap();
        }
        let origin = "https://forge.example.test/sample-firm/library.git";
        super::super::lifecycle::git(&library, &["remote", "add", "origin", origin]).unwrap();
        std::fs::write(
            library.join("clauses/library.yaml"),
            "firm_example@1:\n  kind: letter\n  body: The Firm clause.\n",
        )
        .unwrap();
        std::fs::write(project.join("navigator.yaml"), "firm: sample-firm\n").unwrap();
        let binding = "<!-- navigator: Firm sample-firm -->\n";
        std::fs::write(project.join("AGENTS.override.md"), binding).unwrap();
        let draft = project.join("sample.md");
        std::fs::write(
            &draft,
            concat!(
                "---\nkind: letter\nquestionnaire:\n  BEGIN: {_ : END}\n",
                "workflow:\n  BEGIN:\n    created: onchain__sample\n",
                "  onchain__sample:\n    recorded: END\n  END: {}\n",
                "clauses:\n  example: {source: firm_example@1}\n---\n{{> example}}\n",
            ),
        )
        .unwrap();
        let (mut errors, mut warnings) = (Vec::new(), Vec::new());
        lint_project_template(
            &draft,
            &super::templates_rule_set(false),
            false,
            &mut std::collections::BTreeMap::new(),
            &mut errors,
            &mut warnings,
        );
        let named = |findings: &[Finding], code: &str| {
            findings
                .iter()
                .any(|finding| finding.message.starts_with(code))
        };
        assert!(!named(&errors, "N132: "), "{errors:?}");
        assert!(named(&warnings, "N112: "), "{warnings:?}");
    }

    #[test]
    fn unsigned_onboarding_warns_once_about_a_missing_legal_plan_clause() {
        use std::fmt::Write as _;

        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/synthetic_matter/navigator.yaml");
        let manifest = std::fs::read_to_string(fixture)
            .unwrap()
            .replace("  lawyer_dri:", "  legal_plan: ARAG\n  lawyer_dri:");
        for (signed, pinned, plan_body) in [
            (false, false, "ARAG covers the stated scope."),
            (false, false, "This letter records the stated scope."),
            (false, true, "ARAG covers the stated scope."),
            (true, false, "ARAG covers the stated scope."),
        ] {
            let pointers = signed.then(|| {
                (
                    "onboarding/retainer_signed.yaml",
                    signed_pointer_yaml("onboarding"),
                )
            });
            let checkout = onboarding_checkout(pointers.as_slice());
            std::fs::write(checkout.path().join("navigator.yaml"), &manifest).unwrap();
            let mut template = project_scaffold::template_stub("onboarding");
            if pinned {
                template = template.replace(
                    "workflow:",
                    concat!(
                        "  plan:\n    source: legal_plan_arag@1\n    inputs:\n",
                        "      benefit: custom_single_choice__benefit\n      plan_fee: custom_usd__plan_fee\n",
                        "workflow:"
                    )
                );
                template.push_str("\n{{> plan}}\n");
            }
            writeln!(template, "\n{plan_body}").unwrap();
            let path = checkout.path().join("templates/onboarding__letter.md");
            std::fs::write(path, template).unwrap();

            let (errors, warnings) = template_gate_findings(checkout.path());
            let names_plan_clause = |finding: &str| {
                finding.starts_with("N132: ") && finding.contains("legal_plan_arag@1")
            };
            assert_eq!(
                warnings
                    .iter()
                    .filter(|finding| names_plan_clause(finding))
                    .count(),
                usize::from(!signed && !pinned)
            );
            assert!(
                !errors.iter().any(|finding| names_plan_clause(finding)),
                "{errors:?}"
            );
        }
    }

    #[test]
    fn lint_project_template_reports_y010_with_the_line_and_the_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("onboarding__letter.md");
        let template = concat!(
            "---\n",
            "kind: onboarding\n",
            "title: Onboarding letter\n",
            "respondent_type: entity\n",
            "code: onboarding\n",
            "jurisdiction: NV\n",
            "confidential: true\n",
            "questionnaire:\n",
            "  BEGIN:\n",
            "    _: END\n",
            "  END: {}\n",
            "workflow:\n",
            "  BEGIN:\n",
            "    intake_submitted: lawyer_review\n",
            "  lawyer_review:\n",
            "    approved: END\n",
            "    rejected: END\n",
            "  END: {}\n",
            "---\n",
            "\n",
            "This letter engages Neon Law, Inc. (the \"Firm\").\n",
        )
        .to_string();
        let line = template
            .lines()
            .position(|line| line.contains("Neon Law, Inc."))
            .expect("the body carries the spelling")
            + 1;
        std::fs::write(&path, &template).unwrap();

        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings: Vec<Finding> = Vec::new();
        let mut declared = std::collections::BTreeMap::new();
        lint_project_template(&path, &[], false, &mut declared, &mut errors, &mut warnings);
        let messages: Vec<String> = errors.into_iter().map(|error| error.message).collect();
        assert!(
            messages.iter().any(|message| {
                message.starts_with(&format!("{ENTITY_CODE}: line {line} "))
                    && message.contains("`Neon Law, Inc.`")
                    && message.contains(store::seed::FIRM_ENTITY_NAME)
            }),
            "{messages:?}"
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn lint_project_template_reports_y017_but_keeps_contact_references() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("onboarding__letter.md");
        let template = concat!(
            "---\n",
            "kind: onboarding\n",
            "title: Onboarding letter\n",
            "respondent_type: entity\n",
            "code: onboarding\n",
            "jurisdiction: NV\n",
            "confidential: true\n",
            "questionnaire:\n",
            "  BEGIN:\n",
            "    _: END\n",
            "  END: {}\n",
            "workflow:\n",
            "  BEGIN:\n",
            "    intake_submitted: lawyer_review\n",
            "  lawyer_review:\n",
            "    approved: END\n",
            "    rejected: END\n",
            "  END: {}\n",
            "---\n",
            "\n",
            "Guieb & Shook P.C., trading as Neon Law\n",
            "Write to contact@neonlaw.com or use the Neon Law portal.\n",
        );
        let line = template
            .lines()
            .position(|line| line.contains("trading as Neon Law"))
            .expect("the body carries the trade-name claim")
            + 1;
        std::fs::write(&path, template).unwrap();

        let mut errors: Vec<Finding> = Vec::new();
        let mut warnings: Vec<Finding> = Vec::new();
        let mut declared = std::collections::BTreeMap::new();
        lint_project_template(&path, &[], false, &mut declared, &mut errors, &mut warnings);
        let messages: Vec<String> = errors.into_iter().map(|error| error.message).collect();
        assert!(
            messages.iter().any(|message| {
                message.starts_with(&format!("{FIRM_TRADE_NAME_CODE}: line {line} "))
                    && message.contains("Neon Law")
                    && message.contains(store::seed::FIRM_ENTITY_NAME)
            }),
            "{messages:?}"
        );
        // The spelled legal name also draws the name-the-Firm-by-role warning.
        assert!(
            warnings
                .iter()
                .all(|warning| warning.message.starts_with(super::FIRM_ROLE_NAME_CODE)),
            "{warnings:?}"
        );
    }
}

#[cfg(test)]
mod forgejo_gate_tests {
    use super::{
        emit_scaffold, repair_skills, validate_gate, FORGEJO_CD_WORKFLOW, FORGEJO_GATE_WORKFLOW,
        FORGEJO_REQUIRED_CHECK,
    };
    use project_scaffold::forgejo_gate_workflow;
    use std::fs;

    fn scaffold() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        emit_scaffold(
            root.path(),
            "matter-one",
            "www.neonlaw.com",
            "lawyer@example.com",
            "client@example.com",
        )
        .unwrap();
        root
    }

    #[test]
    fn the_forgejo_gate_runs_with_oidc_on_pull_requests() {
        let workflow = forgejo_gate_workflow();
        let parsed: serde_yaml::Value = serde_yaml::from_str(&workflow).unwrap();
        assert_eq!(parsed["name"].as_str(), Some("gate"));
        assert_eq!(
            parsed["on"],
            serde_yaml::from_str::<serde_yaml::Value>("{pull_request: null}").unwrap()
        );
        let jobs = parsed["jobs"].as_mapping().unwrap();
        assert_eq!(jobs.len(), 1, "one job, one context: {workflow}");
        let gate = &parsed["jobs"]["gate"];
        assert!(gate["name"].is_null(), "the job is named by its key");
        assert_eq!(gate["enable-openid-connect"].as_bool(), Some(true));
        let steps = gate["steps"].as_sequence().unwrap();
        assert!(
            steps.iter().all(|step| step["uses"].is_null()),
            "plain shell only, no action repository to mirror"
        );
        let last = steps.last().unwrap();
        assert_eq!(last["run"].as_str(), Some("navigator project gate --ci"));
        let install = steps[1]["run"].as_str().unwrap();
        assert!(install.contains("navigator.yaml"), "{install}");
        assert!(
            install.contains("sha256"),
            "the release is verified: {install}"
        );
        assert!(workflow.contains(FORGEJO_REQUIRED_CHECK));
        // Rendered, not templated: no Rust format braces survive.
        assert!(!workflow.contains("{{{"), "{workflow}");
        assert!(workflow.contains("${{ forgejo.ref }}"), "{workflow}");
        assert!(
            workflow.contains("\"${SERVER_URL%/}/${REPOSITORY}.git\""),
            "{workflow}"
        );
    }

    #[test]
    fn a_forgejo_scaffold_carries_both_workflows_and_passes_its_own_validation() {
        let root = scaffold();
        assert_eq!(
            fs::read_to_string(root.path().join(FORGEJO_GATE_WORKFLOW)).unwrap(),
            forgejo_gate_workflow()
        );
        assert_eq!(
            fs::read_to_string(root.path().join(FORGEJO_CD_WORKFLOW)).unwrap(),
            project_scaffold::forgejo_cd_workflow()
        );
        assert!(!root.path().join(".github").exists());
        assert_eq!(
            validate_gate(root.path(), Some("matter-one"), false).errors,
            0
        );
    }

    #[test]
    fn the_gate_closes_forgejo_to_the_generated_workflow() {
        let root = scaffold();
        let gate = root.path().join(FORGEJO_GATE_WORKFLOW);
        fs::write(&gate, "name: gate\non: [push]\n").unwrap();
        assert_eq!(
            validate_gate(root.path(), Some("matter-one"), false).errors,
            1
        );
        fs::write(&gate, forgejo_gate_workflow()).unwrap();
        let cd = root.path().join(FORGEJO_CD_WORKFLOW);
        fs::write(&cd, "name: cd\non: [push]\n").unwrap();
        assert_eq!(
            validate_gate(root.path(), Some("matter-one"), false).errors,
            1
        );
        fs::write(&cd, project_scaffold::forgejo_cd_workflow()).unwrap();
        fs::write(
            root.path().join(".forgejo/workflows/extra.yml"),
            "name: extra\n",
        )
        .unwrap();
        assert_eq!(
            validate_gate(root.path(), Some("matter-one"), false).errors,
            1
        );
    }

    #[test]
    fn repair_restores_a_drifted_or_missing_forgejo_gate() {
        let root = scaffold();
        let path = root.path().join(FORGEJO_GATE_WORKFLOW);
        fs::write(&path, "name: gate\non: [push]\n").unwrap();
        assert_eq!(
            repair_skills(root.path()).unwrap(),
            vec![FORGEJO_GATE_WORKFLOW.to_string()]
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), forgejo_gate_workflow());
        assert!(repair_skills(root.path()).unwrap().is_empty());

        fs::remove_dir_all(root.path().join(".forgejo")).unwrap();
        assert_eq!(
            repair_skills(root.path()).unwrap(),
            vec![
                FORGEJO_GATE_WORKFLOW.to_string(),
                FORGEJO_CD_WORKFLOW.to_string()
            ]
        );
    }

    /// An earlier release's generated GitHub files: the CODEOWNERS rule and
    /// thin callers of Navigator's reusable workflows.
    fn write_generated_github_files(root: &std::path::Path) {
        fs::create_dir_all(root.join(".github/workflows")).unwrap();
        fs::write(
            root.join(".github/CODEOWNERS"),
            "# CODEOWNERS\n\n* @shicholas\n",
        )
        .unwrap();
        fs::write(
            root.join(".github/workflows/ci.yml"),
            "jobs:\n  ci:\n    uses: neon-law/navigator/.github/workflows/project-gate.yml@26.12.3\n",
        )
        .unwrap();
        fs::write(
            root.join(".github/workflows/cd.yml"),
            "jobs:\n  publish:\n    uses: neon-law/navigator/.github/workflows/project-publish.yml@26.12.3\n",
        )
        .unwrap();
        fs::write(
            root.join(".github/workflows/automerge.yml"),
            "name: automerge\n\njobs:\n  enable-automerge:\n    runs-on: ubuntu-latest\n",
        )
        .unwrap();
    }

    #[test]
    fn the_gate_refuses_a_github_directory_and_sync_skills_removes_the_generated_files() {
        let root = scaffold();
        write_generated_github_files(root.path());
        assert!(validate_gate(root.path(), Some("matter-one"), false).errors > 0);
        let mut removed = repair_skills(root.path()).unwrap();
        removed.sort();
        assert_eq!(
            removed,
            [
                ".github/CODEOWNERS",
                ".github/workflows/automerge.yml",
                ".github/workflows/cd.yml",
                ".github/workflows/ci.yml",
            ]
        );
        assert!(!root.path().join(".github").exists());
        assert_eq!(
            validate_gate(root.path(), Some("matter-one"), false).errors,
            0
        );
    }

    #[test]
    fn sync_skills_keeps_a_hand_written_github_file_for_the_gate_to_report() {
        let root = scaffold();
        write_generated_github_files(root.path());
        fs::write(
            root.path().join(".github/workflows/ci.yml"),
            "name: local\n",
        )
        .unwrap();
        let removed = repair_skills(root.path()).unwrap();
        assert!(!removed.contains(&".github/workflows/ci.yml".to_string()));
        assert!(root.path().join(".github/workflows/ci.yml").exists());
        assert!(!root.path().join(".github/CODEOWNERS").exists());
        assert!(validate_gate(root.path(), Some("matter-one"), false).errors > 0);
    }

    #[test]
    fn the_gate_requires_both_forgejo_workflows() {
        let root = scaffold();
        fs::remove_file(root.path().join(FORGEJO_CD_WORKFLOW)).unwrap();
        assert_eq!(
            validate_gate(root.path(), Some("matter-one"), false).errors,
            1
        );
    }

    #[test]
    fn a_forgejo_scaffold_is_a_valid_headless_source_tree() {
        let root = scaffold();
        let tree = crate::projects::source_import::tree_from_checkout(root.path()).unwrap();
        assert!(tree.files.contains_key(FORGEJO_GATE_WORKFLOW));
        assert!(tree.files.contains_key(FORGEJO_CD_WORKFLOW));
    }

    /// The blueprint's locked decision: the scaffold bytes are shared with
    /// the CLI scaffold generator — one source of truth, asserted equal by
    /// test. `project_scaffold::forgejo_seed_files` is exactly what the
    /// server commits through `ForgeService::initialize_source`, and what
    /// this CLI writes through `emit_scaffold` for the same inputs.
    #[test]
    fn the_shared_seed_set_is_byte_identical_to_the_cli_scaffold() {
        let root = scaffold();
        let source = project_scaffold::ScaffoldSource {
            code: "matter-one",
            host: "www.neonlaw.com",
            lawyer_dri: "lawyer@example.com",
            client_dri: "client@example.com",
            legal_plan: None,
            version: crate::cli_version(),
        };
        let seeded = project_scaffold::forgejo_seed_files(&source);
        assert!(
            seeded.iter().any(|(path, _)| path == FORGEJO_GATE_WORKFLOW),
            "the Forgejo seed set carries the gate"
        );
        for (relative, contents) in seeded {
            assert_eq!(
                fs::read_to_string(root.path().join(&relative)).unwrap(),
                contents,
                "{relative} forked from the CLI scaffold"
            );
        }
    }
}

#[cfg(test)]
mod empty_source_tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// A pitch Project's repository opened with an empty source: a `.git`
    /// with nothing tracked and scaffold remnants such as a root LICENSE.
    fn half_opened(origin: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "--quiet"]);
        std::fs::write(dir.path().join("LICENSE"), "licence\n").unwrap();
        if let Some(origin) = origin {
            git(dir.path(), &["remote", "add", "origin", origin]);
        }
        dir
    }

    #[test]
    fn a_git_checkout_with_nothing_tracked_and_no_readme_or_manifest_is_an_empty_source() {
        let dir = half_opened(None);
        assert!(is_empty_source(dir.path()));

        // Tracked content, a README, or a manifest is a different problem.
        let tracked = half_opened(None);
        git(tracked.path(), &["add", "LICENSE"]);
        assert!(!is_empty_source(tracked.path()), "tracked files");
        let readme = half_opened(None);
        std::fs::write(readme.path().join("README.md"), "# readme\n").unwrap();
        assert!(!is_empty_source(readme.path()), "a README");
        let manifest = half_opened(None);
        std::fs::write(manifest.path().join(PROJECT_MANIFEST), "project: acme\n").unwrap();
        assert!(!is_empty_source(manifest.path()), "a manifest");
        let plain = tempfile::tempdir().unwrap();
        std::fs::write(plain.path().join("LICENSE"), "licence\n").unwrap();
        assert!(!is_empty_source(plain.path()), "not a git checkout");
    }

    #[test]
    fn the_report_names_the_resume_command_with_the_code_from_the_origin() {
        let dir = half_opened(Some(
            "https://forge.example.test/sample-firm/pitch-acme.git",
        ));
        let message = needs_scaffold_resume(dir.path()).unwrap();
        assert!(message.contains("needs scaffold resume"), "{message}");
        assert!(
            message.contains(&format!(
                "`navigator project scaffold --resume pitch-acme --dir {}`",
                dir.path().display()
            )),
            "{message}"
        );
        assert!(needs_scaffold_resume(tempfile::tempdir().unwrap().path()).is_none());
    }

    #[test]
    fn without_a_usable_origin_the_code_falls_back_to_the_directory_then_a_placeholder() {
        let parent = tempfile::tempdir().unwrap();
        let named = parent.path().join("pitch-acme");
        std::fs::create_dir(&named).unwrap();
        git(&named, &["init", "--quiet"]);
        let message = needs_scaffold_resume(&named).unwrap();
        assert!(message.contains("--resume pitch-acme "), "{message}");

        let odd = parent.path().join("Not A Code");
        std::fs::create_dir(&odd).unwrap();
        git(&odd, &["init", "--quiet"]);
        let message = needs_scaffold_resume(&odd).unwrap();
        assert!(message.contains("--resume <project-code> "), "{message}");
        assert!(
            message.contains('\''),
            "a path with spaces is quoted: {message}"
        );
    }

    #[test]
    fn only_untracked_root_licence_files_of_an_empty_source_are_removed() {
        let dir = half_opened(None);
        std::fs::write(dir.path().join("copying.txt"), "x\n").unwrap();
        std::fs::write(dir.path().join("NOTES.md"), "keep\n").unwrap();
        std::fs::create_dir(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("docs").join("LICENSE"), "keep\n").unwrap();
        assert_eq!(
            remove_root_licence_files(dir.path()).unwrap(),
            ["LICENSE", "copying.txt"]
        );
        assert!(dir.path().join("NOTES.md").exists());
        assert!(dir.path().join("docs").join("LICENSE").exists());

        let tracked = half_opened(None);
        git(tracked.path(), &["add", "LICENSE"]);
        assert!(remove_root_licence_files(tracked.path()).is_err());
        assert!(
            tracked.path().join("LICENSE").exists(),
            "tracked content is never removed"
        );
    }

    #[test]
    fn sync_skills_reports_an_empty_source_as_needing_a_resume_not_a_missing_readme() {
        let dir = half_opened(Some("https://forge.example.test/sample-firm/pitch-acme"));
        let error = repair_skills(dir.path()).unwrap_err().to_string();
        assert!(error.contains("needs scaffold resume"), "{error}");
        assert!(error.contains("--resume pitch-acme"), "{error}");

        // A checkout that merely lost its README keeps the plain refusal.
        let lost = half_opened(None);
        git(lost.path(), &["add", "LICENSE"]);
        let error = repair_skills(lost.path()).unwrap_err().to_string();
        assert!(error.contains("missing README.md"), "{error}");
    }

    /// Every pass over a checkout reports a file it cannot read or trust and
    /// keeps going to the next.
    #[test]
    fn each_pass_reports_or_skips_a_file_it_cannot_use() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "--quiet"]);
        let put = |relative: &str, bytes: &[u8]| {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        put("AGENTS.md", b"\xff not UTF-8");
        put(".agents/skills/sample/SKILL.md", b"\xff not UTF-8");
        put(".agents/skills/sample/reference.yaml", b"note: synthetic\n");
        put("blobs/unreadable.yaml", b"\xff not UTF-8");
        put("blobs/notes.md", b"# not a pointer\n");
        put(".agents/node_modules/sample.md", b"# vendored\n");
        std::os::unix::fs::symlink("AGENTS.md", root.join("linked.md")).unwrap();
        let files = git_tracked_and_stageable_files(root).unwrap();
        assert!(!files.contains(&root.join("linked.md")), "{files:?}");

        let mut warnings = Vec::new();
        validate_client_visibility(root, None, &mut warnings);
        validate_firm_role_prose(root, false, &mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        let mut errors = Vec::new();
        validate_documented_cli(root, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        validate_layout(root, &mut errors, &mut warnings);
        let said = |errors: &[Finding], text: &str| {
            errors.iter().any(|finding| finding.message.contains(text))
        };
        assert!(said(&errors, "forbidden `node_modules` path"), "{errors:?}");

        // Saved mail needs a readable pointer to its bytes.
        put("mail/message.eml", b"Subject: Synthetic\r\n\r\nBody\r\n");
        put("blobs/mail/message.eml.yaml", b"not: a pointer\n");
        let mut errors = Vec::new();
        validate_tracked_files(root, false, &mut errors, &mut warnings);
        assert!(said(&errors, "check saved mail:"), "{errors:?}");
    }

    /// A deleted path under a file, or a name that is not UTF-8, stops the listing.
    #[test]
    fn an_index_git_cannot_resolve_on_disk_stops_the_listing() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "--quiet"]);
        std::fs::create_dir(root.join("notes")).unwrap();
        std::fs::write(root.join("notes/a.md"), "# a\n").unwrap();
        git(root, &["add", "notes/a.md"]);
        std::fs::remove_dir_all(root.join("notes")).unwrap();
        assert!(git_tracked_and_stageable_files(root).unwrap().is_empty());
        std::fs::write(root.join("notes"), "now a file\n").unwrap();
        let error = git_tracked_and_stageable_files(root).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotADirectory);

        git(root, &["rm", "--quiet", "--cached", "notes/a.md"]);
        let blob =
            super::super::lifecycle::git_text(root, &["hash-object", "-w", "notes"]).unwrap();
        let mut entry = format!("100644,{blob},").into_bytes();
        entry.extend_from_slice(b"caf\xe9.md");
        let status = std::process::Command::new("git")
            .args(["update-index", "--add", "--cacheinfo"])
            .arg(std::ffi::OsStr::from_bytes(&entry))
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success());
        let error = git_tracked_and_stageable_files(root).unwrap_err();
        assert!(error.to_string().contains("non-UTF-8 path"), "{error}");

        let broken = tempfile::tempdir().unwrap();
        std::fs::write(broken.path().join(".git"), "not a gitfile\n").unwrap();
        let error = git_tracked_and_stageable_files(broken.path()).unwrap_err();
        assert!(error.to_string().contains("gitfile"), "{error}");
    }

    /// Without a working `git`, a checkout cannot be listed or initialized.
    #[test]
    fn a_missing_or_failing_git_is_named() {
        use std::os::unix::fs::PermissionsExt as _;
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_missing_or_failing_git_is_named"
        )) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        std::env::set_var("PATH", &bin);
        let error = git_tracked_and_stageable_files(dir.path()).unwrap_err();
        assert!(error.to_string().contains("could not run git"), "{error}");
        let git = bin.join("git");
        std::fs::write(&git, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let error = git_tracked_and_stageable_files(dir.path()).unwrap_err();
        assert!(
            error.to_string().contains("exited unsuccessfully"),
            "{error}"
        );
        let emit = |code: &str| {
            emit_scaffold(
                &dir.path().join(code),
                code,
                "navigator.example.test",
                "lawyer@example.com",
                "client@example.com",
            )
            .unwrap_err()
            .to_string()
        };
        assert!(emit("sample-matter").contains("git init failed"));
        assert!(emit("Not A Code").contains("invalid immutable Project code"));
    }

    /// A scaffold emitted over a file the gate refuses fails, and the repair
    /// command names a canonical file it cannot replace.
    #[test]
    fn a_scaffold_or_repair_blocked_by_an_existing_path_fails() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sample-matter");
        let emit = || {
            emit_scaffold(
                &root,
                "sample-matter",
                "navigator.example.test",
                "lawyer@example.com",
                "client@example.com",
            )
        };
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("LICENSE"), "licence\n").unwrap();
        let error = emit().unwrap_err();
        assert!(error.to_string().contains("failed its gate"), "{error:#}");
        std::fs::remove_file(root.join("LICENSE")).unwrap();
        emit().unwrap();

        // Edited copies of moved and retired skills stay.
        for name in ["analyze-memo", "legal-writing", "server"] {
            let skill = root.join(format!(".agents/skills/{name}/SKILL.md"));
            std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
            std::fs::write(&skill, "# Edited here\n").unwrap();
        }
        git(&root, &["add", "README.md"]);
        repair_skills(&root).unwrap();
        assert!(root.join(".agents/skills/analyze-memo/SKILL.md").is_file());

        // A release copy in a folder that cannot be written is named, not skipped.
        let name = project_scaffold::workspace_skills::MIGRATED_WORKSPACE_SKILLS[0];
        let (_, canonical) = project_scaffold::WORKSPACE_SKILLS
            .iter()
            .find(|(skill, _)| *skill == name)
            .unwrap();
        let folder = root.join(format!(".agents/skills/{name}"));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), canonical).unwrap();
        let writable = std::fs::metadata(&folder).unwrap().permissions();
        let mut locked = writable.clone();
        locked.set_readonly(true);
        std::fs::set_permissions(&folder, locked).unwrap();
        let refused = repair_skills(&root);
        std::fs::set_permissions(&folder, writable).unwrap();
        assert!(refused.is_err());
        assert!(folder.join("SKILL.md").is_file());

        let settings = root.join(CLAUDE_SETTINGS);
        std::fs::remove_file(&settings).unwrap();
        std::fs::create_dir(&settings).unwrap();
        assert!(repair_skills(&root).is_err());
        std::fs::remove_file(root.join(".gitignore")).unwrap();
        std::fs::create_dir(root.join(".gitignore")).unwrap();
        assert!(repair_root_gitignore(&root, &mut Vec::new()).is_err());
    }

    /// A layout warning is printed by the full gate and by the tracked-file
    /// check, and neither counts it as a failure.
    #[test]
    fn a_shortened_gitignore_warns_without_failing_the_tracked_file_check() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "--quiet"]);
        std::fs::write(root.join(".gitignore"), "*.tmp\n").unwrap();
        std::fs::create_dir_all(root.join("documents/mail")).unwrap();
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        validate_tracked_files(root, false, &mut errors, &mut warnings);
        assert_eq!(validate_tracked_files_only(root), errors.len());
        let outcome = validate_gate(root, Some("sample-matter"), false);
        assert!(outcome.warnings > 0);
    }

    /// Legacy pointers that would overwrite a different Blob stay where they are.
    #[test]
    fn a_legacy_pointer_that_conflicts_with_its_blob_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let pointer = |version: u32| {
            format!(
                "kind: letter\nvisibility: internal\ncurrent_version:\n  version: {version}\n  asset_id: 00000000-0000-4000-8000-000000000001\n  created_at: 2026-01-01T00:00:00Z\n  sha256: '{}'\n  size_bytes: 1\n",
                "0".repeat(64)
            )
        };
        for (folder, version) in [("documents", 1), ("blobs", 2)] {
            std::fs::create_dir(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("a.pdf.yaml"), pointer(version)).unwrap();
        }
        let mut errors = Vec::new();
        validate_documents_gitignore(root, true, &mut errors, &mut Vec::new());
        assert!(
            errors[0]
                .message
                .contains("could not move the legacy pointers"),
            "{errors:?}"
        );
        std::fs::remove_dir_all(root.join("documents")).unwrap();
        std::os::unix::fs::symlink(root.join("blobs"), root.join("documents")).unwrap();
        let mut errors = Vec::new();
        validate_documents_gitignore(root, true, &mut errors, &mut Vec::new());
        assert!(
            errors[0].message.contains("could not read `documents/`"),
            "{errors:?}"
        );
    }

    #[test]
    fn a_file_without_frontmatter_claims_no_firm_name() {
        assert!(firm_trade_name_claims("Trading as Neon Law\n").is_empty());
        assert!(california_law_firm_entity_claims("This letter engages Sample LLC\n").is_empty());
        let closing = "---\nkind: offboarding\njurisdiction: CA\n---\nSample PLLC confirms that it completed its work.\n";
        assert_eq!(california_law_firm_entity_claims(closing), [5]);
    }
}
