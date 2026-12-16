use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use uuid::Uuid;

use base64::Engine;
use regex::Regex;

use super::super::feedback_check::{private_terms, ProjectRead};
use super::super::forge::{Forge, ReviewRequest};
use super::super::forge_forgejo::ForgejoForge;
use super::super::forge_github::GitHubForge;
use super::super::lifecycle::{git_text, github_token};
use super::super::release_review::ReleaseForge;
use super::{
    folders, inventory, read_owned, workspace, Destination, LayerTarget, Ledger, Pending, Snapshot,
    CLAUDE_SKILLS, FIRM_DIRECTORY, SKILLS,
};

const RELEASE_REPO: &str = "https://github.com/neon-law/navigator.git";
const CATALOG: &str = "project-scaffold/src/workspace_skills.rs";

#[allow(clippy::too_many_lines)]
pub(super) async fn move_skill(
    name: &str,
    target: LayerTarget,
    dir: Option<&Path>,
    firm: Option<&str>,
    host: Option<&str>,
    dry_run: bool,
) -> Result<()> {
    ensure!(
        model::workspace::is_valid_slug(name),
        "expected a skill folder name"
    );
    let root = workspace(dir)?;
    let skills = root.join(SKILLS);
    ensure!(
        fs::symlink_metadata(&skills)?.is_dir()
            && fs::symlink_metadata(root.join(".agents"))?.is_dir(),
        "workspace skill folders must be real directories"
    );
    let owned = read_owned(&skills);
    ensure!(
        !owned.contains(&format!("skill:{name}")),
        "{name} belongs to the release layer"
    );
    let source = Snapshot::read(&skills.join(name)).context("read workspace-local skill")?;
    let destination = match target {
        LayerTarget::Firm => Destination::Firm(select_firm(&root, firm)?),
        LayerTarget::Release => {
            ensure!(firm.is_none(), "--firm applies only to a Firm move");
            Destination::Release
        }
    };

    let temp = tempfile::tempdir()?;
    let stage = temp.path().join(SKILLS).join(name);
    source.write_to(&stage)?;
    let original = source.markdown()?;
    let rewritten = rewrite(original, name, &destination)?;
    fs::write(stage.join("SKILL.md"), rewritten)?;
    let lint = crate::commands::run_validate_fix(&stage);
    if destination == Destination::Release {
        // Check the original too so an autofix never moves the reported line.
        scan_literals("SKILL.md", original, &[])?;
        let unembedded = source
            .0
            .keys()
            .filter(|path| *path != Path::new("SKILL.md"))
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>();
        ensure!(
            unembedded.is_empty(),
            "WORKSPACE_SKILLS embeds only SKILL.md; release cannot install {}",
            unembedded.join(", ")
        );
        ensure!(
            !source.0[Path::new("SKILL.md")].executable,
            "the release cannot preserve an executable SKILL.md"
        );
    }
    ensure!(
        lint == ExitCode::SUCCESS
            && crate::commands::run_validate_scan(&stage, false) == ExitCode::SUCCESS,
        "skill validation failed"
    );
    ensure!(
        !is_release_skill(name),
        "{name} is reserved by a Navigator release skill"
    );
    let home = std::env::home_dir().context("cannot locate user-level Agent Skills")?;
    report_references(&root, &home, name)?;
    let user_copy = home.join(CLAUDE_SKILLS).join(name).join("SKILL.md");
    if user_copy.is_file() {
        println!("User-level copy remains at {}", user_copy.display());
    }
    match &destination {
        Destination::Firm(slug) => println!(
            "{} a signed review from main to add skills/{name}/ in the {slug} Firm Rules Repository.",
            if dry_run { "Would open" } else { "Preparing" },
        ),
        Destination::Release => println!(
            "{} a signed Navigator pull request to add {SKILLS}/{name}/ and its WORKSPACE_SKILLS entry.",
            if dry_run { "Would open" } else { "Preparing" },
        ),
    }
    let staged = Snapshot::read(&stage)?;
    if dry_run {
        if destination == Destination::Release {
            println!(
                "A live move also checks Navigator's private terms and the local PII analyzer."
            );
        }
        return Ok(());
    }
    if destination == Destination::Release {
        scan_release(&root, name, staged.markdown()?, host).await?;
    }

    let _lock = Ledger::lock(&root)?;
    let mut ledger = Ledger::load(&root)?;
    let source_digest = source.digest();
    ensure!(
        Snapshot::read(&skills.join(name))?.digest() == source_digest,
        "workspace-local skill changed during validation"
    );
    let item = ledger.0.entry(name.to_owned()).or_insert_with(|| Pending {
        name: name.into(),
        destination: destination.clone(),
        id: Uuid::new_v4(),
        source_digest: source_digest.clone(),
        reviewed_digest: String::new(),
        review_url: None,
    });
    ensure!(
        item.destination == destination && item.source_digest == source_digest,
        "{name} already has a pending move for a different destination or source revision"
    );
    if let Some(url) = &item.review_url {
        println!("{url}");
        return Ok(());
    }
    let marked = format!("{}\n\n{}\n", staged.markdown()?.trim_end(), item.marker());
    fs::write(stage.join("SKILL.md"), marked)?;
    let payload = Snapshot::read(&stage)?;
    let reviewed_digest = payload.digest();
    ensure!(
        item.reviewed_digest.is_empty() || item.reviewed_digest == reviewed_digest,
        "the validated skill differs from the pending review; inspect the pending move"
    );
    item.reviewed_digest = reviewed_digest;
    let id = item.id;
    // Persist the review coordinates before pushing so a retry can recover the same branch.
    ledger.save(&root)?;
    let url = deliver(&root, name, id, &destination, &payload).await?;
    ledger
        .0
        .get_mut(name)
        .context("pending move disappeared")?
        .review_url = Some(url.clone());
    ledger.save(&root)?;
    println!("{url}");
    Ok(())
}

