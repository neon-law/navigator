//! Offline layout gate for the Firm workspace repository.

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{ensure, Context as _, Result};
use serde::Deserialize;
use walkdir::WalkDir;

const MANIFEST: &str = "workspace.yaml";
const CLAUSES: &str = "clauses/library.yaml";

/// Compose a local draft with the library bound by workspace sync.
pub(crate) fn compose_project_draft(path: &Path, contents: &str) -> Result<Option<String>> {
    if !contents.contains("{{>") {
        return Ok(None);
    }
    let path = path.canonicalize()?;
    let Some(project) = path
        .ancestors()
        .skip(1)
        .find(|dir| dir.join(super::manifest::FILE).is_file())
    else {
        return Ok(None);
    };
    let library = project_clauses(project)?;
    if library.is_empty() {
        return Ok(None);
    }
    rules::clauses::compile_for_firm(contents, &library)
        .map(Some)
        .map_err(anyhow::Error::msg)
}

pub(super) fn project_clauses(project: &Path) -> Result<Vec<rules::clauses::LibraryClause>> {
    let linked = super::doctor::linked_firms(project);
    let firm = match linked.as_slice() {
        [] => return Ok(Vec::new()),
        [firm] if model::workspace::is_valid_slug(firm) => firm,
        _ => anyhow::bail!("the Project has inconsistent local Firm links; run navigator sync"),
    };
    let binding = super::lifecycle::git(
        project,
        &[
            "ls-files",
            "--",
            super::workspace_skills::CODEX_OVERRIDE,
            ".claude/rules",
            ".claude/skills",
        ],
    )?;
    ensure!(
        project.join(".git").exists() && binding.status.success() && binding.stdout.is_empty(),
        "Firm Clause libraries require the untracked workspace binding created by navigator sync"
    );
    for path in [
        super::workspace_skills::CODEX_OVERRIDE,
        ".claude",
        ".claude/rules",
        ".claude/skills",
    ] {
        ensure!(
            !project
                .join(path)
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_symlink()),
            "workspace binding containers must stay inside the Project checkout"
        );
    }
    if let Some(declared) = super::manifest::read(project).and_then(|manifest| manifest.firm) {
        if model::workspace::is_valid_slug(&declared) && declared.parse::<uuid::Uuid>().is_err() {
            ensure!(
                declared == *firm,
                "the synced Firm link disagrees with the Project manifest; run navigator sync"
            );
        }
    }
    let workspace = project
        .parent()
        .context("Project has no workspace parent")?;
    let Some(firm_dir) = clause_checkout(workspace, firm) else {
        return Ok(Vec::new());
    };
    let clauses = library_file(&firm_dir, CLAUSES)?;
    let retainers = library_file(&firm_dir, rules::retainers::LIBRARY_FILE)?;
    rules::retainers::firm_library(clauses.as_deref(), retainers.as_deref())
        .map_err(anyhow::Error::msg)
}

/// One file of the synced Firm Library checkout, or `None` when absent.
fn library_file(firm_dir: &Path, name: &str) -> Result<Option<String>> {
    let path = firm_dir.join(name);
    match path.symlink_metadata() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        result => ensure!(
            result?.is_file(),
            "Firm Library `{name}` must be a regular file"
        ),
    }
    let canonical = path.canonicalize()?;
    ensure!(
        canonical.starts_with(firm_dir),
        "Firm Library `{name}` must stay in the synced Firm checkout"
    );
    fs::read_to_string(canonical)
        .map(Some)
        .with_context(|| format!("read the synced Firm Library `{name}`"))
}

