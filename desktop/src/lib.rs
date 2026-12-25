//! The Mac app’s local workspace and Project sync state.

pub mod files;

use std::collections::BTreeMap;

use serde::Deserialize;

/// One line the watch command writes.
#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Started {
        directories: Vec<String>,
    },
    Project {
        code: String,
        state: ProjectState,
        message: Option<String>,
    },
    Pass {
        projects: usize,
    },
    SignInRequired {
        message: String,
    },
    Failed {
        message: String,
    },
    /// An event a newer command added.
    #[serde(other)]
    Unknown,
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
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Watch {
    #[default]
    Starting,
    Syncing,
    UpToDate,
    SignInRequired(String),
    Failed(String),
}

/// Everything the window shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub folders: Vec<String>,
    pub watch: Watch,
    pub projects: BTreeMap<String, Project>,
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
            Event::Project {
                code,
                state,
                message,
            } => {
                let project = Project { state, message };
                self.projects.insert(code.clone(), project.clone());
                self.seen.insert(code, project);
            }
            // A Project that left the list since the last pass leaves the window.
            Event::Pass { projects } => {
                debug_assert_eq!(projects, self.seen.len());
                self.projects = std::mem::take(&mut self.seen);
                self.watch = Watch::UpToDate;
            }
            Event::SignInRequired { message } => self.watch = Watch::SignInRequired(message),
            Event::Failed { message } => self.watch = Watch::Failed(message),
            Event::Unknown => {}
        }
    }

    /// The watch command ended. Its last reason stays on screen.
    pub fn stopped(&mut self) {
        self.seen.clear();
        if !matches!(self.watch, Watch::SignInRequired(_) | Watch::Failed(_)) {
            self.watch = Watch::Failed("Navigator stopped syncing.".into());
        }
    }

    #[must_use]
    pub fn headline(&self) -> String {
        match &self.watch {
            Watch::Starting => "Starting…".into(),
            Watch::Syncing => "Syncing…".into(),
            Watch::SignInRequired(_) => "Sign in to keep syncing".into(),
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