fn select_firm(root: &Path, selected: Option<&str>) -> Result<String> {
    let candidates: Vec<_> = folders(&root.join(FIRM_DIRECTORY))?
        .into_iter()
        .filter(|(name, dir)| {
            model::workspace::is_valid_slug(name)
                && fs::symlink_metadata(dir).is_ok_and(|metadata| metadata.is_dir())
        })
        .map(|(name, _)| name)
        .collect();
    if let Some(slug) = selected {
        ensure!(
            candidates.iter().any(|name| name == slug),
            "no checked-out Firm Rules Repository for {slug}"
        );
        return Ok(slug.into());
    }
    let [slug] = candidates.as_slice() else {
        anyhow::bail!(
            "expected one Firm Rules Repository; use --firm with a checked-out Firm slug"
        );
    };
    Ok(slug.clone())
}

fn is_release_skill(name: &str) -> bool {
    project_scaffold::WORKSPACE_SKILLS
        .iter()
        .any(|(existing, _)| *existing == name)
}

fn rewrite(text: &str, name: &str, destination: &Destination) -> Result<String> {
    // Resolve the workspace namespace before rebasing a link at the review destination.
    let links = Regex::new(concat!(
        r"(?P<prefix>\(|`|:\s+)(?:\./)?(?:(?:\.\./)+)?",
        r"(?:(?:\.agents|\.claude)/skills/|\.firm/(?P<firm>[a-z0-9-]+)/skills/)?",
        r"(?:(?P<namespace>[a-z0-9-]+)/)?(?P<skill>[a-z0-9-]+)",
        r"/(?P<file>SKILL\.md|(?:scripts|references|assets)/[a-zA-Z0-9_./-]+)(?P<end>[#)`\s])",
    ))?;
    Ok(links.replace_all(text, |part: &regex::Captures<'_>| {
        let skill = &part["skill"];
        let prefix = &part["prefix"];
        let end = &part["end"];
        let file = &part["file"];
        let namespace = part.name("firm").or_else(|| part.name("namespace")).map(|m| m.as_str());
        match (destination, namespace) {
            (_, None) if skill == name => format!("{prefix}{file}{end}"),
            (Destination::Firm(slug), Some(owner)) if slug == owner => {
                format!("{prefix}../{skill}/{file}{end}")
            }
            (Destination::Release, None) if is_release_skill(skill) => {
                format!("{prefix}../{skill}/{file}{end}")
            }
            (Destination::Firm(_), None) if is_release_skill(skill) => format!(
                "{prefix}https://github.com/neon-law/navigator/blob/main/{SKILLS}/{skill}/{file}{end}"
            ),
            _ => part[0].to_owned(),
        }
    }).into_owned())
}

fn report_references(root: &Path, home: &Path, name: &str) -> Result<()> {
    let reference = Regex::new(&format!(
        r"(?:^|[^a-z0-9-]){}(?:$|[^a-z0-9-])",
        regex::escape(name)
    ))?;
    for row in inventory(root, home)? {
        if row.name == name || row.flags.contains("embedded") {
            continue;
        }
        let source = fs::read_to_string(&row.source_path)?;
        for (index, line) in source.lines().enumerate() {
            if reference.is_match(line) {
                println!("Reference in {}:{}", row.source_path.display(), index + 1);
            }
        }
    }
    Ok(())
}

