//! Participation and contact reads for a Project's client Matter Page.

use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::persons::{self, Role};
use crate::projects::{self, Project};

/// The authorized firm's Projects, including closed Projects.
///
/// # Errors
/// Returns a database error if the participation ledger cannot be read.
pub async fn firm_projects(
    db: &ApplicationStore,
    person: Option<Uuid>,
    role: Role,
    firm: Option<Uuid>,
    code: Option<&str>,
) -> Result<Vec<Project>, String> {
    let mut rows = crate::access::visible_projects_as_lawyer(db, person, role).await?;
    rows.retain(|row| {
        firm.is_none_or(|firm| row.firm_id == Some(firm))
            && code.is_none_or(|code| row.code == code)
    });
    rows.sort_unstable_by(|a, b| a.code.cmp(&b.code));
    Ok(rows)
}

/// The designated Person behind the client's sign-in address.
#[derive(Debug)]
pub struct ClientContact {
    pub person_id: Uuid,
    pub email: String,
    pub role: Role,
}

impl ClientContact {
    /// Whether the address cannot be used for client sign-in.
    #[must_use]
    pub fn placeholder(&self) -> bool {
        self.email.rsplit_once('@').is_none_or(|(local, domain)| {
            let domain = domain.to_ascii_lowercase();
            local.is_empty()
                || local.contains('@')
                || self.email.chars().any(char::is_whitespace)
                || !domain.contains('.')
                || domain.ends_with(".invalid")
                || domain == "example.com"
        })
    }
}

/// Resolve the pinned or sole eligible client DRI on the participation ledger.
///
/// # Errors
/// Returns a database error if the participation or Person cannot be read.
pub async fn client_contact(
    db: &ApplicationStore,
    project: &Project,
) -> Result<Option<ClientContact>, String> {
    let participants = projects::participations_for_project(db, project.id)
        .await
        .map_err(|error| error.to_string())?;
    let Some(id) = projects::project_client_dri(project.client_dri_person_id, &participants) else {
        return Ok(None);
    };
    Ok(persons::find_by_id(db, id)
        .await
        .map_err(|error| error.to_string())?
        .map(|person| ClientContact {
            person_id: person.id,
            email: person.email,
            role: person.role,
        }))
}

/// The newest revision of each document visible on the client Project page.
///
/// # Errors
/// Returns an error if the document inventory cannot be read.
pub async fn visible_documents(
    db: &ApplicationStore,
    project: Uuid,
) -> Result<Vec<crate::assets::Asset>, crate::assets::AssetError> {
    let groups = crate::assets::grouped_for_project(db, project).await?;
    Ok(groups
        .into_iter()
        .filter_map(|group| {
            let visible =
                |row: &crate::assets::Asset| row.visibility == crate::documents::visibility::CLIENT;
            if group.revisions.is_empty() {
                Some(group.current).filter(visible)
            } else {
                group.revisions.into_iter().find(visible)
            }
        })
        .collect())
}
