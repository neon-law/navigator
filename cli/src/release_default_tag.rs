//! `navigator release default-tag` — the version the `cut-release` skill
//! should hand to `navigator release version --tag` when the operator names none:
//! today's UTC `YY.M.D` until that is published, then the next unpublished
//! date's `YY.M.D-rc.N`. [`crate::release::default_tag`] holds the rule.
//!
//! `navigator release version` itself still derives nothing and still requires
//! `--tag` — see its module doc for why, and `docs/gitops.md` for the
//! `deploy.yml` incident that made it a rule. This command does not change
//! that: it answers a narrower, upstream question — "what would today's date
//! even be called, and is it worth asking for?" — so an operator (or a skill
//! acting for one) can still be the one who types `--tag`. Nothing in
//! `deploy.yml` calls this, and it writes nothing.
//!
//! Prints the bare tag on stdout and nothing else, so a caller can capture it
//! directly: `tag=$(navigator release default-tag)`. Prints nothing to
//! stdout — only a human-readable reason on stderr — when a tag far ahead of
//! the calendar leaves nothing to cut, so an empty capture means "nothing to
//! cut" rather than a value to go parse.

use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};

use crate::release_check::{fetch_tags, release_tags};

/// Entry point for `navigator release default-tag`.
#[must_use]
pub fn run(now: DateTime<Utc>, repo: &Path, fetch: bool) -> ExitCode {
    match suggest(now, repo, fetch) {
        Ok(Some(tag)) => {
            println!("{tag}");
            ExitCode::SUCCESS
        }
        Ok(None) => {
            eprintln!(
                "navigator: release-default-tag: no date within a year names a new release — a \
                 version past it is already published; nothing to do"
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator: release-default-tag: {error:#}");
            ExitCode::from(2)
        }
    }
}

fn suggest(now: DateTime<Utc>, repo: &Path, fetch: bool) -> Result<Option<String>> {
    if fetch {
        fetch_tags(repo).context("fetch the release tags")?;
    }
    let tags = release_tags(repo).context("list the release tags")?;
    Ok(crate::release::default_tag(now, &tags).map(|version| version.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(year: i32, month: u32, day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, 12, 0, 0)
            .single()
            .expect("a valid calendar date")
    }

    /// A real git repository, the way `release_check`'s own tests build one:
    /// a fake listing would only prove the fake, since the tag glob and the
    /// listing both run through git.
    fn repo_with_tags(tags: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path();
        for args in [
            vec!["init", "--quiet", "--initial-branch=main"],
            vec!["config", "user.email", "release-default-tag@example.com"],
            vec!["config", "user.name", "release default tag"],
            vec!["config", "commit.gpgsign", "false"],
            vec!["commit", "--quiet", "--allow-empty", "-m", "root"],
        ] {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(path)
                .args(&args)
                .output()
                .expect("git runs");
            assert!(output.status.success(), "git {args:?} failed");
        }
        for tag in tags {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(path)
                .args(["tag", tag])
                .output()
                .expect("git runs");
            assert!(output.status.success(), "tagging {tag} failed");
        }
        dir
    }

    /// A fresh repository with no releases yet suggests today, unfetched —
    /// `--no-fetch` must not stop the local tag listing from being read.
    #[test]
    fn suggests_todays_date_with_no_releases_yet() {
        let repo = repo_with_tags(&[]);
        assert_eq!(
            suggest(utc(2026, 8, 22), repo.path(), false).expect("a decision"),
            Some("26.8.22".to_string())
        );
    }

    /// Today's date is newer than everything released: it is suggested.
    #[test]
    fn suggests_todays_date_past_every_release() {
        let repo = repo_with_tags(&["26.8.20", "26.8.21-hotfix.4"]);
        assert_eq!(
            suggest(utc(2026, 8, 22), repo.path(), false).expect("a decision"),
            Some("26.8.22".to_string())
        );
    }

    /// Today is already released: tomorrow's first candidate is suggested.
    #[test]
    fn suggests_tomorrows_candidate_when_today_is_already_released() {
        let repo = repo_with_tags(&["26.8.22"]);
        assert_eq!(
            suggest(utc(2026, 8, 22), repo.path(), false).expect("a decision"),
            Some("26.8.23-rc.1".to_string())
        );
    }

    /// A tag far ahead of the calendar leaves nothing to suggest, and that
    /// is not an error.
    #[test]
    fn suggests_nothing_past_a_far_future_release() {
        let repo = repo_with_tags(&["99.12.31"]);
        assert_eq!(
            suggest(utc(2026, 8, 22), repo.path(), false).expect("a decision"),
            None
        );
    }

    /// A repository that fails to fetch (no `origin`, no network) surfaces
    /// the git error rather than silently comparing against a stale or empty
    /// tag list.
    #[test]
    fn a_fetch_failure_is_reported_rather_than_swallowed() {
        let repo = repo_with_tags(&[]);
        let error = suggest(utc(2026, 8, 22), repo.path(), true).expect_err("no origin to fetch");
        assert!(format!("{error:#}").contains("fetch"));
    }

    #[test]
    fn a_suggestion_and_an_exhausted_year_both_succeed() {
        let now = utc(2026, 8, 22);
        let fresh = repo_with_tags(&[]);
        assert_eq!(run(now, fresh.path(), false), ExitCode::SUCCESS);
        let far = repo_with_tags(&["99.1.1"]);
        assert_eq!(suggest(now, far.path(), false).unwrap(), None);
        assert_eq!(run(now, far.path(), false), ExitCode::SUCCESS);
    }
}