fn scan_literals(path: &str, text: &str, terms: &[String]) -> Result<()> {
    let findings = crate::feedback_scan::scan(text, terms);
    for hit in &findings {
        eprintln!(
            "{path}:{}: {} (use {})",
            hit.line, hit.kind, hit.placeholder
        );
    }
    ensure!(findings.is_empty(), "release move refused by the PII check");
    Ok(())
}

async fn scan_release(root: &Path, name: &str, text: &str, host: Option<&str>) -> Result<()> {
    let checkouts = super::super::workspace_skills::checkouts(root);
    let mut hosts: BTreeSet<_> = checkouts
        .iter()
        .filter_map(|checkout| checkout.host.clone())
        .collect();
    if let Some(host) = host {
        hosts.insert(crate::credentials::base_url(host));
    }
    let mut terms: Vec<String> = folders(&root.join(FIRM_DIRECTORY))?.into_keys().collect();
    terms.extend(checkouts.into_iter().map(|checkout| checkout.code));
    let sessions = if hosts.is_empty() {
        vec![crate::remote::resolve(None)
            .context("resolve private terms with an existing Navigator session")?]
    } else {
        hosts
            .iter()
            .map(|host| crate::remote::resolve(Some(host)))
            .collect::<Result<Vec<_>>>()?
    };
    for (base, token) in sessions {
        for project in private_terms(&base, &token, &[]).await? {
            match project.read {
                ProjectRead::Resolved(mut private) => terms.append(&mut private),
                ProjectRead::Refused { .. } => {
                    anyhow::bail!("Navigator could not resolve all private terms")
                }
            }
        }
        let firms: Vec<FirmTerm> =
            super::super::workspace_skills::list_firm_libraries(&base, &token)
                .await
                .context("resolve Firm display names for the release privacy check")?;
        for firm in firms {
            terms.extend([firm.name, firm.slug]);
        }
    }
    let terms = crate::pii_audit::merge_terms(&terms, &[]);
    scan_literals("skill name", name, &terms)?;
    scan_literals("skill name", &name.replace('-', " "), &terms)?;
    scan_literals("SKILL.md", text, &terms)?;
    let analyzer = std::env::var("NAVIGATOR_PII_ANALYZER_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:3000".into());
    let findings = crate::pii_audit::audit_skill(text, &analyzer)
        .await
        .context("check names with the loopback PII analyzer (NAVIGATOR_PII_ANALYZER_URL)")?;
    for hit in &findings {
        eprintln!("SKILL.md:{}: {}", hit.line, hit.entity);
    }
    ensure!(findings.is_empty(), "release move refused by the PII check");
    Ok(())
}

#[derive(Deserialize)]
struct FirmTerm {
    name: String,
    slug: String,
}

