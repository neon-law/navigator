//! `navigator project feedback-check`: the Pre-Filing PII Check.
//!
//! Publication checks compare blinded candidates with server-keyed outputs.
//! The draft stays local. Project skill workflows also use the narrower
//! firm-side Project identifier read.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, ensure, Result};
use serde::Deserialize;

use crate::{projects::surfaces, remote};

#[derive(Deserialize)]
struct PrivateTerms {
    code: String,
    name: String,
    participants: Vec<Participant>,
    identifiers: Vec<String>,
}

#[derive(Deserialize)]
struct Participant {
    name: String,
    email: String,
    #[serde(default)]
    phone: Option<String>,
}

/// One Project's private-terms read: the terms that resolved, or the
/// refusal that stopped it, attributed to the Project's code. The code
/// comes from the caller's own firm-side participation list — never a
/// response body — so naming the matter leaks nothing the caller cannot
/// already see.
#[derive(Debug)]
pub struct ProjectOutcome {
    pub code: String,
    pub read: ProjectRead,
}

#[derive(Debug)]
pub enum ProjectRead {
    Resolved(Vec<String>),
    Refused { reason: String },
}

/// Resolve named Projects, or every visible Project when `codes` is empty.
/// Reads use stable ids so codes shared by different Firms remain distinct.
/// Unknown or ambiguous codes and incomplete reads refuse the entire check;
/// a refused per-Project read is a [`ProjectRead::Refused`] outcome —
/// collected and continued past in `--all-projects` mode, fatal for a
/// single named Project, which has nothing to continue past.
pub async fn private_terms(
    base: &str,
    token: &str,
    codes: &[String],
) -> Result<Vec<ProjectOutcome>> {
    let client = reqwest::Client::new();
    let visible = surfaces::list_visible_projects(base, token)
        .await
        .map_err(|_| {
            anyhow!("authorized Project list unavailable; privacy coverage is incomplete")
        })?;
    let selected = if codes.is_empty() {
        visible.iter().collect::<Vec<_>>()
    } else {
        let mut selected = Vec::new();
        for code in codes {
            let code = code.trim();
            ensure!(!code.is_empty(), "a Project code cannot be blank");
            let mut matches = visible.iter().filter(|project| project.code == code);
            let project = matches
                .next()
                .ok_or_else(|| anyhow!("no visible matter with that code"))?;
            ensure!(
                matches.next().is_none(),
                "that Project code is ambiguous; use --all-projects"
            );
            selected.push(project);
        }
        selected
    };
    let house_site = uses_published_house_identities(base);
    let mut outcomes = Vec::new();
    for project in selected {
        let read = read_private_terms(&client, base, token, project.id)
            .await
            .and_then(|read| {
                if read.code == project.code {
                    Ok(resolved_terms(read, house_site))
                } else {
                    Err("private terms do not match the selected Project".to_string())
                }
            });
        let read = match read {
            Ok(terms) => ProjectRead::Resolved(terms),
            Err(reason) => {
                let reason = format!(
                    "private terms for `{}` could not be resolved: {reason}, \
                     so privacy coverage is incomplete",
                    project.code
                );
                if codes.is_empty() {
                    // `--all-projects`: one broken matter must not discard
                    // every later Project's terms. Collect the refusal and
                    // continue; the report names the uncovered matters.
                    ProjectRead::Refused { reason }
                } else {
                    return Err(anyhow!(reason));
                }
            }
        };
        outcomes.push(ProjectOutcome {
            code: project.code.clone(),
            read,
        });
    }
    Ok(outcomes)
}

fn uses_published_house_identities(base: &str) -> bool {
    use views::brand::{admitted_brand_key, admitted_brand_key_for_apex, BrandKey};

    url::Url::parse(base).is_ok_and(|url| {
        url.scheme() == "https"
            && url
                .host_str()
                .and_then(|host| {
                    admitted_brand_key(host).or_else(|| admitted_brand_key_for_apex(host))
                })
                .is_some_and(BrandKey::is_guieb_shook)
    })
}

/// A bare published organization name carries no Project details. Keep codes,
/// participant names, and titles that add any other text to an organization name.
fn resolved_terms(read: PrivateTerms, house_site: bool) -> Vec<String> {
    let public_names = [
        views::brand::DEFAULT_BRANDING.firm.site_operator,
        views::brand::GUIEB_SHOOK_BRANDING.firm.legal_entity,
    ];
    let is_private_name = |value: &str| {
        !house_site
            || !public_names
                .iter()
                .any(|name| value.trim().eq_ignore_ascii_case(name))
    };
    let mut terms = Vec::new();
    terms.extend(
        read.identifiers
            .into_iter()
            .filter(|identifier| is_private_name(identifier)),
    );
    terms.push(read.code);
    if is_private_name(&read.name) {
        terms.push(read.name);
    }
    for person in read.participants {
        terms.push(person.name);
        terms.push(person.email);
        terms.extend(person.phone);
    }
    terms
}

/// Read one Project's private terms. The error channel is a display reason
/// built from the status class alone — the response body is server-side
/// data, and a local operator sees at most the class and code.
async fn read_private_terms(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    id: uuid::Uuid,
) -> Result<PrivateTerms, String> {
    let response = client
        .get(format!("{base}/app/api/projects/{id}/private-terms"))
        .timeout(Duration::from_secs(30))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "could not read private terms".to_string())?;
    let status = response.status();
    if !status.is_success() {
        let reason = match status {
            reqwest::StatusCode::NOT_FOUND => {
                "the Project is unavailable to this firm-side session"
            }
            reqwest::StatusCode::UNAUTHORIZED => "the site login is unavailable or expired",
            reqwest::StatusCode::CONFLICT => "a linked Project record is missing",
            reqwest::StatusCode::UNPROCESSABLE_ENTITY => "stored Entity identifier data is invalid",
            _ if status.is_server_error() => "the server could not resolve private terms",
            _ => "the server refused the private-terms read",
        };
        return Err(format!("{reason} ({status})"));
    }
    response
        .json()
        .await
        .map_err(|_| "incomplete private-terms response".to_string())
}