fn clause_checkout(workspace: &Path, firm: &str) -> Option<std::path::PathBuf> {
    use super::workspace_skills::{FIRM_DIRECTORY, FIRM_LIBRARY_DIRECTORY};

    fn origin(path: &Path) -> Option<String> {
        if !path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir())
            || !path.join(".git").exists()
        {
            return None;
        }
        super::lifecycle::git_text(path, &["config", "--local", "--get", "remote.origin.url"]).ok()
    }

    let rules_dir = workspace.join(FIRM_DIRECTORY).join(firm);
    let rules_origin = origin(&rules_dir)?;
    let (namespace, repository) = rules_origin.trim_end_matches('/').rsplit_once('/')?;
    if matches!(repository, "library" | "library.git") {
        return Some(rules_dir);
    }

    let library_dir = workspace.join(FIRM_LIBRARY_DIRECTORY).join(firm);
    let library_origin = origin(&library_dir)?;
    let (library_namespace, repository) = library_origin.trim_end_matches('/').rsplit_once('/')?;
    (namespace == library_namespace && matches!(repository, "library" | "library.git"))
        .then_some(library_dir)
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    FirmWorkspace,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[serde(rename = "kind")]
    _kind: Kind,
    retainer: Option<String>,
}

pub(super) fn recognizes(root: &Path) -> bool {
    root.join(MANIFEST).symlink_metadata().is_ok()
        || root.file_name().is_some_and(|name| name == "workspace")
            && !root.join(super::manifest::FILE).exists()
}

pub(super) fn gate(root: &Path) -> ExitCode {
    match validate(root) {
        Ok(()) => {
            println!("Validated Firm workspace layout");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project gate: Firm workspace: {error:#}");
            ExitCode::from(1)
        }
    }
}

fn validate(root: &Path) -> Result<()> {
    for entry in WalkDir::new(root)
        .min_depth(1)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| entry.depth() != 1 || entry.file_name() != ".git")
    {
        let entry = entry?;
        let path = entry.path().strip_prefix(root)?;
        let relative = path.to_str().context("workspace paths must be UTF-8")?;
        let file = entry.file_type().is_file();
        let directory = entry.file_type().is_dir();
        let components: Vec<_> = relative.split('/').collect();
        let allowed = match components.as_slice() {
            ["README.md" | "AGENTS.md" | MANIFEST | ".gitignore"]
            | ["drafts" | "skills", ".gitkeep"]
            | ["clauses", "library.yaml"] => file,
            ["drafts" | "skills" | "clauses" | ".github"] => directory,
            ["drafts", name] => file && name.strip_suffix(".md").is_some_and(valid_template_code),
            ["skills", name] if directory => {
                ensure!(
                    model::workspace::is_valid_slug(name),
                    "invalid skill directory `{relative}`"
                );
                require_file(root, &format!("{relative}/SKILL.md"))?;
                true
            }
            ["skills", _, _, ..] | [".github", _, ..] => file || directory,
            _ => false,
        };
        ensure!(allowed, "unexpected workspace path `{relative}`");
    }

    for path in ["README.md", "AGENTS.md", MANIFEST, CLAUSES] {
        require_file(root, path)?;
    }
    for path in ["drafts", "skills"] {
        ensure!(root.join(path).is_dir(), "missing directory `{path}/`");
    }

    let manifest: Manifest =
        serde_yaml::from_str(&fs::read_to_string(root.join(MANIFEST))?).context(MANIFEST)?;
    if let Some(code) = manifest.retainer {
        ensure!(
            valid_template_code(&code),
            "{MANIFEST}: invalid retainer template code"
        );
    }
    let clauses = fs::read_to_string(root.join(CLAUSES)).context(CLAUSES)?;
    rules::clauses::parse_library(&clauses)
        .map_err(anyhow::Error::msg)
        .context(CLAUSES)?;
    Ok(())
}

fn require_file(root: &Path, path: &str) -> Result<()> {
    ensure!(
        root.join(path)
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file()),
        "expected a regular file at `{path}`"
    );
    Ok(())
}

