//! Find a Project by a misspelled or partial client name, code word, or name word.
//!
//! Candidates are the Projects the site session can see plus the Project
//! checkouts under the workspace root, so a lawyer offline or not yet synced
//! still finds a local checkout.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::Serialize;

/// A query word must reach this Jaro-Winkler similarity against some word of
/// the Project to count; "crullar" against "cruller" scores about 0.94.
const MATCH_FLOOR: f64 = 0.85;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
struct Candidate {
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkout: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
struct Match {
    #[serde(flatten)]
    pub project: Candidate,
    pub score: f64,
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Score each candidate by the mean, over query words, of that word's best
/// similarity to the candidate's code and name words. Every query word must
/// clear [`MATCH_FLOOR`], so an unrelated word rules a candidate out.
fn rank(query: &str, candidates: Vec<Candidate>) -> Vec<Match> {
    let wanted = words(query);
    if wanted.is_empty() {
        return Vec::new();
    }
    let mut matches: Vec<Match> = candidates
        .into_iter()
        .filter_map(|project| {
            let mut haystack = words(&project.code);
            haystack.extend(project.name.as_deref().map(words).unwrap_or_default());
            let mut total = 0.0;
            for word in &wanted {
                let best = haystack
                    .iter()
                    .map(|candidate| strsim::jaro_winkler(word, candidate))
                    .fold(0.0, f64::max);
                if best < MATCH_FLOOR {
                    return None;
                }
                total += best;
            }
            #[allow(clippy::cast_precision_loss)]
            let score = total / wanted.len() as f64;
            Some(Match { project, score })
        })
        .collect();
    matches.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.project.code.cmp(&b.project.code))
    });
    matches
}

/// Merge site Projects with local checkouts by code: a checkout adds its path
/// to the site row, and a checkout the site did not return stands alone.
fn merge(site: Vec<Candidate>, checkouts: Vec<Candidate>) -> Vec<Candidate> {
    let mut by_code: BTreeMap<String, Candidate> = site
        .into_iter()
        .map(|project| (project.code.clone(), project))
        .collect();
    for local in checkouts {
        by_code
            .entry(local.code.clone())
            .and_modify(|project| project.checkout.clone_from(&local.checkout))
            .or_insert(local);
    }
    by_code.into_values().collect()
}

/// Every directory under `root` holding a `navigator.yaml` is a checkout named for its code.
fn local_checkouts(root: &Path) -> Vec<Candidate> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("navigator.yaml").is_file())
        .filter_map(|path| {
            let code = path.file_name()?.to_str()?.to_owned();
            Some(Candidate {
                code,
                checkout: Some(path),
                ..Candidate::default()
            })
        })
        .collect()
}

