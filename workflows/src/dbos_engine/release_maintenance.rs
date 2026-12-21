//! The Project release-update job the maintenance worker applies.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const APP: &str = "navigator-project-maintenance";
pub const RELEASE_QUEUE: &str = "project-release-updates";
pub const REPAIR_QUEUE: &str = "project-release-repairs";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub project: Uuid,
    pub code: String,
    pub primary: String,
    pub mirror: String,
    pub base: String,
    pub release: String,
}
impl Job {
    #[must_use]
    pub fn key(&self, stage: &str) -> String {
        format!("{stage}:{}:{}:{}", self.project, self.release, self.base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_job_key_names_its_stage_project_release_and_base() {
        let job = Job {
            project: uuid::Uuid::nil(),
            code: "sample".into(),
            primary: "main".into(),
            mirror: "origin".into(),
            base: "abc".into(),
            release: "26.11.24".into(),
        };
        assert_eq!(
            job.key("release"),
            "release:00000000-0000-0000-0000-000000000000:26.11.24:abc"
        );
    }
}