async fn deliver(
    root: &Path,
    name: &str,
    id: Uuid,
    dest: &Destination,
    snapshot: &Snapshot,
) -> Result<String> {
    let branch = format!("navigator/skill-move-{id}");
    let request = ReviewRequest {
        head_branch: branch.clone(),
        base_branch: "main".into(),
        title: format!("Add the {name} Agent Skill"),
        body: format!("Add the {name} Agent Skill for review and installation by Navigator sync."),
    };
    let checkout = tempfile::tempdir()?;
    match dest {
        Destination::Release => {
            let token = github_token()?;
            let forge =
                GitHubForge::new("https://api.github.com", "neon-law", "navigator", &token)?;
            push(
                checkout.path(),
                RELEASE_REPO,
                "x-access-token",
                &token,
                &branch,
                name,
                SKILLS,
                snapshot,
                true,
            )?;
            Ok(forge.open_release_review(request, true).await?.0.url)
        }
        Destination::Firm(slug) => {
            let local = root.join(FIRM_DIRECTORY).join(slug);
            let remote = git_text(&local, &["config", "--local", "--get", "remote.origin.url"])?;
            let origin = ForgejoForge::remote_root(&remote)?;
            let repository = ForgejoForge::remote_repository(&origin, &remote)?;
            let (user, token) = crate::forgejo_release::cached_git_http_auth(&origin)
                .context("a current cached Forgejo credential is required for a Firm move")?;
            let forge = ForgejoForge::new(&origin, &repository, token.clone())?;
            let remote = format!("{origin}/{repository}.git");
            forge.identity().await?;
            push(
                checkout.path(),
                &remote,
                &user,
                &token,
                &branch,
                name,
                "skills",
                snapshot,
                false,
            )?;
            Ok(forge.open_review(request).await?.url)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push(
    dir: &Path,
    remote: &str,
    user: &str,
    token: &str,
    branch: &str,
    name: &str,
    parent: &str,
    snapshot: &Snapshot,
    release: bool,
) -> Result<()> {
    let credential = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{token}"));
    let header = format!("Authorization: Basic {credential}");
    let network = |args: &[&str]| {
        let mut command = git(dir);
        command
            .env("GIT_CONFIG_COUNT", "4")
            .env("GIT_CONFIG_KEY_0", format!("http.{remote}.extraHeader"))
            .env("GIT_CONFIG_VALUE_0", &header)
            .env("GIT_CONFIG_KEY_1", "credential.helper")
            .env("GIT_CONFIG_VALUE_1", "")
            .env("GIT_CONFIG_KEY_2", "http.followRedirects")
            .env("GIT_CONFIG_VALUE_2", "false")
            .env("GIT_CONFIG_KEY_3", "credential.interactive")
            .env("GIT_CONFIG_VALUE_3", "false")
            .args(args);
        command
    };
    let branch_ref = format!("refs/heads/{branch}");
    let existing = network(&["ls-remote", "--heads", remote, &branch_ref])
        .output()
        .context("locate skill review branch")?;
    ensure!(
        existing.status.success(),
        "could not query destination Git branches with the existing credential"
    );
    let resume = !existing.stdout.is_empty();
    let base = if resume { branch } else { "main" };
    run_git(
        network(&[
            "clone",
            "--depth",
            "1",
            "--single-branch",
            "--branch",
            base,
            remote,
            ".",
        ]),
        "clone skill review base",
    )?;
    let relative = PathBuf::from(parent).join(name);
    if resume {
        ensure!(
            Snapshot::read(&dir.join(&relative))?.digest() == snapshot.digest(),
            "existing review branch has different skill contents"
        );
        return Ok(());
    }
    ensure!(
        fs::symlink_metadata(dir.join(&relative)).is_err_and(|e| e.kind() == ErrorKind::NotFound),
        "the destination main already has a skill named {name}"
    );
    fs::create_dir_all(dir.join(parent))?;
    ensure!(
        dir.join(parent).canonicalize()? == dir.canonicalize()?.join(parent),
        "destination skills directory resolves outside its expected path"
    );
    snapshot.write_to(&dir.join(&relative))?;
    if release {
        add_catalog_entry(dir, name)?;
    }
    let mut add = git(dir);
    add.args([
        "add",
        "--",
        relative.to_str().context("invalid skill path")?,
    ]);
    if release {
        add.arg(CATALOG);
    }
    run_git(add, "stage the moved skill")?;
    let title = format!("feat(skills): add {name}");
    let mut commit = git(dir);
    commit.args([
        "-c",
        "core.hooksPath=/dev/null",
        "commit",
        "-S",
        "-m",
        &title,
    ]);
    run_git(commit, "sign the skill move commit")?;
    let refspec = format!("HEAD:{branch_ref}");
    run_git(
        network(&[
            "push",
            &format!("--force-with-lease={branch_ref}:"),
            remote,
            &refspec,
        ]),
        "push the new skill review branch",
    )?;
    Ok(())
}

fn git(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_ASKPASS", "/usr/bin/false")
        .stdin(Stdio::null());
    command
}

fn run_git(mut command: Command, action: &str) -> Result<()> {
    ensure!(
        command
            .status()
            .with_context(|| action.to_owned())?
            .success(),
        "could not {action}"
    );
    Ok(())
}

fn add_catalog_entry(dir: &Path, name: &str) -> Result<()> {
    let path = dir.join(CATALOG);
    let catalog = fs::read_to_string(&path)?;
    let header = "pub const WORKSPACE_SKILLS: &[(&str, &str)] = &[\n";
    let (before, after) = catalog
        .split_once(header)
        .context("locate WORKSPACE_SKILLS in Navigator main")?;
    let entry = format!("    (\n        \"{name}\",\n        include_str!(\"../../{SKILLS}/{name}/SKILL.md\"),\n    ),\n");
    fs::write(path, format!("{before}{header}{entry}{after}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_lawyer_session_checks_names_from_its_scoped_firm_directory() {
        use crate::projects::test_login::{answer, site};

        let root = tempfile::tempdir().unwrap();
        let (server, _login) = site(serde_json::json!([])).await;
        answer(
            &server,
            "GET",
            "/app/api/firm-libraries",
            200,
            serde_json::json!([{ "name": "Example Firm A", "slug": "example-a" }]),
        )
        .await;
        let host = server.uri();
        let error = scan_release(
            root.path(),
            "demo",
            "Ask Example Firm A for its procedure.",
            Some(&host),
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "release move refused by the PII check");
    }

    #[test]
    fn rebases_moved_skill_links_for_the_firm_repository() {
        let source = concat!(
            "[this](../../.agents/skills/demo/SKILL.md#run) ",
            "`../demo/scripts/run.sh` ",
            "[another](../sample/other/SKILL.md) ",
            "[release](../push-changes/SKILL.md) ",
            "[external](https://example.com/SKILL.md)"
        );
        let moved = rewrite(source, "demo", &Destination::Firm("sample".into())).unwrap();
        assert_eq!(moved, concat!(
            "[this](SKILL.md#run) ",
            "`scripts/run.sh` ",
            "[another](../other/SKILL.md) ",
            "[release](https://github.com/neon-law/navigator/blob/main/.agents/skills/push-changes/SKILL.md) ",
            "[external](https://example.com/SKILL.md)"
        ));
    }

    #[tokio::test]
    async fn a_dry_run_leaves_the_local_skill_and_refuses_an_ambiguous_firm_or_unembedded_files() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let skill = root.join(SKILLS).join("synthetic-skill");
        fs::create_dir_all(&skill).unwrap();
        let source = "---\nname: synthetic-skill\ndescription: Run a synthetic test.\n---\n\n# Synthetic skill\n\nRun the procedure.\n";
        fs::write(skill.join("SKILL.md"), source).unwrap();
        for firm in ["sample-first", "sample-second"] {
            fs::create_dir_all(root.join(FIRM_DIRECTORY).join(firm)).unwrap();
        }
        let result = move_skill(
            "synthetic-skill",
            LayerTarget::Firm,
            Some(root),
            None,
            None,
            true,
        )
        .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("expected one Firm Rules Repository"));
        move_skill(
            "synthetic-skill",
            LayerTarget::Firm,
            Some(root),
            Some("sample-first"),
            None,
            true,
        )
        .await
        .unwrap();
        move_skill(
            "synthetic-skill",
            LayerTarget::Release,
            Some(root),
            None,
            None,
            true,
        )
        .await
        .unwrap();
        fs::create_dir(skill.join("references")).unwrap();
        fs::write(skill.join("references/check.md"), "# Check\n").unwrap();
        let result = move_skill(
            "synthetic-skill",
            LayerTarget::Release,
            Some(root),
            None,
            None,
            true,
        )
        .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("release cannot install references/check.md"));
        assert_eq!(fs::read_to_string(skill.join("SKILL.md")).unwrap(), source);
        assert!(!root.join(SKILLS).join(".navigator-moves.json").exists());
    }

    #[test]
    fn a_review_branch_resumes_only_when_its_stored_skill_matches_the_review_snapshot() {
        let source = tempfile::tempdir().unwrap();
        let source_url = reqwest::Url::from_file_path(source.path())
            .unwrap()
            .to_string();
        let skill = source.path().join("skills/synthetic-skill");
        fs::create_dir_all(&skill).unwrap();
        let original = "# Original fixture\n";
        fs::write(skill.join("SKILL.md"), original).unwrap();
        let branch = "synthetic-review";
        git_text(source.path(), &["init", "-q", "-b", branch]).unwrap();
        git_text(source.path(), &["add", "."]).unwrap();
        git_text(
            source.path(),
            &[
                "-c",
                "user.name=Synthetic Fixture",
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "Initial review",
            ],
        )
        .unwrap();
        let snapshot = Snapshot::read(&skill).unwrap();
        let retry = |snapshot: &Snapshot| {
            let checkout = tempfile::tempdir().unwrap();
            push(
                checkout.path(),
                &source_url,
                "fixture",
                "synthetic",
                branch,
                "synthetic-skill",
                "skills",
                snapshot,
                false,
            )
        };
        retry(&snapshot).unwrap();

        fs::write(skill.join("SKILL.md"), "# Changed fixture\n").unwrap();
        let changed = Snapshot::read(&skill).unwrap();
        assert!(retry(&changed)
            .unwrap_err()
            .to_string()
            .contains("different skill contents"));
        assert_eq!(
            git_text(
                source.path(),
                &["show", "HEAD:skills/synthetic-skill/SKILL.md"]
            )
            .unwrap(),
            original.trim(),
        );
    }
}