/// The text one run checks. Each source becomes a labelled section so a
/// finding says which commit message, file diff or PR field carries it.
#[derive(Default)]
pub struct Sources {
    /// Draft title and body file; stdin when no other source is given.
    pub file: Option<PathBuf>,
    /// A Git revision range (`origin/main..HEAD`): commit messages and the
    /// paths and text each commit adds.
    pub range: Option<String>,
    /// Staged paths and added text.
    pub staged: bool,
    /// Use only known private terms for Git content. Draft text still gets the full scan.
    pub git_private_terms_only: bool,
    /// Scan the local branch and recognize the published Firm's registered asset references.
    pub public_brand_assets: bool,
    /// The pull request title.
    pub pr_title: Option<String>,
    /// A file holding the pull request body.
    pub pr_body_file: Option<PathBuf>,
}

impl Sources {
    fn read(&self) -> anyhow::Result<Vec<(String, String)>> {
        let mut sections = Vec::new();
        if self.file.is_none()
            && self.range.is_none()
            && !self.staged
            && self.pr_title.is_none()
            && self.pr_body_file.is_none()
            && !self.public_brand_assets
        {
            sections.push((String::new(), std::io::read_to_string(std::io::stdin())?));
        }
        if self.public_brand_assets {
            let branch = git(Path::new("."), &["symbolic-ref", "--short", "HEAD"])?;
            sections.push(("branch name".to_owned(), branch));
        }
        if let Some(path) = &self.file {
            sections.push((String::new(), std::fs::read_to_string(path)?));
        }
        if let Some(title) = &self.pr_title {
            sections.push(("PR title".to_string(), title.clone()));
        }
        if let Some(path) = &self.pr_body_file {
            sections.push(("PR body".to_string(), std::fs::read_to_string(path)?));
        }
        if self.staged {
            sections.extend(change_sections(
                Path::new("."),
                "staged changes",
                &["diff", "--cached"],
                &[],
            )?);
        }
        if let Some(range) = &self.range {
            sections.extend(range_sections(
                Path::new("."),
                range,
                self.git_private_terms_only,
            )?);
        }
        Ok(sections)
    }
}

fn git(root: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = std::process::Command::new("git")
        .current_dir(root)
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "git {} failed",
        args.first().unwrap_or(&"")
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Read each outgoing commit independently. A later removal cannot hide text
/// that GitHub will receive in an earlier commit.
fn range_sections(
    root: &Path,
    range: &str,
    private_terms_only: bool,
) -> anyhow::Result<Vec<(String, String)>> {
    let Some((base, tip)) = range.split_once("..") else {
        return Err(anyhow!(
            "a range needs two revisions, like origin/main..HEAD"
        ));
    };
    let resolve = |rev: &str| {
        git(
            root,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{rev}^{{commit}}"),
            ],
        )
    };
    let base = resolve(base)?;
    let tip = resolve(tip.strip_prefix('.').unwrap_or(tip))?;
    let outgoing = format!("{}..{}", base.trim(), tip.trim());
    let mut sections = Vec::new();
    for sha in git(root, &["rev-list", "--reverse", &outgoing, "--"])?.lines() {
        let commit = format!("commit {}", &sha[..sha.len().min(8)]);
        let message = git(root, &["show", "-s", "--format=%B", sha])?;
        let message = if private_terms_only {
            message
        } else {
            without_attribution(&message)
        };
        sections.push((format!("{commit} message"), message));
        sections.extend(change_sections(
            root,
            &commit,
            &["show", "--format=", "--diff-merges=first-parent"],
            &[sha],
        )?);
    }
    Ok(sections)
}

fn change_sections(
    root: &Path,
    label: &str,
    command: &[&str],
    revisions: &[&str],
) -> anyhow::Result<Vec<(String, String)>> {
    let mut base = command.to_vec();
    base.extend(["--no-color", "--no-ext-diff", "--no-textconv"]);
    let mut paths = base.clone();
    paths.extend(["--name-only", "--diff-filter=ACMRT", "-z"]);
    paths.extend(revisions);
    paths.push("--");
    let mut sections = vec![(
        format!("{label} paths"),
        git(root, &paths)?.replace('\0', "\n"),
    )];
    let mut patch = base;
    patch.extend(["--no-renames", "--patch", "-U0"]);
    patch.extend(revisions);
    patch.push("--");
    sections.extend(added_lines_by_file(label, &git(root, &patch)?));
    Ok(sections)
}

