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
use super::super::lifecycle::{git_text, github_token};
use super::super::navigator_github::NavigatorGitHub;
use super::{
    folders, inventory, read_owned, Destination, LayerTarget, Ledger, Pending, Snapshot,
    CLAUDE_SKILLS, FIRM_DIRECTORY, SKILLS,
};

const RELEASE_REPO: &str = "https://github.com/neon-law/navigator.git";
const CATALOG: &str = "project-scaffold/src/workspace_skills.rs";

#[allow(clippy::too_many_lines)]
pub(super) async fn move_skill(
    name: &str,
    target: LayerTarget,
    root: &Path,
    firm: Option<&str>,
    host: Option<&str>,
    dry_run: bool,
) -> Result<()> {
    ensure!(
        model::workspace::is_valid_slug(name),
        "expected a skill folder name"
    );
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
        LayerTarget::Firm => Destination::Firm(select_firm(root, firm)?),
        LayerTarget::Release => {
            ensure!(firm.is_none(), "--firm applies only to a Firm move");
            Destination::Release
        }
    };

    let temp = tempfile::tempdir()?;
    let stage = temp.path().join(SKILLS).join(name);
    source.write_to(&stage)?;
    let original = source.markdown()?;
    let rewritten = rewrite(original, name, &destination);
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
    report_references(root, &home, name)?;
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
        scan_release(root, name, staged.markdown()?, host).await?;
    }

    let _lock = Ledger::lock(root)?;
    let mut ledger = Ledger::load(root)?;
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
    ledger.save(root)?;
    let url = deliver(root, name, id, &destination, &payload).await?;
    ledger
        .0
        .get_mut(name)
        .context("pending move disappeared")?
        .review_url = Some(url.clone());
    ledger.save(root)?;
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

fn rewrite(text: &str, name: &str, destination: &Destination) -> String {
    // Resolve the workspace namespace before rebasing a link at the review destination.
    let links = Regex::new(concat!(
        r"(?P<prefix>\(|`|:\s+)(?:\./)?(?:(?:\.\./)+)?",
        r"(?:(?:\.agents|\.claude)/skills/|\.firm/(?P<firm>[a-z0-9-]+)/skills/)?",
        r"(?:(?P<namespace>[a-z0-9-]+)/)?(?P<skill>[a-z0-9-]+)",
        r"/(?P<file>SKILL\.md|(?:scripts|references|assets)/[a-zA-Z0-9_./-]+)(?P<end>[#)`\s])",
    ))
    .expect("invariant: the link pattern is a constant that compiles");
    links.replace_all(text, |part: &regex::Captures<'_>| {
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
    }).into_owned()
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
    let analyzer =
        std::env::var("NAVIGATOR_PII_ANALYZER_URL").unwrap_or("http://127.0.0.1:3000".into());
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
            let github =
                NavigatorGitHub::new("https://api.github.com", "neon-law", "navigator", &token)?;
            propose_release(&github, RELEASE_REPO, &token, name, snapshot, request).await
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