fn valid_template_code(code: &str) -> bool {
    !code.is_empty()
        && code.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::{compose_project_draft, fs, CLAUSES};
    use crate::commands::{fix_gate_markdown, ProjectGateMarkdownFilter};

    #[test]
    fn project_draft_uses_only_its_synced_firm_clauses() {
        let workspace = tempfile::tempdir().unwrap();
        let letter = "---\nkind: letter\nquestionnaire:\n  BEGIN: {_ : END}\nclauses:\n  example: {source: firm_example@1}\n---\n{{> example}}\n";
        // A draft outside any Project has no library to compose with.
        let loose = workspace.path().join("loose.md");
        fs::write(&loose, letter).unwrap();
        assert!(compose_project_draft(&loose, letter).unwrap().is_none());
        for firm in ["sample-first", "sample-second"] {
            let project = workspace.path().join(firm);
            let rules_checkout = workspace.path().join(".firm").join(firm);
            let library_checkout = workspace.path().join(".firm-library").join(firm);
            let library = library_checkout.join(CLAUSES);
            fs::create_dir_all(library.parent().unwrap()).unwrap();
            fs::create_dir_all(&rules_checkout).unwrap();
            fs::create_dir_all(&project).unwrap();
            for dir in [&project, &rules_checkout, &library_checkout] {
                assert!(super::super::lifecycle::git(dir, &["init", "-q"])
                    .unwrap()
                    .status
                    .success());
            }
            for (dir, repository) in [
                (&rules_checkout, "workspace"),
                (&library_checkout, "library"),
            ] {
                let url = format!("https://forge.example.test/{firm}/{repository}.git");
                assert!(
                    super::super::lifecycle::git(dir, &["remote", "add", "origin", &url])
                        .unwrap()
                        .status
                        .success()
                );
            }
            fs::write(project.join("navigator.yaml"), format!("firm: {firm}\n")).unwrap();
            fs::write(
                project.join("AGENTS.override.md"),
                format!("<!-- navigator: Firm {firm} -->\n"),
            )
            .unwrap();
            let draft = project.join("sample.md");
            fs::write(&draft, letter).unwrap();
            let gate_findings = || {
                fix_gate_markdown(
                    &project,
                    &ProjectGateMarkdownFilter::new(&project),
                    true,
                    false,
                )
                .unwrap()
                .remaining
            };
            if firm == "sample-first" {
                fs::write(
                    library,
                    "firm_example@1:\n  kind: letter\n  body: The Firm clause.\n",
                )
                .unwrap();
                let composed = compose_project_draft(&draft, letter).unwrap().unwrap();
                assert!(composed.contains("The Firm clause."));
                assert!(!gate_findings()
                    .iter()
                    .any(|v| matches!(v.code, "N118" | "N132")));
                assert!(
                    super::super::lifecycle::git(&project, &["add", "AGENTS.override.md"])
                        .unwrap()
                        .status
                        .success()
                );
                let tracked = compose_project_draft(&draft, letter).unwrap_err();
                assert!(tracked.to_string().contains("untracked workspace binding"));
            } else {
                fs::write(library, "other_clause@1:\n  kind: letter\n  body: Other.\n").unwrap();
                let message = compose_project_draft(&draft, letter).unwrap_err();
                assert!(message.to_string().contains("unknown Clause version"));
                assert!(gate_findings()
                    .iter()
                    .any(|v| { v.code == "N132" && v.message.contains("unknown Clause version") }));
            }
        }
    }

    /// Each inconsistency in the synced binding stops composition with its reason;
    /// a library held in the rules checkout itself is read from there.
    #[test]
    fn an_inconsistent_firm_binding_is_refused_with_its_reason() {
        use super::super::lifecycle::git;
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        let project = root.join("matter");
        let firm = root.join(".firm/sample-firm");
        for dir in [&project, &firm] {
            fs::create_dir_all(dir).unwrap();
            assert!(git(dir, &["init", "-q"]).unwrap().status.success());
        }
        fs::write(project.join("navigator.yaml"), "firm: sample-firm\n").unwrap();
        let letter = "---\nkind: letter\n---\n{{> example}}\n";
        let draft = project.join("draft.md");
        fs::write(&draft, letter).unwrap();
        assert!(compose_project_draft(&draft, letter).unwrap().is_none());
        let broken = super::super::test_git::break_command(&["ls-files", "--"]);

        let binding = project.join("AGENTS.override.md");
        let bind = |firm: &str| fs::write(&binding, format!("<!-- navigator: Firm {firm} -->\n"));
        bind("sample-firm").unwrap();
        assert!(super::project_clauses(&project).is_err());
        drop(broken);
        assert_eq!(super::clause_checkout(&root, "absent-firm"), None);
        // No library is synced yet: the rules checkout has no origin.
        assert!(super::project_clauses(&project).unwrap().is_empty());
        let url = "https://forge.example.test/sample-firm/library.git";
        assert!(git(&firm, &["remote", "add", "origin", url])
            .unwrap()
            .status
            .success());
        assert!(super::project_clauses(&project).unwrap().is_empty());

        let library = firm.join(CLAUSES);
        fs::create_dir_all(&library).unwrap();
        let error = super::project_clauses(&project).unwrap_err();
        assert!(
            error.to_string().contains("must be a regular file"),
            "{error:#}"
        );
        fs::remove_dir(&library).unwrap();
        fs::write(&library, b"\xff").unwrap();
        let error = super::project_clauses(&project).unwrap_err();
        assert!(
            error.to_string().contains("read the synced Firm Library"),
            "{error:#}"
        );
        let outside = workspace.path().join("elsewhere");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("library.yaml"), "{}\n").unwrap();
        fs::remove_dir_all(firm.join("clauses")).unwrap();
        std::os::unix::fs::symlink(&outside, firm.join("clauses")).unwrap();
        let error = super::project_clauses(&project).unwrap_err();
        assert!(
            error.to_string().contains("must stay in the synced"),
            "{error:#}"
        );

        // A manifest that names the Firm by id has no slug to disagree with.
        let declared = "project:\n  host: site.example.test\n  name: matter\n  firm: other-firm\n";
        let by_id = declared.replace("other-firm", "00000000-0000-4000-8000-000000000001");
        fs::write(project.join("navigator.yaml"), by_id).unwrap();
        let error = super::project_clauses(&project).unwrap_err();
        assert!(
            error.to_string().contains("must stay in the synced"),
            "{error:#}"
        );
        fs::write(project.join("navigator.yaml"), declared).unwrap();
        let error = super::project_clauses(&project).unwrap_err();
        assert!(error.to_string().contains("disagrees with"), "{error:#}");
        let rules = project.join(".claude/rules");
        fs::create_dir_all(rules.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&outside, &rules).unwrap();
        let error = super::project_clauses(&project).unwrap_err();
        assert!(error.to_string().contains("must stay inside"), "{error:#}");
        fs::remove_file(&rules).unwrap();
        fs::create_dir(&rules).unwrap();
        std::os::unix::fs::symlink(
            "../../../.firm/other-firm/AGENTS.md",
            rules.join("AGENTS.md"),
        )
        .unwrap();
        let error = super::project_clauses(&project).unwrap_err();
        assert!(
            error.to_string().contains("inconsistent local Firm links"),
            "{error:#}"
        );
    }

    /// The workspace manifest may name a retainer Template by its code.
    #[test]
    fn a_workspace_manifest_names_its_retainer_by_code() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        for folder in ["drafts", "skills", "clauses"] {
            fs::create_dir(root.join(folder)).unwrap();
        }
        for file in ["README.md", "AGENTS.md"] {
            fs::write(root.join(file), "# Sample\n").unwrap();
        }
        fs::write(
            root.join(CLAUSES),
            "firm_example@1:\n  kind: letter\n  body: The Firm clause.\n",
        )
        .unwrap();
        for (retainer, accepted) in [
            ("", true),
            ("retainer: sample_letter\n", true),
            ("retainer: Not a code\n", false),
        ] {
            let manifest = format!("kind: firm_workspace\n{retainer}");
            fs::write(root.join(super::MANIFEST), manifest).unwrap();
            let checked = super::validate(root);
            assert_eq!(checked.is_ok(), accepted, "{retainer}: {checked:?}");
        }
    }
}
