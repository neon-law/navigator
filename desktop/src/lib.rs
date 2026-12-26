//! The Mac app’s local workspace and Project sync state.

pub mod files;
pub mod markdown;

use std::collections::{BTreeMap, VecDeque};

use chrono::{DateTime, Utc};
use serde::Deserialize;

const PULL_LOG_LIMIT: usize = 100;

/// One line the watch command writes.
#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Started {
        directories: Vec<String>,
    },
    Checking,
    Pulled {
        code: String,
        change: Change,
    },
    Project {
        code: String,
        state: ProjectState,
        navigator_version: Option<String>,
        message: Option<String>,
    },
    Pass {
        projects: usize,
    },
    Skills {
        missing: Vec<String>,
    },
    SiteRequired,
    SignInRequired {
        host: Option<String>,
        message: String,
    },
    Failed {
        message: String,
    },
    /// An event a newer command added.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    Cloned,
    Updated { revision: String },
    Downloaded { path: String },
}

impl Change {
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Cloned => "Cloned repository".into(),
            Self::Updated { revision } => {
                let short = revision.get(..12).unwrap_or(revision);
                format!("Updated to {short}")
            }
            Self::Downloaded { path } => format!("Downloaded {path}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pull {
    pub code: String,
    pub change: Change,
    pub at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProjectState {
    Synced,
    LocalWork,
    #[serde(other)]
    NeedsAttention,
}

impl ProjectState {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Synced => "Synced",
            Self::LocalWork => "Your edits kept",
            Self::NeedsAttention => "Needs attention",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub state: ProjectState,
    /// The Navigator release the Project's repository pins, never this app's own.
    pub navigator_version: Option<String>,
    pub message: Option<String>,
}

impl Project {
    #[must_use]
    pub fn version_label(&self) -> String {
        self.navigator_version.as_ref().map_or_else(
            || "Navigator version unknown".into(),
            |version| format!("Navigator {version}"),
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Watch {
    #[default]
    Starting,
    Syncing,
    UpToDate,
    SiteRequired,
    SignInRequired(String),
    Failed(String),
}

/// Everything the window shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub folders: Vec<String>,
    pub watch: Watch,
    pub projects: BTreeMap<String, Project>,
    pub last_synced: Option<DateTime<Utc>>,
    pub pulls: VecDeque<Pull>,
    /// The site to sign in to, when the watch names one.
    pub sign_in_host: Option<String>,
    /// What the last skill refresh could not bring current.
    pub missing_skills: Vec<String>,
    /// How many times the watch refreshed the skills and Firm files.
    pub skill_refreshes: usize,
    seen: BTreeMap<String, Project>,
}

impl Status {
    /// Apply one line of output. A line that is not an event changes nothing.
    pub fn read(&mut self, line: &str) {
        let Ok(event) = serde_json::from_str(line) else {
            return;
        };
        match event {
            Event::Started { directories } => {
                self.folders = directories;
                self.watch = Watch::Syncing;
            }
            Event::Checking => self.watch = Watch::Syncing,
            Event::Pulled { code, change } => {
                self.pulls.push_front(Pull {
                    code,
                    change,
                    at: Utc::now(),
                });
                self.pulls.truncate(PULL_LOG_LIMIT);
            }
            Event::Project {
                code,
                state,
                navigator_version,
                message,
            } => {
                let project = Project {
                    state,
                    navigator_version,
                    message,
                };
                self.projects.insert(code.clone(), project.clone());
                self.seen.insert(code, project);
            }
            // A Project that left the list since the last pass leaves the window.
            Event::Pass { projects } => {
                debug_assert_eq!(projects, self.seen.len());
                self.projects = std::mem::take(&mut self.seen);
                self.watch = Watch::UpToDate;
                if projects > 0
                    && self
                        .projects
                        .values()
                        .all(|project| project.state == ProjectState::Synced)
                {
                    self.last_synced = Some(Utc::now());
                }
            }
            Event::Skills { missing } => {
                self.missing_skills = missing;
                self.skill_refreshes += 1;
            }
            Event::SiteRequired => self.watch = Watch::SiteRequired,
            Event::SignInRequired { host, message } => {
                self.sign_in_host = host;
                self.watch = Watch::SignInRequired(message);
            }
            Event::Failed { message } => self.watch = Watch::Failed(message),
            Event::Unknown => {}
        }
    }

    /// The watch command ended. Its last reason stays on screen.
    pub fn stopped(&mut self) {
        self.seen.clear();
        if !matches!(
            self.watch,
            Watch::SiteRequired | Watch::SignInRequired(_) | Watch::Failed(_)
        ) {
            self.watch = Watch::Failed("Navigator stopped syncing.".into());
        }
    }

    #[must_use]
    pub fn headline(&self) -> String {
        match &self.watch {
            Watch::Starting => "Starting…".into(),
            Watch::Syncing => "Syncing…".into(),
            Watch::SignInRequired(_) => "Sign in to keep syncing".into(),
            Watch::SiteRequired => "Choose a site to sync".into(),
            Watch::Failed(message) => message.clone(),
            Watch::UpToDate => {
                let attention = self
                    .projects
                    .values()
                    .filter(|project| project.state == ProjectState::NeedsAttention)
                    .count();
                match (attention, self.projects.len()) {
                    (0, 0) => "No open Projects".into(),
                    (0, 1) => "1 Project up to date".into(),
                    (0, total) => format!("{total} Projects up to date"),
                    (1, _) => "1 Project needs attention".into(),
                    (count, _) => format!("{count} Projects need attention"),
                }
            }
        }
    }
}

/// The host in what a person typed or pasted, or `None` when it names none.
#[must_use]
pub fn site(input: &str) -> Option<String> {
    let input = input.trim();
    let host = input
        .strip_prefix("https://")
        .unwrap_or(input)
        .split('/')
        .next()?;
    let valid = !host.is_empty()
        && !host.starts_with('-')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'));
    valid.then(|| host.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(lines: &[&str]) -> Status {
        let mut status = Status::default();
        for line in lines {
            status.read(line);
        }
        status
    }

    const STARTED: &str = r#"{"event":"started","directories":["/synthetic","/other"]}"#;
    const SYNCED: &str = r#"{"event":"project","code":"one","state":"synced"}"#;
    const BLOCKED: &str =
        r#"{"event":"project","code":"two","state":"needs_attention","message":"offline"}"#;

    #[test]
    fn a_pass_reports_each_project_and_the_folder() {
        assert_eq!(Status::default().headline(), "Starting…");
        assert_eq!(after(&[STARTED]).headline(), "Syncing…");
        let status = after(&[STARTED, SYNCED, BLOCKED, r#"{"event":"pass","projects":2}"#]);
        assert_eq!(status.folders, ["/synthetic", "/other"]);
        assert_eq!(status.headline(), "1 Project needs attention");
        assert_eq!(status.projects["one"].state.label(), "Synced");
        assert_eq!(status.projects["two"].message.as_deref(), Some("offline"));
    }

    #[test]
    fn a_project_that_left_the_list_leaves_the_window() {
        let one = r#"{"event":"pass","projects":1}"#;
        let status = after(&[
            SYNCED,
            BLOCKED,
            r#"{"event":"pass","projects":2}"#,
            SYNCED,
            one,
        ]);
        assert_eq!(status.headline(), "1 Project up to date");
        assert!(!status.projects.contains_key("two"));
        let project = |code: &str, state: &str| {
            format!(r#"{{"event":"project","code":"{code}","state":"{state}"}}"#)
        };
        for (state, headline) in [
            ("synced", "2 Projects up to date"),
            ("later", "2 Projects need attention"),
        ] {
            let lines = [
                project("one", state),
                project("two", state),
                r#"{"event":"pass","projects":2}"#.into(),
            ];
            assert_eq!(
                after(&lines.each_ref().map(String::as_str)).headline(),
                headline
            );
        }
        let none = after(&[r#"{"event":"pass","projects":0}"#]);
        assert_eq!(none.headline(), "No open Projects");
    }

    #[test]
    fn a_project_names_the_version_its_repository_pins_or_that_it_is_unknown() {
        let status = after(&[
            r#"{"event":"project","code":"one","state":"synced","navigator_version":"26.12.1"}"#,
            BLOCKED,
        ]);
        assert_eq!(status.projects["one"].version_label(), "Navigator 26.12.1");
        assert_eq!(
            status.projects["two"].version_label(),
            "Navigator version unknown"
        );
    }

    #[test]
    fn unknown_output_is_ignored_and_a_new_state_asks_for_attention() {
        assert_eq!(
            after(&["not json", r#"{"event":"later","x":1}"#]),
            Status::default()
        );
        let status = after(&[r#"{"event":"project","code":"one","state":"later"}"#]);
        assert_eq!(status.projects["one"].state, ProjectState::NeedsAttention);
        for (state, label) in [
            (ProjectState::Synced, "Synced"),
            (ProjectState::LocalWork, "Your edits kept"),
            (ProjectState::NeedsAttention, "Needs attention"),
        ] {
            assert_eq!(state.label(), label);
        }
    }

    #[test]
    fn a_signed_out_site_is_named_and_missing_skills_are_kept() {
        let status = after(&[
            SYNCED,
            r#"{"event":"pass","projects":1}"#,
            r#"{"event":"sign_in_required","host":"https://two.example.com","message":"expired"}"#,
            r#"{"event":"skills","changes":2,"missing":["Firm rules need access"]}"#,
        ]);
        assert_eq!(status.headline(), "Sign in to keep syncing");
        assert_eq!(
            status.sign_in_host.as_deref(),
            Some("https://two.example.com")
        );
        assert_eq!(status.missing_skills, ["Firm rules need access"]);
        assert_eq!(status.skill_refreshes, 1);
        assert_eq!(status.projects.len(), 1);
    }

    #[test]
    fn a_watch_without_a_known_site_requests_setup() {
        let mut status = after(&[r#"{"event":"site_required"}"#]);
        status.stopped();
        assert_eq!(status.watch, Watch::SiteRequired);
        assert_eq!(status.headline(), "Choose a site to sync");
    }

    #[test]
    fn stopping_keeps_the_reason_already_shown() {
        let mut status = after(&[r#"{"event":"sign_in_required","message":"expired"}"#]);
        status.stopped();
        assert_eq!(status.headline(), "Sign in to keep syncing");
        let mut status = after(&[r#"{"event":"failed","message":"no jj"}"#]);
        status.stopped();
        assert_eq!(status.headline(), "no jj");
        let mut status = after(&[STARTED]);
        status.stopped();
        assert_eq!(status.headline(), "Navigator stopped syncing.");
    }

    #[test]
    fn only_a_successful_pass_updates_last_synced() {
        let mut status = after(&[STARTED, r#"{"event":"pass","projects":0}"#]);
        assert_eq!(status.last_synced, None);
        status.read(SYNCED);
        status.read(r#"{"event":"pass","projects":1}"#);
        let successful = status.last_synced;
        assert!(successful.is_some());

        status.read(r#"{"event":"checking"}"#);
        assert_eq!(status.watch, Watch::Syncing);
        status.read(SYNCED);
        status.read(BLOCKED);
        status.read(r#"{"event":"pass","projects":2}"#);
        assert_eq!(status.last_synced, successful);

        status.read(r#"{"event":"project","code":"one","state":"local_work"}"#);
        status.read(r#"{"event":"pass","projects":1}"#);
        assert_eq!(status.last_synced, successful);
    }

    #[test]
    fn the_log_records_pulls_even_if_the_pass_needs_attention() {
        let status = after(&[
            r#"{"event":"pulled","code":"one","change":{"kind":"cloned"}}"#,
            r#"{"event":"pulled","code":"one","change":{"kind":"updated","revision":"0123456789abcdef"}}"#,
            r#"{"event":"pulled","code":"two","change":{"kind":"downloaded","path":"documents/example.pdf"}}"#,
            SYNCED,
            BLOCKED,
            r#"{"event":"pass","projects":2}"#,
        ]);
        assert_eq!(status.last_synced, None);
        assert_eq!(status.pulls.len(), 3);
        assert_eq!(status.pulls[0].code, "two");
        assert_eq!(
            status.pulls[0].change.label(),
            "Downloaded documents/example.pdf"
        );
        assert_eq!(status.pulls[1].change.label(), "Updated to 0123456789ab");
        assert_eq!(status.pulls[2].change.label(), "Cloned repository");
    }

    #[test]
    fn the_log_retains_the_latest_pulls() {
        let mut status = Status::default();
        for index in 0..=100 {
            status.read(&format!(
                r#"{{"event":"pulled","code":"sample-{index}","change":{{"kind":"cloned"}}}}"#
            ));
        }
        assert_eq!(status.pulls.len(), 100);
        assert_eq!(status.pulls[0].code, "sample-100");
        assert_eq!(status.pulls[99].code, "sample-1");
    }

    #[test]
    fn a_site_is_read_from_a_host_or_a_pasted_link() {
        for input in ["www.example.com", " https://WWW.example.com/app "] {
            assert_eq!(site(input).as_deref(), Some("www.example.com"));
        }
        assert_eq!(site("localhost:3001").as_deref(), Some("localhost:3001"));
        for input in ["", "  ", "--help", "a b", "https://"] {
            assert_eq!(site(input), None, "{input:?}");
        }
    }
}
