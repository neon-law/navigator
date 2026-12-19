//! Keep each Firm's Forgejo teams equal to the Firm's people.
//!
//! The owners team follows the Firm's active Admins. The Firm's Project team
//! (the selected-repository read team holding its active Project
//! repositories) follows the Firm's active members whose primary email is on
//! the Firm's approved email domain.
//!
//! A Person is matched to a Forgejo account by email. Only a member whose
//! account email belongs to a Person is ever removed, so the Firm's own
//! account, the reserved `navigator-admin` seat, and service identities stay.

use cloud::forgejo_operator::{ForgejoOperator, OperatorMintError};
use cloud::forgejo_organization::{ForgejoOrganizations, OrganizationError};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::forgejo_organization::{self, ProvisionError};
use crate::postgres::PostgresDb;

/// What one team's sync changed: logins added and removed, and how many
/// wanted Persons matched no single Forgejo account.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSync {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub unmatched: usize,
}

/// What one Firm's nightly sync changed. `members` is `None` when the Firm
/// has no approved email domain or no recorded Project team.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmSync {
    pub owners: TeamSync,
    pub members: Option<TeamSync>,
}

/// Why a Firm's owners team could not be synced.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Recorded(#[from] ProvisionError),
    #[error(transparent)]
    Organization(#[from] OrganizationError),
    #[error(transparent)]
    Accounts(#[from] OperatorMintError),
    #[error("PostgreSQL: {0}")]
    Postgres(#[from] sqlx::Error),
}

fn normal(email: &str) -> String {
    email.trim().to_lowercase()
}

/// The team changes that make `owners` (a team's logins) equal the accounts
/// of `admins` (the wanted Persons' emails).
///
/// `people` is every Person email that has an account; `accounts` is every
/// `(login, email)`; `keep` is never removed.
#[must_use]
pub fn plan(
    admins: &[String],
    people: &[String],
    accounts: &[(String, String)],
    owners: &[String],
    keep: &[String],
) -> TeamSync {
    let admins: Vec<String> = admins.iter().map(|email| normal(email)).collect();
    let people: Vec<String> = people.iter().map(|email| normal(email)).collect();
    let is_owner = |login: &str| owners.iter().any(|o| o.eq_ignore_ascii_case(login));
    let mut sync = TeamSync::default();
    for admin in &admins {
        let mut matches = accounts.iter().filter(|(_, email)| normal(email) == *admin);
        match (matches.next(), matches.next()) {
            (Some((login, _)), None) => {
                if !is_owner(login) {
                    sync.added.push(login.clone());
                }
            }
            _ => sync.unmatched += 1,
        }
    }
    for owner in owners {
        let Some((_, email)) = accounts
            .iter()
            .find(|(login, _)| login.eq_ignore_ascii_case(owner))
        else {
            continue;
        };
        let email = normal(email);
        if people.contains(&email)
            && !admins.contains(&email)
            && !keep.iter().any(|login| login.eq_ignore_ascii_case(owner))
        {
            sync.removed.push(owner.clone());
        }
    }
    sync
}

/// Every Firm with a recorded Forgejo organization.
///
/// # Errors
/// [`SyncError::Postgres`] for a database failure.
pub async fn firms(pg: &PostgresDb) -> Result<Vec<Uuid>, SyncError> {
    Ok(
        sqlx::query_scalar("SELECT firm_id FROM firm_forgejo_organization ORDER BY firm_id")
            .fetch_all(pg.pool())
            .await?,
    )
}

/// Sync both of `firm_id`'s teams: see [`sync_owners`] and [`sync_members`].
///
/// # Errors
/// Any [`SyncError`] from PostgreSQL or the forge.
pub async fn sync(
    pg: &PostgresDb,
    firm_id: Uuid,
    organizations: &ForgejoOrganizations,
    operator: &ForgejoOperator,
) -> Result<FirmSync, SyncError> {
    Ok(FirmSync {
        owners: sync_owners(pg, firm_id, organizations, operator).await?,
        members: sync_members(pg, firm_id, organizations, operator).await?,
    })
}

/// Every forge account, and the emails among them that belong to a Person.
async fn accounts_and_people(
    pg: &PostgresDb,
    operator: &ForgejoOperator,
) -> Result<(Vec<(String, String)>, Vec<String>), SyncError> {
    let accounts = operator.accounts().await?;
    let emails: Vec<String> = accounts.iter().map(|(_, email)| normal(email)).collect();
    let people: Vec<String> = sqlx::query_scalar(
        "SELECT lower(trim(email::text)) FROM person WHERE lower(trim(email::text)) = ANY($1)",
    )
    .bind(&emails)
    .fetch_all(pg.pool())
    .await?;
    Ok((accounts, people))
}

/// Apply `sync` to team `team_id`.
async fn apply(
    organizations: &ForgejoOrganizations,
    team_id: i64,
    sync: &TeamSync,
) -> Result<(), SyncError> {
    for login in &sync.added {
        organizations.ensure_team_member(team_id, login).await?;
    }
    for login in &sync.removed {
        organizations.remove_team_member(team_id, login).await?;
    }
    Ok(())
}

/// Sync `firm_id`'s owners team: add each active Admin's account and remove
/// each Person's account that is no longer an Admin. A Firm without a
/// recorded organization changes nothing.
///
/// # Errors
/// Any [`SyncError`] from PostgreSQL or the forge.
pub async fn sync_owners(
    pg: &PostgresDb,
    firm_id: Uuid,
    organizations: &ForgejoOrganizations,
    operator: &ForgejoOperator,
) -> Result<TeamSync, SyncError> {
    let Some(recorded) = forgejo_organization::find(pg, firm_id).await? else {
        return Ok(TeamSync::default());
    };
    let admins: Vec<String> = sqlx::query_scalar(
        "SELECT lower(trim(p.email::text)) FROM person_firm_role r JOIN person p ON p.id=r.person_id \
         WHERE r.firm_id=$1 AND r.membership='admin' AND p.deactivated_at IS NULL",
    )
    .bind(firm_id)
    .fetch_all(pg.pool())
    .await?;
    let (accounts, people) = accounts_and_people(pg, operator).await?;
    let owners = organizations.owner_logins(&recorded.organization).await?;
    let sync = plan(
        &admins,
        &people,
        &accounts,
        &owners,
        &[recorded.owner_login],
    );
    for login in &sync.added {
        organizations
            .ensure_owner(&recorded.organization, login)
            .await?;
    }
    for login in &sync.removed {
        organizations
            .remove_owner(&recorded.organization, login)
            .await?;
    }
    Ok(sync)
}

/// Sync `firm_id`'s Project team: add the account of each active member
/// (any membership) whose primary email is on the Firm's approved email
/// domain, and remove each Person's account that no longer qualifies.
///
/// Returns `None`, changing nothing, when the Firm has no recorded
/// organization, no recorded Project team, or no approved email domain.
///
/// # Errors
/// Any [`SyncError`] from PostgreSQL or the forge, including a recorded team
/// that is not a selected-repository read team.
pub async fn sync_members(
    pg: &PostgresDb,
    firm_id: Uuid,
    organizations: &ForgejoOrganizations,
    operator: &ForgejoOperator,
) -> Result<Option<TeamSync>, SyncError> {
    let Some(recorded) = forgejo_organization::find(pg, firm_id).await? else {
        return Ok(None);
    };
    let Some(team_id) = recorded.project_team_id else {
        return Ok(None);
    };
    let domain: Option<String> =
        sqlx::query_scalar("SELECT approved_email_domain FROM firm WHERE id=$1")
            .bind(firm_id)
            .fetch_optional(pg.pool())
            .await?
            .flatten();
    let Some(domain) = domain else {
        return Ok(None);
    };
    // Never widen access through a team of another shape.
    organizations
        .project_team(&recorded.organization, team_id)
        .await?;
    let members: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT lower(trim(p.email::text)) FROM person_firm_role r \
         JOIN person p ON p.id=r.person_id \
         WHERE r.firm_id=$1 AND p.deactivated_at IS NULL \
         AND lower(split_part(trim(p.email::text),'@',2))=$2",
    )
    .bind(firm_id)
    .bind(&domain)
    .fetch_all(pg.pool())
    .await?;
    let (accounts, people) = accounts_and_people(pg, operator).await?;
    let current = organizations.team_member_logins(team_id).await?;
    let sync = plan(
        &members,
        &people,
        &accounts,
        &current,
        &[recorded.owner_login],
    );
    apply(organizations, team_id, &sync).await?;
    Ok(Some(sync))
}

#[cfg(test)]
mod tests {
    use super::{plan, sync, sync_members, sync_owners, FirmSync, TeamSync};
    use crate::postgres::fixtures::{connect, fresh_schema};
    use cloud::forgejo_operator::ForgejoOperator;
    use cloud::forgejo_organization::ForgejoOrganizations;
    use serde_json::json;
    use uuid::Uuid;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(ToString::to_string).collect()
    }

    fn accounts() -> Vec<(String, String)> {
        [
            ("ada", "ada@example.test"),
            ("grace", "Grace@Example.test "),
            ("firm-account", "firm@example.test"),
            ("navigator-admin", "admin@example.test"),
            ("twin-a", "twin@example.test"),
            ("twin-b", "twin@example.test"),
        ]
        .iter()
        .map(|(login, email)| ((*login).into(), (*email).into()))
        .collect()
    }

    #[test]
    fn an_admin_is_added_and_a_demoted_person_removed() {
        let sync = plan(
            &strings(&[" ADA@example.test"]),
            &strings(&["ada@example.test", "grace@example.test"]),
            &accounts(),
            &strings(&["Grace", "firm-account", "navigator-admin"]),
            &[],
        );
        assert_eq!(
            sync,
            TeamSync {
                added: strings(&["ada"]),
                removed: strings(&["Grace"]),
                unmatched: 0,
            }
        );
    }

    #[test]
    fn an_owner_who_is_no_person_or_is_kept_stays() {
        let sync = plan(
            &[],
            &strings(&["firm@example.test"]),
            &accounts(),
            &strings(&["firm-account", "navigator-admin", "unlisted"]),
            &strings(&["firm-account"]),
        );
        assert_eq!(sync, TeamSync::default());
    }

    #[test]
    fn an_admin_without_exactly_one_account_is_unmatched() {
        let sync = plan(
            &strings(&[
                "twin@example.test",
                "nobody@example.test",
                "ada@example.test",
            ]),
            &strings(&["ada@example.test"]),
            &accounts(),
            &strings(&["ada"]),
            &[],
        );
        assert_eq!(
            sync,
            TeamSync {
                unmatched: 2,
                ..TeamSync::default()
            }
        );
    }

    // Needs a live PostgreSQL; self-skips without one.
    #[tokio::test]
    async fn a_firm_owners_team_follows_its_admins() {
        let Some((options, database)) = fresh_schema().await else {
            return;
        };
        let pg = connect(&options, &database).await;
        let firm_id = Uuid::new_v4();
        sqlx::query("INSERT INTO firm (id,name,slug,status) VALUES ($1,'Example Law PC','example-law-pc','active')")
            .bind(firm_id)
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO firm_forgejo_organization (firm_id,organization,forgejo_id,owner_login) \
             VALUES ($1,'example-law-pc',7,'firm-account')",
        )
        .bind(firm_id)
        .execute(pg.pool())
        .await
        .unwrap();
        for (name, email, membership) in [
            ("Ada Example", "ada@example.test", "admin"),
            ("Grace Example", "grace@example.test", "lawyer"),
        ] {
            let person: Uuid =
                sqlx::query_scalar("INSERT INTO person (name,email) VALUES ($1,$2) RETURNING id")
                    .bind(name)
                    .bind(email)
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
            sqlx::query(
                "INSERT INTO person_firm_role (person_id,firm_id,membership) VALUES ($1,$2,$3)",
            )
            .bind(person)
            .bind(firm_id)
            .bind(membership)
            .execute(pg.pool())
            .await
            .unwrap();
        }

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "login": "ada", "email": "ada@example.test" },
                { "login": "grace", "email": "grace@example.test" },
                { "login": "firm-account", "email": "firm@example.test" },
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/example-law-pc/teams"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 4, "name": "Owners", "permission": "owner" },
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/teams/4/members"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "login": "firm-account" }, { "login": "grace" },
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/teams/4/members/ada"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/api/v1/teams/4/members/ada"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/api/v1/teams/4/members/grace"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        let organizations = ForgejoOrganizations::new(&server.uri(), "provisioner-token").unwrap();
        let operator =
            ForgejoOperator::new(&server.uri(), "operator-git", "operator-token").unwrap();
        let sync = sync_owners(&pg, firm_id, &organizations, &operator)
            .await
            .unwrap();
        assert_eq!(
            sync,
            TeamSync {
                added: vec!["ada".into()],
                removed: vec!["grace".into()],
                unmatched: 0,
            }
        );
        assert_eq!(
            sync_owners(&pg, Uuid::new_v4(), &organizations, &operator)
                .await
                .unwrap(),
            TeamSync::default()
        );
    }

    /// A Firm with a recorded organization and three members: two on
    /// `example.test` (one with no forge account) and one granted before the
    /// domain was set. The trigger only refuses new off-domain grants.
    async fn firm_with_members(pg: &crate::postgres::PostgresDb) -> Uuid {
        let firm_id = Uuid::new_v4();
        sqlx::query("INSERT INTO firm (id,name,slug,status) VALUES ($1,'Example Law PC','example-law-pc','active')")
            .bind(firm_id)
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO firm_forgejo_organization (firm_id,organization,forgejo_id,owner_login) \
             VALUES ($1,'example-law-pc',7,'firm-account')",
        )
        .bind(firm_id)
        .execute(pg.pool())
        .await
        .unwrap();
        for (name, email, membership) in [
            ("Ada Example", "ada@example.test", "lawyer"),
            ("Aries Example", "aries@example.test", "clerk"),
            ("Old Example", "old@legacy.test", "clerk"),
        ] {
            let person: Uuid =
                sqlx::query_scalar("INSERT INTO person (name,email) VALUES ($1,$2) RETURNING id")
                    .bind(name)
                    .bind(email)
                    .fetch_one(pg.pool())
                    .await
                    .unwrap();
            sqlx::query(
                "INSERT INTO person_firm_role (person_id,firm_id,membership) VALUES ($1,$2,$3)",
            )
            .bind(person)
            .bind(firm_id)
            .bind(membership)
            .execute(pg.pool())
            .await
            .unwrap();
        }

        firm_id
    }

    /// The forge as the Project team sync reads it: team 9 holds the Firm's
    /// account, a former member, and a service account.
    async fn mount_project_team(server: &MockServer) {
        Mock::given(method("GET"))
            .and(path("/api/v1/admin/users"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "login": "ada", "email": "Ada@Example.test" },
                { "login": "old", "email": "old@legacy.test" },
                { "login": "firm-account", "email": "firm@example.test" },
                { "login": "service", "email": "service@example.test" },
            ])))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/example-law-pc/teams"))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": 4, "name": "Owners", "permission": "owner", "includes_all_repositories": true },
                { "id": 9, "name": "Projects", "permission": "read", "includes_all_repositories": false },
            ])))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/example-law-pc/teams"))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/teams/9/members"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "login": "firm-account" }, { "login": "old" }, { "login": "service" },
            ])))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/teams/9/members/ada"))
            .respond_with(ResponseTemplate::new(404))
            .mount(server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/api/v1/teams/9/members/ada"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/api/v1/teams/9/members/old"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(server)
            .await;
    }

    // Needs a live PostgreSQL; self-skips without one.
    #[tokio::test]
    async fn the_project_team_follows_members_on_the_approved_domain() {
        let Some((options, database)) = fresh_schema().await else {
            return;
        };
        let pg = connect(&options, &database).await;
        let firm_id = firm_with_members(&pg).await;
        let server = MockServer::start().await;
        let organizations = ForgejoOrganizations::new(&server.uri(), "provisioner-token").unwrap();
        let operator =
            ForgejoOperator::new(&server.uri(), "operator-git", "operator-token").unwrap();
        assert_eq!(
            sync_members(&pg, firm_id, &organizations, &operator)
                .await
                .unwrap(),
            None,
            "no Project team recorded yet"
        );
        sqlx::query("UPDATE firm_forgejo_organization SET project_team_id=9 WHERE firm_id=$1")
            .bind(firm_id)
            .execute(pg.pool())
            .await
            .unwrap();
        assert_eq!(
            sync_members(&pg, firm_id, &organizations, &operator)
                .await
                .unwrap(),
            None,
            "no approved email domain yet"
        );
        sqlx::query("UPDATE firm SET approved_email_domain='example.test' WHERE id=$1")
            .bind(firm_id)
            .execute(pg.pool())
            .await
            .unwrap();

        mount_project_team(&server).await;
        let synced = sync_members(&pg, firm_id, &organizations, &operator)
            .await
            .unwrap();
        assert_eq!(
            synced,
            Some(TeamSync {
                added: vec!["ada".into()],
                removed: vec!["old".into()],
                unmatched: 1,
            }),
            "Aries has no account yet; the Firm's account and a service account stay"
        );
        assert_eq!(
            sync(&pg, Uuid::new_v4(), &organizations, &operator)
                .await
                .unwrap(),
            FirmSync::default()
        );
    }
}