fn site_candidate(project: &serde_json::Value) -> Option<Candidate> {
    let text = |key: &str| {
        project
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    Some(Candidate {
        code: text("code")?,
        name: text("name"),
        status: text("status"),
        checkout: None,
    })
}

pub async fn run(query: &str, host: Option<&str>, dir: &Path, json: bool) -> ExitCode {
    let site = match crate::remote::visible_project_rows(host).await {
        Ok(projects) => projects.iter().filter_map(site_candidate).collect(),
        Err(error) => {
            eprintln!("navigator: project find: site unavailable, searching local checkouts only: {error:#}");
            Vec::new()
        }
    };
    let checkouts = local_checkouts(dir);
    print_matches(query, &rank(query, merge(site, checkouts)), json)
}

fn print_matches(query: &str, matches: &[Match], json: bool) -> ExitCode {
    if json {
        match serde_json::to_string_pretty(matches) {
            Ok(body) => println!("{body}"),
            Err(error) => {
                eprintln!("navigator: project find: {error}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        for found in matches {
            let project = &found.project;
            let line: Vec<String> = [
                Some(project.code.clone()),
                project.name.clone(),
                project.status.as_ref().map(|status| format!("[{status}]")),
                project
                    .checkout
                    .as_ref()
                    .map(|path| path.display().to_string()),
            ]
            .into_iter()
            .flatten()
            .collect();
            println!("{}", line.join("  "));
        }
    }
    if matches.is_empty() {
        eprintln!("navigator: project find: no Project matches {query:?}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

#[derive(serde::Deserialize)]
struct ListedProject {
    id: Option<uuid::Uuid>,
    code: String,
    status: String,
    inserted_at: Option<String>,
    description: Option<String>,
}

#[derive(Serialize)]
struct ListRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<uuid::Uuid>,
    code: String,
    status: String,
    opened_on: Option<chrono::NaiveDate>,
    summary: String,
    local_checkout: bool,
}

/// List site-authorized Projects, adding checkout presence without admitting local-only rows.
pub async fn list(
    host: Option<&str>,
    query: Option<&str>,
    status: Option<&str>,
    json: bool,
) -> ExitCode {
    let result: anyhow::Result<()> = async {
        let projects = crate::remote::visible_project_rows(host).await?;
        let root = super::workspace_root::root()?;
        let checkouts: std::collections::HashSet<_> = local_checkouts(&root)
            .into_iter()
            .map(|row| row.code)
            .collect();
        let query = query.unwrap_or_default().trim().to_lowercase();
        let mut rows = Vec::new();
        for project in projects {
            let project: ListedProject = serde_json::from_value(project)?;
            if status.is_some_and(|wanted| !project.status.eq_ignore_ascii_case(wanted)) {
                continue;
            }
            let summary = project
                .description
                .as_deref()
                .unwrap_or_default()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !project.code.to_lowercase().contains(&query)
                && !summary.to_lowercase().contains(&query)
            {
                continue;
            }
            rows.push(ListRow {
                id: project.id,
                local_checkout: checkouts.contains(&project.code),
                code: project.code,
                status: project.status,
                opened_on: project
                    .inserted_at
                    .as_deref()
                    .and_then(|date| chrono::DateTime::parse_from_rfc3339(date).ok())
                    .map(|date| date.date_naive()),
                summary: if summary.is_empty() {
                    "No summary".into()
                } else {
                    summary
                },
            });
        }
        rows.sort_by(|left, right| left.code.cmp(&right.code));
        if json {
            println!("{}", serde_json::to_string(&rows)?);
        } else {
            let mut table = comfy_table::Table::new();
            table.set_header(["Project", "Status", "Opened", "Summary", "Checkout"]);
            for row in rows {
                table.add_row([
                    row.code,
                    row.status,
                    row.opened_on
                        .map_or_else(|| "Unknown".into(), |day| day.to_string()),
                    row.summary,
                    if row.local_checkout { "Yes" } else { "No" }.into(),
                ]);
            }
            println!("{table}");
        }
        Ok(())
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator project list: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(code: &str, name: &str) -> Candidate {
        Candidate {
            code: code.into(),
            name: Some(name.into()),
            status: Some("open".into()),
            checkout: None,
        }
    }

    fn codes(found: &[Match]) -> Vec<&str> {
        found.iter().map(|m| m.project.code.as_str()).collect()
    }

    #[test]
    fn a_misspelled_client_name_finds_the_project() {
        let found = rank(
            "Crullar",
            vec![
                site("sample-litigation", "Cruller v. Prine"),
                site("sample-estate", "Estate of Bigfoot"),
            ],
        );
        assert_eq!(codes(&found), ["sample-litigation"]);
    }

    #[test]
    fn every_query_word_must_match_and_the_closer_project_ranks_first() {
        let projects = || {
            vec![
                site("sample-estate", "Estate of Bigfoot"),
                site("sample-litigation", "Cruller v. Prine"),
            ]
        };
        assert_eq!(
            codes(&rank("crullar prine", projects())),
            ["sample-litigation"]
        );
        assert_eq!(
            codes(&rank("sample bigfut", projects())),
            ["sample-estate"],
            "a word that misses one Project rules it out"
        );
        assert_eq!(
            codes(&rank("sample", projects())),
            ["sample-estate", "sample-litigation"],
            "equal scores sort by code"
        );
    }

    #[test]
    fn an_unrelated_query_finds_nothing() {
        let projects = || vec![site("sample-litigation", "Cruller v. Prine")];
        assert!(rank("probate", projects()).is_empty());
        assert!(rank("  ", projects()).is_empty());
    }

    #[test]
    fn a_checkout_joins_its_site_row_and_a_local_only_checkout_still_matches() {
        let root = tempfile::tempdir().unwrap();
        for code in ["sample-litigation", "sample-estate"] {
            std::fs::create_dir_all(root.path().join(code)).unwrap();
            std::fs::write(root.path().join(code).join("navigator.yaml"), "code: x\n").unwrap();
        }
        std::fs::create_dir_all(root.path().join("notes")).unwrap();
        let merged = merge(
            vec![site("sample-litigation", "Cruller v. Prine")],
            local_checkouts(root.path()),
        );
        assert_eq!(merged.len(), 2, "notes/ has no navigator.yaml");
        let cruller = rank("crullar", merged.clone());
        assert_eq!(cruller[0].project.name.as_deref(), Some("Cruller v. Prine"));
        assert_eq!(
            cruller[0].project.checkout.as_deref(),
            Some(root.path().join("sample-litigation").as_path())
        );
        assert_eq!(codes(&rank("estate", merged)), ["sample-estate"]);
    }

    /// JSON cannot carry a checkout path that is not UTF-8, so the search fails
    /// rather than print a path that names another folder.
    #[test]
    fn a_checkout_path_that_is_not_utf8_is_refused_in_json() {
        use std::os::unix::ffi::OsStringExt as _;
        let mut found = site("sample-matter", "Sample");
        found.checkout = Some(std::ffi::OsString::from_vec(vec![b'/', 0xff]).into());
        let matches = super::rank("sample", vec![found]);
        let print = |json| super::print_matches("sample", &matches, json);
        assert_eq!(print(true), ExitCode::FAILURE);
        assert_eq!(print(false), ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn find_searches_the_site_and_checkouts_and_list_filters_site_rows() {
        let (server, login) = crate::projects::test_login::site(serde_json::json!([
            {"id": uuid::Uuid::nil(), "code": "sample-litigation", "name": "Cruller v. Prine", "status": "open",
             "inserted_at": "2026-01-02T00:00:00Z", "description": "Contract\n dispute"},
            {"code": "sample-estate", "status": "closed"},
        ]))
        .await;
        let host = server.uri();
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("sample-divorce")).unwrap();
        std::fs::write(
            root.path().join("sample-divorce/navigator.yaml"),
            "code: x\n",
        )
        .unwrap();
        let dir = root.path();
        assert_eq!(
            run("crullar", Some(&host), dir, false).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            run("divorce", Some(&host), dir, true).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            run("probate", Some(&host), dir, false).await,
            ExitCode::from(1)
        );
        assert_eq!(
            list(Some(&host), Some("dispute"), Some("OPEN"), true).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            list(Some(&host), None, None, false).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            list(Some(&host), Some("no such words"), None, false).await,
            ExitCode::SUCCESS
        );
        drop(login);
        let unreachable = "http://127.0.0.1:9";
        let _offline = crate::projects::test_login::signed_in(unreachable).await;
        assert_eq!(
            run("divorce", Some(unreachable), dir, false).await,
            ExitCode::SUCCESS,
            "local checkouts still match when the site is unavailable"
        );
        let elsewhere = tempfile::tempdir().unwrap();
        let linked = elsewhere.path().join("linked");
        std::os::unix::fs::symlink(elsewhere.path(), &linked).unwrap();
        assert_eq!(
            run("divorce", Some(unreachable), &linked, false).await,
            ExitCode::FAILURE,
            "a linked root is not searched"
        );
        assert_eq!(
            list(Some(unreachable), None, None, true).await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn a_workspace_root_that_is_a_file_leaves_the_site_rows() {
        let row = serde_json::json!([{"id": uuid::Uuid::from_u128(1), "code": "acme", "name": "Acme", "status": "open"}]);
        let (server, _login) = crate::projects::test_login::site(row).await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"a file").unwrap();
        let host = server.uri();
        assert_eq!(
            run("acme", Some(&host), &file, true).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            run("acme", Some("signed-out.example.test"), &file, true).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            run("probate", Some(&host), &file, true).await,
            ExitCode::FAILURE
        );
    }
}