/// Push the skill to a branch of Navigator's source and open its draft.
async fn propose_release(
    github: &NavigatorGitHub,
    remote: &str,
    token: &str,
    name: &str,
    snapshot: &Snapshot,
    request: ReviewRequest,
) -> Result<String> {
    let checkout = tempfile::tempdir()?;
    push(
        checkout.path(),
        remote,
        "x-access-token",
        token,
        &request.head_branch,
        name,
        SKILLS,
        snapshot,
        true,
    )?;
    Ok(github.open_draft(request).await?.url)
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
    let entry = format!(
        "    (\n        \"{name}\",\n        include_str!(\"../../{SKILLS}/{name}/SKILL.md\"),\n    ),\n"
    );
    fs::write(path, format!("{before}{header}{entry}{after}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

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
        // The host comes from the workspace's own checkout.
        let checkout = root.path().join("sample");
        fs::create_dir(&checkout).unwrap();
        let manifest = format!("project:\n  name: sample\n  host: {}\n", server.uri());
        fs::write(checkout.join("navigator.yaml"), manifest).unwrap();
        let error = scan_release(
            root.path(),
            "demo",
            "Ask Example Firm A for its procedure.",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "release move refused by the PII check");
    }

    /// Text that clears every private term still goes to the loopback
    /// analyzer, and a name it detects refuses the release move by line.
    #[tokio::test]
    async fn a_name_the_analyzer_detects_refuses_a_release_move() {
        use crate::projects::test_login::{answer, site};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let root = tempfile::tempdir().unwrap();
        let (server, _login) = site(serde_json::json!([])).await;
        answer(
            &server,
            "GET",
            "/app/api/firm-libraries",
            200,
            serde_json::json!([]),
        )
        .await;
        let analyzer = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/supportedentities"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!(["PERSON", "ORGANIZATION"])),
            )
            .mount(&analyzer)
            .await;
        Mock::given(method("POST"))
            .and(path("/analyze"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                { "entity_type": "PERSON", "start": 11, "end": 21, "score": 0.9 }
            ])))
            .mount(&analyzer)
            .await;
        std::env::set_var("NAVIGATOR_PII_ANALYZER_URL", analyzer.uri());
        let host = server.uri();
        // The whole move stops there: nothing is recorded or pushed.
        let workspace = workspace_with("synthetic-skill", SKILL, &[]);
        let moved = move_skill(
            "synthetic-skill",
            LayerTarget::Release,
            workspace.path(),
            None,
            Some(&host),
            false,
        )
        .await;
        assert!(moved.is_err());
        assert!(!workspace
            .path()
            .join(SKILLS)
            .join(super::super::LEDGER)
            .exists());
        let error = scan_release(
            root.path(),
            "demo",
            "Ask a synthetic reviewer for the procedure.",
            Some(&host),
        )
        .await
        .unwrap_err();
        // Text in which it finds no name passes.
        Mock::given(method("POST"))
            .and(path("/analyze"))
            .and(wiremock::matchers::body_string_contains(
                "Run the procedure.",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .with_priority(1)
            .mount(&analyzer)
            .await;
        let clean = scan_release(root.path(), "demo", "Run the procedure.", Some(&host)).await;
        std::env::remove_var("NAVIGATOR_PII_ANALYZER_URL");
        clean.unwrap();
        assert_eq!(error.to_string(), "release move refused by the PII check");
        assert!(analyzer
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|request| request.url.path() == "/analyze"));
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
        let moved = rewrite(source, "demo", &Destination::Firm("sample".into()));
        assert_eq!(
            moved,
            concat!(
                "[this](SKILL.md#run) ",
                "`scripts/run.sh` ",
                "[another](../other/SKILL.md) ",
                "[release](https://github.com/neon-law/navigator/blob/main/.agents/skills/push-changes/SKILL.md) ",
                "[external](https://example.com/SKILL.md)"
            )
        );
    }

    #[test]
    fn a_release_move_keeps_release_links_relative_and_leaves_firm_links_alone() {
        let source = concat!(
            "[release](../push-changes/SKILL.md) ",
            "[firm](../../.firm/sample/skills/other/SKILL.md) ",
            "[self](./demo/SKILL.md)"
        );
        let moved = rewrite(source, "demo", &Destination::Release);
        assert_eq!(
            moved,
            concat!(
                "[release](../push-changes/SKILL.md) ",
                "[firm](../../.firm/sample/skills/other/SKILL.md) ",
                "[self](SKILL.md)"
            )
        );
    }

    #[test]
    fn references_to_a_moved_skill_are_found_in_other_skills() {
        let root = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        for (name, body) in [
            ("demo", "# Demo\n"),
            ("caller", "# Caller\n\nRun demo first.\n"),
        ] {
            let dir = root.path().join(SKILLS).join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("SKILL.md"), body).unwrap();
        }
        report_references(root.path(), home.path(), "demo").unwrap();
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
        let result = move_skill("synthetic-skill", LayerTarget::Firm, root, None, None, true).await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("expected one Firm Rules Repository"));
        move_skill(
            "synthetic-skill",
            LayerTarget::Firm,
            root,
            Some("sample-first"),
            None,
            true,
        )
        .await
        .unwrap();
        move_skill(
            "synthetic-skill",
            LayerTarget::Release,
            root,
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
            root,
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

    const SKILL: &str = "---\nname: synthetic-skill\ndescription: Run a synthetic test.\n---\n\n# Synthetic skill\n\nRun the procedure.\n";

    /// A workspace holding one local skill named `name` and the given Firm checkouts.
    fn workspace_with(name: &str, markdown: &str, firms: &[&str]) -> tempfile::TempDir {
        let workspace = tempfile::tempdir().unwrap();
        let skill = workspace.path().join(SKILLS).join(name);
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), markdown).unwrap();
        for firm in firms {
            fs::create_dir_all(workspace.path().join(FIRM_DIRECTORY).join(firm)).unwrap();
        }
        workspace
    }

    async fn refusal(
        root: &Path,
        name: &str,
        target: LayerTarget,
        firm: Option<&str>,
        dry_run: bool,
    ) -> String {
        let moved = move_skill(name, target, root, firm, None, dry_run).await;
        format!("{:#}", moved.unwrap_err())
    }

    #[test]
    fn a_firm_move_selects_the_only_checkout_or_the_named_one() {
        let workspace = workspace_with("synthetic-skill", SKILL, &["sample-only"]);
        let root = workspace.path();
        fs::write(root.join(FIRM_DIRECTORY).join("sample-file"), "").unwrap();
        fs::create_dir(root.join(FIRM_DIRECTORY).join("Not_A_Slug")).unwrap();
        assert_eq!(select_firm(root, None).unwrap(), "sample-only");
        assert_eq!(
            select_firm(root, Some("sample-only")).unwrap(),
            "sample-only"
        );
        assert!(select_firm(root, Some("sample-file"))
            .unwrap_err()
            .to_string()
            .contains("no checked-out Firm Rules Repository for sample-file"));
        let empty = tempfile::tempdir().unwrap();
        assert!(select_firm(empty.path(), None)
            .unwrap_err()
            .to_string()
            .contains("expected one Firm Rules Repository"));
    }

    #[tokio::test]
    async fn a_move_refuses_names_and_files_the_destination_cannot_take() {
        let workspace = workspace_with("synthetic-skill", SKILL, &["sample-only"]);
        let root = workspace.path();
        assert!(refusal(root, "Not A Skill", LayerTarget::Firm, None, true)
            .await
            .contains("expected a skill folder name"));
        assert!(refusal(
            root,
            "synthetic-skill",
            LayerTarget::Release,
            Some("sample-only"),
            true
        )
        .await
        .contains("--firm applies only to a Firm move"));
        assert!(refusal(root, "absent-skill", LayerTarget::Firm, None, true)
            .await
            .contains("read workspace-local skill"));
        fs::write(
            root.join(SKILLS).join(".navigator-owned"),
            "skill:synthetic-skill\n",
        )
        .unwrap();
        assert!(
            refusal(root, "synthetic-skill", LayerTarget::Firm, None, true)
                .await
                .contains("belongs to the release layer")
        );
        fs::remove_file(root.join(SKILLS).join(".navigator-owned")).unwrap();

        let markdown = root.join(SKILLS).join("synthetic-skill/SKILL.md");
        fs::set_permissions(&markdown, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            refusal(root, "synthetic-skill", LayerTarget::Release, None, true)
                .await
                .contains("cannot preserve an executable SKILL.md")
        );
        fs::set_permissions(&markdown, fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(
            &markdown,
            SKILL.replace("Run the procedure.", "Call (702) 555-0100 first."),
        )
        .unwrap();
        assert!(
            refusal(root, "synthetic-skill", LayerTarget::Release, None, true)
                .await
                .contains("refused by the PII check")
        );

        // A filing skill's name also demands court metadata, which this
        // fixture does not carry; take a reserved name without that rule.
        let (reserved, _) = project_scaffold::WORKSPACE_SKILLS
            .iter()
            .copied()
            .find(|(name, _)| !rules::court_filing::is_filing_skill_name(name))
            .unwrap();
        let reserved_workspace = workspace_with(
            reserved,
            &SKILL.replace("synthetic-skill", reserved),
            &["sample-only"],
        );
        assert!(refusal(
            reserved_workspace.path(),
            reserved,
            LayerTarget::Firm,
            None,
            true
        )
        .await
        .contains("reserved by a Navigator release skill"));
    }

    fn ledger(root: &Path) -> serde_json::Value {
        serde_json::from_slice(&fs::read(root.join(SKILLS).join(super::super::LEDGER)).unwrap())
            .unwrap()
    }

    fn set_ledger(root: &Path, edit: impl FnOnce(&mut serde_json::Value)) {
        let mut entries = ledger(root);
        edit(&mut entries["synthetic-skill"]);
        fs::write(
            root.join(SKILLS).join(super::super::LEDGER),
            serde_json::to_vec(&entries).unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn a_live_firm_move_records_its_review_before_delivery_and_resumes_from_it() {
        let workspace = workspace_with("synthetic-skill", SKILL, &["sample-first"]);
        let root = workspace.path();
        let move_live = || {
            move_skill(
                "synthetic-skill",
                LayerTarget::Firm,
                root,
                None,
                None,
                false,
            )
        };
        // The Firm checkout is not a Git repository, so delivery stops after the ledger is saved.
        assert!(move_live().await.is_err());
        let pending = ledger(root)["synthetic-skill"].clone();
        assert_eq!(pending["name"], "synthetic-skill");
        assert_eq!(
            pending["destination"],
            serde_json::json!({"firm": "sample-first"})
        );
        assert!(pending["review_url"].is_null());
        assert!(!pending["reviewed_digest"].as_str().unwrap().is_empty());
        assert_eq!(
            fs::read_to_string(root.join(SKILLS).join("synthetic-skill/SKILL.md")).unwrap(),
            SKILL
        );

        assert!(move_live().await.is_err());
        assert_eq!(ledger(root)["synthetic-skill"]["id"], pending["id"]);

        set_ledger(root, |entry| {
            entry["reviewed_digest"] = "an-older-review".into();
        });
        assert!(format!("{:#}", move_live().await.unwrap_err())
            .contains("differs from the pending review"));

        set_ledger(root, |entry| {
            entry["reviewed_digest"] = pending["reviewed_digest"].clone();
            entry["review_url"] = "https://forgejo.example.test/sample-first/rules/pulls/1".into();
        });
        move_live().await.unwrap();

        set_ledger(root, |entry| {
            entry["destination"] = serde_json::json!({"firm": "sample-second"});
        });
        assert!(format!("{:#}", move_live().await.unwrap_err())
            .contains("already has a pending move for a different destination"));
    }

    /// A Firm move pushes the marked skill to a review branch of the Firm's
    /// own repository and records the review it opened.
    #[tokio::test]
    async fn a_live_firm_move_opens_a_review_of_the_marked_skill() {
        use crate::projects::test_forge;
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_live_firm_move_opens_a_review_of_the_marked_skill"
        )) {
            return;
        }
        let forge = test_forge::TestForge::start("sample-first/rules").await;
        forge.cache_credential();
        let seed = forge.checkout("seed", &[("README.md", "Rules\n")]);
        let config = std::env::var("GIT_CONFIG_GLOBAL").unwrap();
        for name in [
            "gpg.format",
            "user.signingkey",
            "user.name",
            "user.email",
            "commit.gpgsign",
        ] {
            let value = git_text(&seed, &["config", name]).unwrap();
            git_text(&seed, &["config", "--file", &config, name, &value]).unwrap();
        }
        let workspace = workspace_with("synthetic-skill", SKILL, &["sample-first"]);
        let root = workspace.path();
        let user = std::env::home_dir().unwrap().join(CLAUDE_SKILLS);
        fs::create_dir_all(user.join("synthetic-skill")).unwrap();
        fs::write(user.join("synthetic-skill/SKILL.md"), SKILL).unwrap();
        let firm = root.join(FIRM_DIRECTORY).join("sample-first");
        git_text(&firm, &["init", "--quiet"]).unwrap();
        git_text(&firm, &["remote", "add", "origin", &forge.remote()]).unwrap();
        let live = || {
            move_skill(
                "synthetic-skill",
                LayerTarget::Firm,
                root,
                None,
                None,
                false,
            )
        };
        // A forge that refuses the branch leaves the move to resume.
        let hook = forge.bare.join("hooks/pre-receive");
        fs::create_dir_all(forge.bare.join("hooks")).unwrap();
        fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        let error = live().await.unwrap_err();
        assert!(error
            .to_string()
            .contains("push the new skill review branch"));
        assert!(forge.titles().is_empty());
        fs::remove_file(hook).unwrap();
        live().await.unwrap();
        assert_eq!(forge.titles(), ["Add the synthetic-skill Agent Skill"]);
        let entry = ledger(root)["synthetic-skill"].clone();
        assert_eq!(entry["review_url"], "https://forge.example.test/pulls/1");
        let branch = format!("navigator/skill-move-{}", entry["id"].as_str().unwrap());
        let pushed = git_text(
            &forge.bare,
            &["show", &format!("{branch}:skills/synthetic-skill/SKILL.md")],
        )
        .unwrap();
        assert!(pushed.contains("Run the procedure."));
        assert!(pushed.contains(entry["id"].as_str().unwrap()));
        assert!(!test_forge::holds(
            &forge.bare,
            &forge.main(),
            "skills/synthetic-skill/SKILL.md"
        ));
        // A repeated move reports the same review and opens no other.
        live().await.unwrap();
        assert_eq!(forge.titles().len(), 1);
    }

    fn git_fixture(dir: &Path, files: &[(&str, &str)]) -> String {
        for (path, contents) in files {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        git_text(dir, &["init", "-q", "-b", "main"]).unwrap();
        git_text(dir, &["add", "."]).unwrap();
        git_text(
            dir,
            &[
                "-c",
                "user.name=Synthetic Fixture",
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "Base",
            ],
        )
        .unwrap();
        reqwest::Url::from_file_path(dir).unwrap().to_string()
    }

    #[test]
    fn a_new_review_branch_needs_a_reachable_destination_without_the_skill() {
        let snapshot = Snapshot::single(SKILL);
        let attempt = |remote: &str| {
            let checkout = tempfile::tempdir().unwrap();
            push(
                checkout.path(),
                remote,
                "fixture",
                "synthetic",
                "navigator/skill-move-synthetic",
                "synthetic-skill",
                "skills",
                &snapshot,
                false,
            )
            .unwrap_err()
            .to_string()
        };
        let absent = tempfile::tempdir().unwrap();
        let unreachable = reqwest::Url::from_file_path(absent.path().join("missing"))
            .unwrap()
            .to_string();
        assert!(attempt(&unreachable).contains("could not query destination Git branches"));
        let existing = tempfile::tempdir().unwrap();
        let remote = git_fixture(
            existing.path(),
            &[("skills/synthetic-skill/SKILL.md", SKILL)],
        );
        assert!(attempt(&remote).contains("already has a skill named synthetic-skill"));
    }

    #[tokio::test]
    async fn a_release_move_pushes_a_signed_branch_with_the_skill_and_its_catalog_entry() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_release_move_pushes_a_signed_branch_with_the_skill_and_its_catalog_entry"
        )) {
            return;
        }
        let keys = tempfile::tempdir().unwrap();
        let key = keys.path().join("signing");
        let generated = Command::new("ssh-keygen")
            .args([
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                "fixture@example.test",
                "-f",
            ])
            .arg(&key)
            .status()
            .unwrap();
        assert!(generated.success());
        let catalog =
            "//! Synthetic catalog.\n\npub const WORKSPACE_SKILLS: &[(&str, &str)] = &[\n];\n";
        let destination = tempfile::tempdir().unwrap();
        let remote = git_fixture(destination.path(), &[(CATALOG, catalog)]);
        // This test runs in its own process, so the signing identity stays with it.
        std::env::set_var(
            "GIT_CONFIG_PARAMETERS",
            format!(
                "'user.name'='Synthetic Fixture' 'user.email'='fixture@example.test' \
                 'gpg.format'='ssh' 'gpg.ssh.program'='ssh-keygen' 'user.signingkey'='{}'",
                key.display()
            ),
        );
        let branch = "navigator/skill-move-synthetic";
        let server = wiremock::MockServer::start().await;
        let answer = crate::projects::test_login::answer;
        let pulls = "/repos/sample/source/pulls";
        answer(&server, "GET", pulls, 200, serde_json::json!([])).await;
        let opened = serde_json::json!({
            "number": 7, "html_url": "https://forge.example.test/pulls/7",
            "head": {"ref": branch, "sha": "abc", "repo": {"full_name": "sample/source"}},
            "base": {"ref": "main"},
        });
        answer(&server, "POST", pulls, 201, opened).await;
        let github = NavigatorGitHub::new(&server.uri(), "sample", "source", "synthetic").unwrap();
        let request = ReviewRequest {
            head_branch: branch.into(),
            base_branch: "main".into(),
            title: "Add the skill".into(),
            body: String::new(),
        };
        let snapshot = Snapshot::single(SKILL);
        let proposed = propose_release(
            &github,
            &remote,
            "synthetic",
            "synthetic-skill",
            &snapshot,
            request,
        )
        .await;
        std::env::remove_var("GIT_CONFIG_PARAMETERS");
        assert_eq!(proposed.unwrap(), "https://forge.example.test/pulls/7");
        let show = |path: &str| {
            git_text(destination.path(), &["show", &format!("{branch}:{path}")]).unwrap()
        };
        assert_eq!(
            show(&format!("{SKILLS}/synthetic-skill/SKILL.md")),
            SKILL.trim_end()
        );
        let entry = show(CATALOG);
        assert!(
            entry.contains(&format!(
                "include_str!(\"../../{SKILLS}/synthetic-skill/SKILL.md\")"
            )),
            "{entry}"
        );
        assert_eq!(
            git_text(destination.path(), &["log", "-1", "--format=%s", branch]).unwrap(),
            "feat(skills): add synthetic-skill"
        );
        let commit = git_text(destination.path(), &["cat-file", "-p", branch]).unwrap();
        assert!(commit.contains("gpgsig"), "{commit}");
    }

    /// A release move goes to Navigator's own source repository, and stops
    /// before any review when Git cannot reach it.
    #[tokio::test]
    async fn a_release_move_stops_when_the_source_repository_is_unreachable() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_release_move_stops_when_the_source_repository_is_unreachable"
        )) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // Git reads the repository's address as this absent folder.
        let absent = dir.path().join("absent");
        std::env::set_var(
            "GIT_CONFIG_PARAMETERS",
            format!("'url.{}.insteadOf'='{RELEASE_REPO}'", absent.display()),
        );
        std::env::set_var("GH_TOKEN", "synthetic");
        let snapshot = Snapshot::single(SKILL);
        let error = deliver(
            dir.path(),
            "synthetic-skill",
            Uuid::nil(),
            &Destination::Release,
            &snapshot,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("could not query destination"));
    }

    /// A release move reads the private terms of the one stored session when
    /// no checkout names a host, and refuses when any Project's are withheld.
    #[tokio::test]
    async fn a_release_scan_needs_every_projects_private_terms() {
        use crate::projects::test_login::{answer, site};
        let root = tempfile::tempdir().unwrap();
        let id = Uuid::from_u128(5);
        let (server, _login) = site(serde_json::json!([{"id": id, "code": "sample"}])).await;
        let scan = |text: &'static str| scan_release(root.path(), "demo", text, None);
        let error = scan("Run the procedure.").await.unwrap_err();
        assert!(error
            .to_string()
            .contains("could not resolve all private terms"));
        let route = format!("/app/api/projects/{id}/private-terms");
        let terms = serde_json::json!({
            "code": "sample", "name": "synthetic marker", "participants": [], "identifiers": []
        });
        answer(&server, "GET", &route, 200, terms).await;
        answer(
            &server,
            "GET",
            "/app/api/firm-libraries",
            200,
            serde_json::json!([]),
        )
        .await;
        let error = scan("This names the synthetic marker.").await.unwrap_err();
        assert!(error.to_string().contains("refused by the PII check"));
    }

    /// A repository with no `main` cannot be the base of a review, and a git
    /// that cannot start is named by the step it was asked to do.
    #[test]
    fn a_review_needs_a_main_to_start_from_and_a_git_to_run() {
        let empty = tempfile::tempdir().unwrap();
        run_git(
            {
                let mut init = git(empty.path());
                init.args(["init", "--bare", "--quiet"]);
                init
            },
            "create the fixture",
        )
        .unwrap();
        let remote = reqwest::Url::from_file_path(empty.path()).unwrap();
        let checkout = tempfile::tempdir().unwrap();
        let error = push(
            checkout.path(),
            remote.as_str(),
            "fixture",
            "synthetic",
            "navigator/skill-move-synthetic",
            "synthetic-skill",
            "skills",
            &Snapshot::single(SKILL),
            false,
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "could not clone skill review base");
        let gone = git(&empty.path().join("gone"));
        let error = run_git(gone, "stage the moved skill").unwrap_err();
        assert_eq!(error.to_string(), "stage the moved skill");
    }
}