/// Drop `Co-Authored-By` trailers naming a `noreply` address: the repository
/// requires that attribution, and it identifies no client.
fn without_attribution(message: &str) -> String {
    message
        .lines()
        .filter(|line| !(line.starts_with("Co-Authored-By:") && line.contains("<noreply@")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Group added lines by file order without echoing possibly private paths.
fn added_lines_by_file(commit: &str, diff: &str) -> Vec<(String, String)> {
    let mut sections: Vec<(String, String)> = Vec::new();
    let mut in_hunk = false;
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            in_hunk = false;
            let registry = if line == "diff --git a/views/src/assets.rs b/views/src/assets.rs" {
                " asset registry"
            } else {
                ""
            };
            sections.push((
                format!("{commit}{registry} diff file {}", sections.len() + 1),
                String::new(),
            ));
        } else if line.starts_with("@@ ") {
            in_hunk = true;
        } else if let Some(added) = line.strip_prefix('+').filter(|_| in_hunk) {
            if let Some((_, text)) = sections.last_mut() {
                text.push_str(added);
                text.push('\n');
            }
        }
    }
    sections.retain(|(_, text)| !text.is_empty());
    sections
}

fn is_navigator_source_remote(url: &str) -> bool {
    let url = url.trim();
    matches!(
        url.strip_suffix(".git").unwrap_or(url),
        "git@github.com:neon-law/navigator"
            | "https://github.com/neon-law/navigator"
            | "ssh://git@github.com/neon-law/navigator"
    )
}

pub(super) fn is_public_brand_reference(label: &str, line: &str, slug: &str) -> bool {
    use views::assets::GUIEB_SHOOK_WEBSITE_ASSETS;

    let square_logo = |key: &str| {
        key.starts_with(&format!("img/{slug}/{slug}-square-"))
            && GUIEB_SHOOK_WEBSITE_ASSETS.contains(&key)
    };
    if label == "branch name" {
        return line.split_once('/').is_some_and(|(prefix, name)| {
            matches!(prefix, "claude" | "codex") && name == format!("{slug}-square-logo")
        });
    }
    if label.ends_with(" paths") {
        return line
            .strip_prefix(&format!("server/sites/{slug}/assets/"))
            .is_some_and(|name| square_logo(&format!("img/{slug}/{name}")));
    }
    label.contains(" asset registry diff file ")
        && line
            .trim()
            .strip_prefix('"')
            .and_then(|entry| entry.strip_suffix("\","))
            .is_some_and(square_logo)
}

fn scan_sections(
    sections: &[(String, String)],
    resolved: &[String],
    manual: &[String],
    git_private_terms_only: bool,
    public_brand_assets: bool,
) -> Vec<(String, crate::feedback_scan::Finding)> {
    let terms = crate::pii_audit::merge_terms(resolved, manual);
    let scanner = crate::feedback_scan::Scanner::new(&terms);
    let slug = views::brand::BrandKey::GuiebShook.as_str();
    let scan_brand_assets = public_brand_assets
        && !manual
            .iter()
            .any(|term| term.trim().eq_ignore_ascii_case(slug));
    sections
        .iter()
        .flat_map(|(label, text)| {
            scanner
                .scan_with_public_identifier(
                    text,
                    !(git_private_terms_only
                        && (label.starts_with("commit ") || label.starts_with("staged changes"))),
                    |line| {
                        (scan_brand_assets && is_public_brand_reference(label, line, slug))
                            .then_some(slug)
                    },
                )
                .into_iter()
                .map(move |finding| (label.clone(), finding))
        })
        .collect()
}

/// Run the check over `file` (stdin when `None`). Exits 0 on a clean draft,
/// 1 naming each placeholder when it finds an identifier, 2 when the draft,
/// the terms, or a Project's coverage cannot be read.
pub async fn run(
    sources: Sources,
    terms: &[String],
    projects: &[String],
    all_projects: bool,
    host: Option<&str>,
) -> ExitCode {
    let author = git(Path::new("."), &["config", "user.email"]).unwrap_or_default();
    run_as(sources, terms, projects, all_projects, host, &author).await
}

/// Firm commit identities. Only they can hold matter data, so only they run
/// the authenticated Project screening.
const FIRM_EMAIL_DOMAINS: [&str; 2] = ["neonlaw.com", "guiebshook.com"];

fn is_firm_author(email: &str) -> bool {
    email
        .trim()
        .rsplit_once('@')
        .is_some_and(|(local, domain)| {
            !local.is_empty()
                && FIRM_EMAIL_DOMAINS
                    .iter()
                    .any(|firm| domain.eq_ignore_ascii_case(firm))
        })
}

async fn run_as(
    sources: Sources,
    terms: &[String],
    projects: &[String],
    all_projects: bool,
    host: Option<&str>,
    author: &str,
) -> ExitCode {
    if sources.public_brand_assets
        && (!all_projects
            || !git(Path::new("."), &["remote", "get-url", "origin"])
                .is_ok_and(|url| is_navigator_source_remote(&url)))
    {
        eprintln!(
            "navigator: checking public Brand assets requires the Navigator source checkout and an authenticated all-Projects scan"
        );
        return ExitCode::from(2);
    }
    if sources.git_private_terms_only
        && ((!sources.staged && sources.range.is_none())
            || (terms.is_empty() && projects.is_empty() && !all_projects))
    {
        eprintln!("navigator: private-term-only Git checks need staged changes or a range, and a Project scope or explicit terms");
        return ExitCode::from(2);
    }
    let Ok(sections) = sources.read() else {
        eprintln!("navigator: could not read the text to check");
        return ExitCode::from(2);
    };
    let mut findings = scan_sections(
        &sections,
        &[],
        terms,
        sources.git_private_terms_only,
        sources.public_brand_assets,
    );
    let mut unresolved = 0;
    let project_scope = !projects.is_empty() || all_projects;
    if project_scope && !is_firm_author(author) {
        eprintln!("navigator: Project screening applies only to firm commit identities; skipped");
    } else if project_scope {
        let read = async {
            let (base, token) =
                remote::resolve(host).map_err(|_| anyhow!("site login unavailable or expired"))?;
            super::private_term_screening::scan(
                &base,
                &token,
                projects,
                &sections,
                sources.public_brand_assets,
            )
            .await
        };
        match read.await {
            Ok((matches, missing)) => {
                unresolved = missing;
                let mut named: std::collections::HashSet<_> = findings
                    .iter()
                    .filter(|(_, finding)| finding.placeholder == "<client>")
                    .map(|(label, finding)| (label.clone(), finding.line))
                    .collect();
                for (section, line) in matches {
                    let label = &sections[section].0;
                    if named.insert((label.clone(), line)) {
                        findings.push((
                            label.clone(),
                            crate::feedback_scan::Finding {
                                line,
                                kind: "private name or Project code",
                                placeholder: "<client>",
                            },
                        ));
                    }
                }
            }
            Err(error) => {
                eprintln!("navigator: privacy coverage could not complete: {error:#}");
                return ExitCode::from(2);
            }
        }
    }
    let (lines, code) = report(&findings, unresolved);
    for (stream, line) in &lines {
        match stream {
            Stream::Out => println!("{line}"),
            Stream::Err => eprintln!("{line}"),
        }
    }
    code
}

/// Which standard stream a report line prints on. Findings and the
/// unresolved-coverage report go to stderr; a clean verdict goes to stdout.
#[derive(Debug, PartialEq)]
enum Stream {
    Out,
    Err,
}

/// Everything one run prints, in order, and its exit code.
///
/// The unresolved-coverage report is the first line when any matter refused:
/// a partially covered scan must never read as a clean one, and exit `2`
/// dominates both other codes — unresolved coverage is neither clean nor a
/// mere findings list.
fn report(
    findings: &[(String, crate::feedback_scan::Finding)],
    unresolved: usize,
) -> (Vec<(Stream, String)>, ExitCode) {
    let mut lines = Vec::new();
    if unresolved > 0 {
        let count = unresolved;
        lines.push((
            Stream::Err,
            format!(
                "coverage incomplete: {count} matter{} unresolved",
                if count == 1 { "" } else { "s" }
            ),
        ));
    }
    for (label, finding) in findings {
        let prefix = if label.is_empty() {
            String::new()
        } else {
            format!("{label} ")
        };
        lines.push((
            Stream::Err,
            format!(
                "{prefix}line {}: {} found; write {} instead",
                finding.line, finding.kind, finding.placeholder
            ),
        ));
    }
    let code = if unresolved > 0 {
        ExitCode::from(2)
    } else if findings.is_empty() {
        lines.push((Stream::Out, "feedback check: clean".to_string()));
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    };
    (lines, code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_diff_yields_only_added_lines_grouped_by_file() {
        let diff =
            "diff --git a/a.md b/a.md\n--- a/a.md\n+++ b/a.md\n@@ -1 +1,2 @@\n-old\n+new\n+more\n";
        assert_eq!(
            added_lines_by_file("commit abc", diff),
            vec![(
                "commit abc diff file 1".to_string(),
                "new\nmore\n".to_string()
            )]
        );
    }

    #[test]
    fn a_removed_file_and_an_added_diff_header_shape_are_still_scanned() {
        let dir = tempfile::tempdir().unwrap();
        let command = |args: &[&str]| git(dir.path(), args).unwrap();
        command(&["init", "-q"]);
        command(&["config", "user.name", "Synthetic Author"]);
        command(&["config", "user.email", "author@example.com"]);
        command(&["config", "commit.gpgsign", "false"]);
        command(&["commit", "-qm", "base", "--allow-empty"]);
        let base = command(&["rev-parse", "HEAD"]);
        let name = "synthetic-confidential-filename.txt";
        std::fs::write(dir.path().join(name), "++ synthetic confidential text\n").unwrap();
        command(&["add", "--", name]);
        let staged =
            change_sections(dir.path(), "staged changes", &["diff", "--cached"], &[]).unwrap();
        assert!(staged
            .iter()
            .any(|(label, text)| label.ends_with(" paths") && text.contains(name)));
        assert!(staged
            .iter()
            .any(|(_, text)| text == "++ synthetic confidential text\n"));
        command(&["commit", "-qm", "add document"]);
        command(&["rm", "-q", "--", name]);
        command(&["commit", "-qm", "remove document"]);

        let sections = range_sections(dir.path(), &format!("{}..HEAD", base.trim()), true).unwrap();
        assert!(sections
            .iter()
            .any(|(label, text)| label.ends_with(" paths") && text.contains(name)));
        assert!(sections
            .iter()
            .any(|(label, text)| label.contains(" diff file ")
                && text == "++ synthetic confidential text\n"));
        assert!(sections.iter().all(|(label, _)| !label.contains(name)));

        // A contributor's scan reads the message without its attribution.
        let trailer = concat!("Co-Authored-By: Claude <noreply@", "anthropic.com>");
        let message = format!("body\n\n{trailer}");
        command(&["commit", "-q", "--allow-empty", "-m", &message]);
        let sections = range_sections(dir.path(), "HEAD~1..HEAD", false).unwrap();
        assert!(sections.iter().any(|(_, text)| text.contains("body")));
        assert!(sections.iter().all(|(_, text)| !text.contains("noreply@")));
    }

    #[test]
    fn a_bare_revision_is_not_a_range() {
        assert!(range_sections(Path::new("."), "HEAD", false).is_err());
    }

    #[test]
    fn the_attribution_trailer_is_not_scanned_but_other_lines_are() {
        let trailer = concat!("Co-Authored-By: Claude <noreply@", "anthropic.com>");
        let message = format!("feat: x\n\nbody\n\n{trailer}\n");
        assert_eq!(without_attribution(&message), "feat: x\n\nbody\n");
    }

    /// Standard input is the draft when nothing else is named, and staged
    /// changes that Git cannot list are an error.
    #[test]
    fn a_bare_check_reads_standard_input_and_staged_changes_need_a_repository() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_bare_check_reads_standard_input_and_staged_changes_need_a_repository"
        )) {
            return;
        }
        let typed = Sources::default().read().unwrap();
        assert_eq!(typed, [(String::new(), String::new())]);
        let bare = tempfile::tempdir().unwrap();
        std::env::set_var("GIT_CEILING_DIRECTORIES", bare.path());
        std::env::set_current_dir(bare.path()).unwrap();
        let staged = Sources {
            staged: true,
            ..Sources::default()
        };
        assert!(staged.read().is_err());
    }

    /// A commit whose text Git no longer holds cannot be scanned as clean.
    #[test]
    fn a_commit_with_a_missing_object_stops_the_range() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        let run = |args: &[&str]| git(root, args).unwrap().trim().to_owned();
        run(&["init", "--quiet"]);
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "test@example.test"),
            ("commit.gpgsign", "false"),
        ] {
            run(&["config", key, value]);
        }
        run(&["commit", "--quiet", "--allow-empty", "-m", "base"]);
        std::fs::write(root.join("note.txt"), "synthetic\n").unwrap();
        run(&["add", "note.txt"]);
        run(&["commit", "--quiet", "-m", "note"]);
        let whole = range_sections(root, "HEAD~1..HEAD", false).unwrap();
        assert!(whole.iter().any(|(_, text)| text.contains("synthetic")));
        let blob = run(&["rev-parse", "HEAD:note.txt"]);
        let (fan, rest) = blob.split_at(2);
        std::fs::remove_file(root.join(".git/objects").join(fan).join(rest)).unwrap();
        assert!(range_sections(root, "HEAD~1..HEAD", false).is_err());
    }

    #[test]
    fn an_unresolvable_range_is_an_error_not_a_clean_scan() {
        assert!(range_sections(Path::new("."), "no-such-ref-xyz..HEAD", false).is_err());
    }

    #[test]
    fn only_published_house_sites_recognize_their_public_organizations() {
        use views::brand::BrandKey;

        let host = BrandKey::Neon.canonical_host();
        assert!(uses_published_house_identities(&format!("https://{host}")));
        assert!(!uses_published_house_identities(&format!("http://{host}")));
        assert!(!uses_published_house_identities(&format!(
            "https://{host}.example"
        )));
        assert!(!uses_published_house_identities(&format!(
            "https://{host}@other.example"
        )));
        assert!(!uses_published_house_identities("http://127.0.0.1:3000"));
    }

    #[test]
    fn public_org_names_keep_private_project_and_participant_context() {
        let operator = views::brand::DEFAULT_BRANDING.firm.site_operator;
        let firm = views::brand::GUIEB_SHOOK_BRANDING.firm.legal_entity;
        let draft = format!("{operator} and {firm}");
        let read = |name: &str, participant: &str| PrivateTerms {
            code: "synthetic-estate".into(),
            name: name.into(),
            participants: vec![Participant {
                name: participant.into(),
                email: "synthetic@firm.example".into(),
                phone: None,
            }],
            identifiers: vec![
                operator.to_ascii_uppercase(),
                format!(" {firm} "),
                format!("{firm} synthetic reference"),
                "ZZ-000000".into(),
            ],
        };

        let private = super::resolved_terms(read("Synthetic Estate", "Synthetic Person"), true);
        assert!(crate::feedback_scan::scan(&draft, &private).is_empty());
        for term in [
            "synthetic-estate",
            "Synthetic Estate",
            "Synthetic Person",
            "synthetic@firm.example",
            "ZZ-000000",
            &format!("{firm} synthetic reference"),
        ] {
            assert!(!crate::feedback_scan::scan(term, &private).is_empty());
        }

        let other_site = super::resolved_terms(read("Synthetic Estate", "Synthetic Person"), false);
        assert!(!crate::feedback_scan::scan(&draft, &other_site).is_empty());
        let bare_title = super::resolved_terms(read(operator, "Synthetic Person"), true);
        assert!(crate::feedback_scan::scan(operator, &bare_title).is_empty());

        let full_title = format!("{operator} synthetic estate");
        let matter_context = super::resolved_terms(read(&full_title, firm), true);
        assert!(!crate::feedback_scan::scan(&full_title, &matter_context).is_empty());
        assert!(!crate::feedback_scan::scan(firm, &matter_context).is_empty());

        let mut code_match = read("Synthetic Estate", "Synthetic Person");
        code_match.code = operator.into();
        let code_context = super::resolved_terms(code_match, true);
        assert!(!crate::feedback_scan::scan(operator, &code_context).is_empty());

        let explicit = crate::pii_audit::merge_terms(&private, &[operator.into()]);
        assert!(!crate::feedback_scan::scan(operator, &explicit).is_empty());
    }

    #[test]
    fn public_brand_assets_keep_the_same_term_private_outside_registered_references() {
        assert!(is_navigator_source_remote(
            "git@github.com:neon-law/navigator.git\n"
        ));
        assert!(!is_navigator_source_remote(
            "https://github.com/neon-law/navigator-archive"
        ));
        let slug = views::brand::BrandKey::GuiebShook.as_str();
        let name = format!("{slug}-square-cream.svg");
        let branch = format!("claude/{slug}-square-logo");
        let path = format!("server/sites/{slug}/assets/{name}");
        let registration = format!("    \"img/{slug}/{name}\",");
        let registry_diff = format!(
            "diff --git a/views/src/assets.rs b/views/src/assets.rs\n@@ -0,0 +1 @@\n+{registration}\n"
        );
        let [registry] = added_lines_by_file("commit abc", &registry_diff)
            .try_into()
            .unwrap();
        let sections = [
            ("branch name".to_owned(), branch),
            ("commit abc paths".to_owned(), path),
            registry,
            ("PR body".to_owned(), format!("Project {slug}")),
            ("commit abc diff file 1".to_owned(), registration),
            (
                "commit abc paths".to_owned(),
                format!("server/sites/{slug}/assets/synthetic-matter.svg"),
            ),
        ];
        let resolved = [slug.to_owned()];
        let findings = scan_sections(&sections, &resolved, &[], true, true);
        assert_eq!(
            findings
                .iter()
                .map(|(label, _)| label.as_str())
                .collect::<Vec<_>>(),
            ["PR body", "commit abc diff file 1", "commit abc paths"]
        );
        assert_eq!(
            scan_sections(&sections, &resolved, &[], true, false).len(),
            6
        );
        assert_eq!(
            scan_sections(&sections, &resolved, &resolved, true, true).len(),
            6
        );
        assert_eq!(
            scan_sections(&sections, &resolved, &[name], true, true).len(),
            5
        );
    }

    #[test]
    fn a_finding_names_the_commit_or_field_that_carries_it() {
        let findings: Vec<_> =
            crate::feedback_scan::scan("Harper Cruller", &["Harper Cruller".to_string()])
                .into_iter()
                .map(|f| ("PR title".to_string(), f))
                .collect();
        let (lines, code) = report(&findings, 0);
        assert!(lines[0].1.starts_with("PR title line 1:"));
        assert_eq!(code, ExitCode::FAILURE);
    }

    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const ID: &str = "22222222-2222-2222-2222-222222222222";

    /// The terms the resolved outcomes contribute, flattened for scanning.
    /// A refusal contributes nothing — that is the continue-past semantic —
    /// so the scan runs against every matter whose terms resolved.
    fn resolved_terms(outcomes: &[ProjectOutcome]) -> Vec<String> {
        outcomes
            .iter()
            .flat_map(|outcome| match &outcome.read {
                ProjectRead::Resolved(terms) => terms.clone(),
                ProjectRead::Refused { .. } => Vec::new(),
            })
            .collect()
    }

    /// The refusals as `(code, reason)` rows, in read order.
    fn refusals(outcomes: &[ProjectOutcome]) -> Vec<(String, String)> {
        outcomes
            .iter()
            .filter_map(|outcome| match &outcome.read {
                ProjectRead::Resolved(_) => None,
                ProjectRead::Refused { reason } => Some((outcome.code.clone(), reason.clone())),
            })
            .collect()
    }

    async fn site() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .and(header("authorization", "Bearer a-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": "11111111-1111-1111-1111-111111111111", "code": "beta"},
                {"id": ID, "code": "cruller-estate"},
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{ID}/private-terms")))
            .and(header("authorization", "Bearer a-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": "cruller-estate",
                "name": "Cruller Estate",
                "identifiers": [],
                "participants": [
                    {"name": "Harper Cruller", "email": "harper@crullers.example", "phone": "702-555-0142"},
                    {"name": "Lena Counsel", "email": "lena@firm.example", "phone": null},
                ],
            })))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn resolves_a_projects_code_and_participants_over_the_site_api() {
        let server = site().await;

        let outcomes = private_terms(&server.uri(), "a-token", &["cruller-estate".to_string()])
            .await
            .expect("resolve the private terms");
        let terms = resolved_terms(&outcomes);

        for known in [
            "cruller-estate",
            "Cruller Estate",
            "Harper Cruller",
            "harper@crullers.example",
            "702-555-0142",
            "Lena Counsel",
        ] {
            assert!(
                terms.iter().any(|t| t == known),
                "terms lack {known:?}: {terms:?}"
            );
        }
    }

    #[tokio::test]
    async fn the_resolved_terms_flag_a_participants_name_mailbox_and_phone() {
        let server = site().await;
        let outcomes = private_terms(&server.uri(), "a-token", &["cruller-estate".to_string()])
            .await
            .expect("resolve the private terms");
        let terms = crate::pii_audit::merge_terms(&resolved_terms(&outcomes), &[]);

        for draft in [
            "Harper Cruller asked where the filing stands",
            "write to harper@crullers.example",
            "call 702-555-0142",
            "the cruller-estate matter",
        ] {
            assert!(
                !crate::feedback_scan::scan(draft, &terms).is_empty(),
                "{draft:?} scanned clean"
            );
        }
        assert!(crate::feedback_scan::scan(
            "the status command exits 0 when the folder is empty",
            &terms
        )
        .is_empty());
    }

    #[tokio::test]
    async fn all_projects_scans_an_unmentioned_matter_and_its_entity() {
        let server = site().await;
        Mock::given(method("GET"))
            .and(path(
                "/app/api/projects/11111111-1111-1111-1111-111111111111/private-terms",
            ))
            .and(header("authorization", "Bearer a-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": "beta", "name": "Beta Matter", "participants": [],
                "identifiers": ["Synthetic Widget Company"]
            })))
            .mount(&server)
            .await;
        let outcomes = private_terms(&server.uri(), "a-token", &[]).await.unwrap();
        let terms = resolved_terms(&outcomes);
        for draft in [
            "beta failed",
            "Synthetic Widget Company had a failure",
            "Harper Cruller",
        ] {
            assert!(!crate::feedback_scan::scan(draft, &terms).is_empty());
        }
        assert!(
            crate::feedback_scan::scan("the command fails on an empty directory", &terms)
                .is_empty()
        );
    }

    /// A refused read is reported with the failing Project's code — from the
    /// caller's own participation list — and never echoes the response body.
    #[tokio::test]
    async fn a_server_failure_reports_incomplete_coverage_without_echoing_the_response_body() {
        let server = site().await;
        Mock::given(method("GET"))
            .and(path(
                "/app/api/projects/11111111-1111-1111-1111-111111111111/private-terms",
            ))
            .respond_with(ResponseTemplate::new(500).set_body_string("Synthetic Private Marker"))
            .mount(&server)
            .await;

        let outcomes = private_terms(&server.uri(), "a-token", &[])
            .await
            .expect("the sweep continues past the refusal");
        let refusals = refusals(&outcomes);
        assert_eq!(refusals.len(), 1);
        let (code, reason) = &refusals[0];
        assert_eq!(code, "beta");
        assert!(reason.contains("privacy coverage is incomplete"));
        assert!(reason.contains("server could not resolve private terms"));
        assert!(reason.contains("500"));
        assert!(reason.contains("beta"));
        assert!(!reason.contains("Synthetic Private Marker"));
        assert!(!reason.contains("firm-side participant"));
    }

    /// A single named Project has nothing to continue past: the refusal is
    /// fatal, and it names the Project.
    #[tokio::test]
    async fn a_single_project_refusal_names_the_project() {
        let server = site().await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{ID}/private-terms")))
            .respond_with(ResponseTemplate::new(409))
            .with_priority(1)
            .mount(&server)
            .await;

        let error = private_terms(&server.uri(), "a-token", &["cruller-estate".to_string()])
            .await
            .expect_err("a refused single-Project read must not scan as nothing");

        let message = format!("{error:#}");
        assert!(message.contains("cruller-estate"), "{message}");
        assert!(
            message.contains("a linked Project record is missing"),
            "{message}"
        );
        assert!(message.contains("409"), "{message}");
        assert!(
            message.contains("privacy coverage is incomplete"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn all_projects_continues_past_a_refused_matter_and_scans_the_terms_that_resolved() {
        let server = site().await;
        Mock::given(method("GET"))
            .and(path(
                "/app/api/projects/11111111-1111-1111-1111-111111111111/private-terms",
            ))
            .respond_with(ResponseTemplate::new(409))
            .mount(&server)
            .await;

        let outcomes = private_terms(&server.uri(), "a-token", &[])
            .await
            .expect("the sweep continues past the refusal");

        let refusals = refusals(&outcomes);
        assert_eq!(refusals.len(), 1);
        assert_eq!(refusals[0].0, "beta");
        assert!(refusals[0].1.contains("a linked Project record is missing"));
        let terms = resolved_terms(&outcomes);
        assert!(!crate::feedback_scan::scan("Harper Cruller", &terms).is_empty());
    }

    #[tokio::test]
    async fn all_projects_reports_unresolved_matters_in_the_outcome_shape() {
        let server = site().await;

        let outcomes = private_terms(&server.uri(), "a-token", &[])
            .await
            .expect("a refused matter is an outcome, not an aborted sweep");

        let refusals = refusals(&outcomes);
        assert_eq!(refusals.len(), 1);
        assert_eq!(refusals[0].0, "beta");
        assert!(refusals[0]
            .1
            .contains("unavailable to this firm-side session"));
        assert!(refusals[0].1.contains("privacy coverage is incomplete"));
        let terms = resolved_terms(&outcomes);
        assert!(
            !terms.is_empty(),
            "the healthy matter's terms still resolved"
        );
        assert!(terms.contains(&"cruller-estate".to_string()));
    }

    #[tokio::test]
    async fn failed_project_listing_does_not_echo_a_remote_body() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(403).set_body_string("Synthetic Private Marker"))
            .mount(&server)
            .await;
        let error = private_terms(&server.uri(), "a-token", &[])
            .await
            .unwrap_err();
        assert!(!format!("{error:#}").contains("Synthetic Private Marker"));
        assert!(format!("{error:#}").contains("privacy coverage is incomplete"));
    }

    #[tokio::test]
    async fn an_incomplete_term_response_cannot_pass_as_clean() {
        let server = site().await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{ID}/private-terms")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": "cruller-estate", "name": "Cruller Estate", "participants": []
            })))
            .with_priority(1)
            .mount(&server)
            .await;
        assert!(
            private_terms(&server.uri(), "a-token", &["cruller-estate".into()])
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn identical_codes_are_read_by_id_in_all_projects_and_refused_when_ambiguous() {
        let server = site().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": "11111111-1111-1111-1111-111111111111", "code": "shared"},
                {"id": ID, "code": "shared"}
            ])))
            .with_priority(1)
            .mount(&server)
            .await;
        for (id, name) in [
            (
                "11111111-1111-1111-1111-111111111111",
                "First Synthetic Entity",
            ),
            (ID, "Second Synthetic Entity"),
        ] {
            Mock::given(method("GET")).and(path(format!("/app/api/projects/{id}/private-terms")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "code": "shared", "name": "Synthetic Matter", "participants": [], "identifiers": [name]
                }))).with_priority(1).mount(&server).await;
        }
        let terms = resolved_terms(&private_terms(&server.uri(), "a-token", &[]).await.unwrap());
        assert!(!crate::feedback_scan::scan("First Synthetic Entity", &terms).is_empty());
        assert!(!crate::feedback_scan::scan("Second Synthetic Entity", &terms).is_empty());
        assert!(private_terms(&server.uri(), "a-token", &["shared".into()])
            .await
            .is_err());
    }

    #[tokio::test]
    async fn an_unknown_or_blank_code_is_an_error_not_a_clean_scan() {
        let server = site().await;

        for code in ["no-such-project", "  "] {
            assert!(
                private_terms(&server.uri(), "a-token", &[code.to_string()])
                    .await
                    .is_err(),
                "{code:?} must not scan as nothing"
            );
        }
    }

    #[tokio::test]
    async fn a_refused_read_is_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([{"id": ID, "code": "cruller-estate"}])),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{ID}/private-terms")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let error = private_terms(&server.uri(), "a-token", &["cruller-estate".to_string()])
            .await
            .expect_err("a 404 must not scan as nothing");

        let message = format!("{error:#}");
        assert!(message.contains("404"));
        assert!(message.contains("cruller-estate"), "{message}");
    }

    #[test]
    fn the_coverage_banner_is_the_first_line_of_an_incompletely_covered_run() {
        let findings: Vec<_> =
            crate::feedback_scan::scan("Harper Cruller", &["Harper Cruller".to_string()])
                .into_iter()
                .map(|f| (String::new(), f))
                .collect();
        assert!(!findings.is_empty(), "the scan must produce a finding");

        let (lines, code) = report(&findings, 2);

        assert_eq!(lines[0].0, Stream::Err);
        assert_eq!(lines[0].1, "coverage incomplete: 2 matters unresolved");
        let first_finding = lines
            .iter()
            .position(|(stream, line)| *stream == Stream::Err && line.starts_with("line "))
            .expect("the findings are printed");
        assert_eq!(first_finding, 1);
        assert_eq!(code, ExitCode::from(2));
    }

    #[test]
    fn unresolved_coverage_is_exit_two_even_when_the_scan_is_clean() {
        let (lines, code) = report(&[], 1);

        assert!(!lines
            .iter()
            .any(|(_, line)| line.contains("feedback check: clean")));
        assert_eq!(code, ExitCode::from(2));
    }

    #[test]
    fn a_clean_run_prints_the_clean_verdict_alone_and_succeeds() {
        let (lines, code) = report(&[], 0);

        assert_eq!(
            lines,
            vec![(Stream::Out, "feedback check: clean".to_string())]
        );
        assert_eq!(code, ExitCode::SUCCESS);
    }

    /// A draft on disk, the pull-request title that goes with it, and no range.
    fn drafted(dir: &Path, body: &str, title: &str) -> Sources {
        let file = dir.join("draft.md");
        std::fs::write(&file, body).unwrap();
        let pr_body_file = dir.join("pr-body.md");
        std::fs::write(&pr_body_file, "Summary of the change.\n").unwrap();
        Sources {
            file: Some(file),
            pr_title: Some(title.to_string()),
            pr_body_file: Some(pr_body_file),
            ..Sources::default()
        }
    }

    #[tokio::test]
    async fn a_term_only_check_runs_offline_and_names_each_carrier() {
        let dir = tempfile::tempdir().unwrap();
        let terms = ["sample marker".to_string()];
        let clean = drafted(
            dir.path(),
            "The template cites the wrong rule.\n",
            "Fix rule",
        );
        assert_eq!(
            run(clean, &terms, &[], false, None).await,
            ExitCode::SUCCESS
        );
        let named = drafted(dir.path(), "sample marker reported it.\n", "Fix rule");
        assert_eq!(
            run(named, &terms, &[], false, None).await,
            ExitCode::FAILURE
        );
        let titled = drafted(dir.path(), "Reported.\n", "Fix sample marker's letter");
        assert_eq!(
            run(titled, &terms, &[], false, None).await,
            ExitCode::FAILURE
        );
        let unreadable = Sources {
            file: Some(dir.path().join("absent.md")),
            ..Sources::default()
        };
        assert_eq!(
            run(unreadable, &terms, &[], false, None).await,
            ExitCode::from(2)
        );
        let not_a_range = Sources {
            range: Some("HEAD".to_string()),
            ..Sources::default()
        };
        assert_eq!(
            run(not_a_range, &terms, &[], false, None).await,
            ExitCode::from(2)
        );
    }

    #[tokio::test]
    async fn brand_assets_need_the_all_projects_scan_and_staged_changes_are_read() {
        let brand = Sources {
            public_brand_assets: true,
            ..Sources::default()
        };
        assert_eq!(
            run(brand, &["sample marker".into()], &[], false, None).await,
            ExitCode::from(2)
        );
        let staged = Sources {
            staged: true,
            ..Sources::default()
        };
        assert!(staged.read().is_ok());
    }

    #[tokio::test]
    async fn private_terms_only_keeps_generic_draft_checks_and_requires_terms() {
        let dir = tempfile::tempdir().unwrap();
        let mut draft = drafted(dir.path(), "Reply to someone@example.com.\n", "Fix rule");
        draft.range = Some("HEAD..HEAD".into());
        draft.git_private_terms_only = true;
        assert_eq!(
            run(draft, &["invented marker".into()], &[], false, None).await,
            ExitCode::FAILURE
        );

        let unchecked = Sources {
            range: Some("HEAD..HEAD".into()),
            git_private_terms_only: true,
            ..Sources::default()
        };
        assert_eq!(
            run(unchecked, &[], &[], false, None).await,
            ExitCode::from(2)
        );
    }

    #[tokio::test]
    async fn a_project_check_uses_blinded_terms_and_the_stored_login() {
        use crate::projects::test_login::site;
        use model::private_term_screening as screening;
        use wiremock::{
            matchers::{method, path},
            Mock, Request, ResponseTemplate,
        };

        let dir = tempfile::tempdir().unwrap();
        let (server, _login) = site(serde_json::json!([])).await;
        Mock::given(method("POST"))
            .and(path("/app/api/private-term-screening"))
            .respond_with(|request: &Request| {
                let body: screening::Request = request.body_json().unwrap();
                let serialized = String::from_utf8_lossy(&request.body);
                assert!(!serialized.to_ascii_lowercase().contains("harper"));
                let terms =
                    std::collections::HashSet::from([
                        screening::fingerprint("harper cruller").unwrap()
                    ]);
                let unresolved = usize::from(body.projects.is_empty());
                let response = screening::evaluate(&body.candidates, &terms, unresolved).unwrap();
                ResponseTemplate::new(200).set_body_json(response)
            })
            .expect(4)
            .mount(&server)
            .await;

        let one = ["cruller-estate".to_owned()];
        let draft = |body: &str| drafted(dir.path(), body, "Fix rule");
        let host = server.uri();
        let here = Some(host.as_str());
        let firm = "lawyer@GuiebShook.com";
        let clean = run_as(draft("Wrong rule.\n"), &[], &one, false, here, firm).await;
        assert_eq!(clean, ExitCode::SUCCESS);
        let named = run_as(
            draft("Harper Cruller wrote.\n"),
            &[],
            &one,
            false,
            here,
            firm,
        )
        .await;
        assert_eq!(named, ExitCode::FAILURE);
        let partial = run_as(
            draft("Wrong rule.\n"),
            &[],
            &[],
            true,
            here,
            "a@neonlaw.com",
        )
        .await;
        assert_eq!(partial, ExitCode::from(2));
        let signed_out = Some("http://127.0.0.1:9");
        let refused = run_as(draft("Wrong rule.\n"), &[], &one, false, signed_out, firm).await;
        assert_ne!(refused, ExitCode::SUCCESS);
        // A term given on the command line and found on the site is one finding.
        let terms = ["Harper Cruller".to_owned()];
        let both = draft("Harper Cruller wrote.\n");
        let given = run_as(both, &terms, &one, false, here, firm).await;
        assert_ne!(given, ExitCode::SUCCESS);
        // An outside contributor holds no matter data: no screening request.
        for outside in [
            "dev@example.com",
            "x@neonlaw.com.example",
            "",
            "@neonlaw.com",
        ] {
            let skipped = run_as(
                draft("Harper Cruller wrote.\n"),
                &[],
                &one,
                false,
                here,
                outside,
            )
            .await;
            assert_eq!(skipped, ExitCode::SUCCESS, "{outside:?}");
        }
    }

    #[tokio::test]
    async fn each_private_terms_refusal_is_named_without_the_body() {
        let id = uuid::Uuid::now_v7();
        let client = reqwest::Client::new();
        for (status, reason) in [
            (404, "unavailable to this firm-side session"),
            (401, "unavailable or expired"),
            (409, "linked Project record is missing"),
            (422, "identifier data is invalid"),
            (503, "could not resolve private terms"),
            (418, "refused the private-terms read"),
        ] {
            let server = MockServer::start().await;
            Mock::given(wiremock::matchers::any())
                .respond_with(ResponseTemplate::new(status).set_body_string("Sample Person"))
                .mount(&server)
                .await;
            let error = read_private_terms(&client, &server.uri(), "t", id)
                .await
                .err()
                .unwrap();
            assert!(error.contains(reason), "{error}");
            assert!(!error.contains("Sample Person"), "{error}");
        }
        let error = read_private_terms(&client, "http://127.0.0.1:1", "t", id)
            .await
            .err()
            .unwrap();
        assert_eq!(error, "could not read private terms");
    }

    #[tokio::test]
    async fn public_brand_assets_are_checked_only_in_the_source_checkout() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::public_brand_assets_are_checked_only_in_the_source_checkout"
        )) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let sources = || Sources {
            public_brand_assets: true,
            ..Sources::default()
        };
        let check = |all| run_as(sources(), &[], &[], all, None, "contributor@example.com");
        assert_eq!(check(true).await, ExitCode::from(2));
        for args in [
            &["init", "--quiet", "-b", "sample-branch"][..],
            &[
                "remote",
                "add",
                "origin",
                "https://forge.example.test/a/b.git",
            ],
        ] {
            git(dir.path(), args).unwrap();
        }
        assert_eq!(check(false).await, ExitCode::from(2));
        assert_eq!(check(true).await, ExitCode::from(2));
        let sections = sources().read().unwrap();
        assert_eq!(
            sections,
            [("branch name".to_owned(), "sample-branch\n".to_owned())]
        );
    }

    /// Terms answered for another matter never stand in for this one.
    #[tokio::test]
    async fn terms_that_name_another_project_are_not_resolved() {
        let server = site().await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{ID}/private-terms")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": "beta", "name": "Beta", "identifiers": [], "participants": [],
            })))
            .with_priority(1)
            .mount(&server)
            .await;
        let outcomes = private_terms(&server.uri(), "a-token", &[]).await.unwrap();
        assert!(resolved_terms(&outcomes).is_empty());
        let refused = refusals(&outcomes);
        let mismatched = "do not match the selected Project";
        assert!(refused
            .iter()
            .any(|(_, reason)| reason.contains(mismatched)));
    }
}
