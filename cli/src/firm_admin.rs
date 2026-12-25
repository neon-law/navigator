//! `navigator site firm list|rename|theme|add-member|remove-member|delete` and `navigator site brand
//! move|detach|delete`: administer Firms and the Brands they wear on a
//! deployment.
//!
//! Firms are named by slug and Brands by key; each verb resolves them from
//! the caller's authorized directory (`GET /app/api/firms`) and calls one
//! `/app/api` door, which is where authorization happens. Folding one Firm
//! into another is `brand move` for each of its Brands, then `firm delete`:
//! the deployment refuses to delete a Firm that still owns a Project or a
//! Brand.

mod secret;

use std::process::ExitCode;

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;

use crate::firm_forgejo::refusal;

/// One Firm as `GET /app/api/firms` lists it.
#[derive(Deserialize)]
struct Firm {
    id: uuid::Uuid,
    name: String,
    slug: String,
    brands: Vec<String>,
    #[serde(default)]
    approved_email_domain: Option<String>,
}

/// One administrative action against a deployment.
pub enum Action<'a> {
    MailProvider {
        slug: &'a str,
        settings: model::mail_provider::MailProvider,
    },
    HearingPolicy {
        slug: &'a str,
        policy: model::project_deadlines::HearingPolicy,
    },
    CalendarOwner {
        slug: &'a str,
        owner: Option<&'a str>,
    },
    List,
    Library,
    QuarantineProjectResource {
        project: &'a str,
        provider: CollaborationProvider,
    },
    Rename {
        slug: &'a str,
        name: &'a str,
    },
    /// Set the Firm's Portal Theme Brand, or clear it with `None`.
    Theme {
        slug: &'a str,
        key: Option<&'a str>,
    },
    /// Set the Firm's approved email domain, or read it with `None`.
    ApprovedEmailDomain {
        slug: &'a str,
        domain: Option<&'a str>,
    },
    /// Set the address the Firm writes from on Legal Plan matters, or clear
    /// it with `None`.
    PlanContactEmail {
        slug: &'a str,
        email: Option<&'a str>,
    },
    Delete {
        slug: &'a str,
    },
    /// Empty a Firm of every Project, then delete it.
    Retire {
        slug: &'a str,
        mode: RetireMode<'a>,
        dry_run: bool,
    },
    AdminDri {
        slug: &'a str,
        person_id: Option<uuid::Uuid>,
    },
    DemoteAdmin {
        slug: &'a str,
        person_id: uuid::Uuid,
    },
    AddMember {
        slug: &'a str,
        email: &'a str,
    },
    RemoveMember {
        slug: &'a str,
        email: &'a str,
    },
    MoveBrand {
        key: &'a str,
        to: &'a str,
    },
    DetachBrand {
        key: &'a str,
    },
    DeleteBrand {
        key: &'a str,
    },
}

/// What `firm retire` does with each Project the Firm owns.
pub enum RetireMode<'a> {
    /// Reassign every Project to another Firm, wearing one of its Brands.
    MoveTo {
        firm: &'a str,
        brand: Option<&'a str>,
    },
    /// Close every open Project.
    Close {
        reason: model::projects::ClosureReason,
        deadlines: Option<crate::commands::DeadlineCloseArg>,
    },
}

struct Site {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl Site {
    async fn hearing_policy(
        &self,
        slug: &str,
        policy: model::project_deadlines::HearingPolicy,
    ) -> Result<String> {
        let firm = self.firm(slug).await?;
        self.send(
            reqwest::Method::PUT,
            &format!("/app/api/firms/{}/hearing-policy", firm.id),
            &serde_json::to_value(policy)?,
            "set Firm hearing policy",
        )
        .await
    }

    async fn admin_dri(&self, slug: &str, person_id: Option<uuid::Uuid>) -> Result<String> {
        let firm = self.firm(slug).await?;
        let path = format!("/app/api/firms/{}/admin-dri", firm.id);
        if let Some(person_id) = person_id {
            self.send(
                reqwest::Method::PUT,
                &path,
                &serde_json::json!({"person_id": person_id}),
                "transfer Firm Admin DRI",
            )
            .await?;
        }
        let response = self
            .http
            .get(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .send()
            .await?
            .error_for_status()?;
        let value: serde_json::Value = response.json().await?;
        let saved = value
            .get("person_id")
            .context("site omitted the Firm Admin DRI")?;
        let saved: Option<uuid::Uuid> = serde_json::from_value(saved.clone())?;
        anyhow::ensure!(
            person_id.is_none() || saved == person_id,
            "the site did not confirm the Firm Admin DRI"
        );
        Ok(match saved {
            Some(id) => format!("{}: Admin DRI {id}", firm.slug),
            None => format!("{}: no Admin DRI", firm.slug),
        })
    }

    async fn demote_admin(&self, slug: &str, person_id: uuid::Uuid) -> Result<String> {
        let firm = self.firm(slug).await?;
        let response = self
            .send(
                reqwest::Method::POST,
                &format!("/app/api/firms/{}/members/demote", firm.id),
                &serde_json::json!({"person_id": person_id}),
                "demote Firm Admin",
            )
            .await?;
        let value: serde_json::Value = serde_json::from_str(&response)?;
        anyhow::ensure!(
            value["firm_id"] == serde_json::json!(firm.id)
                && value["person_id"] == serde_json::json!(person_id)
                && value["membership"] == "lawyer"
                && value["is_dri"] == false,
            "the site did not confirm the Person's Lawyer membership in this Firm"
        );
        Ok(format!("{}: {person_id} has Lawyer membership", firm.slug))
    }

    async fn add_member(&self, slug: &str, email: &str) -> Result<String> {
        let firm = self.firm(slug).await?;
        let granted = self
            .send(
                reqwest::Method::POST,
                &format!("/app/api/firms/{}/members", firm.id),
                &serde_json::json!({ "email": email }),
                "add Firm member",
            )
            .await?;
        let granted: serde_json::Value =
            serde_json::from_str(&granted).context("read the new membership")?;
        Ok(format!(
            "{}: {email} joined as {}",
            firm.slug,
            granted["membership"].as_str().unwrap_or("member")
        ))
    }

    async fn remove_member(&self, slug: &str, email: &str) -> Result<String> {
        let firm = self.firm(slug).await?;
        self.send(
            reqwest::Method::DELETE,
            &format!("/app/api/firms/{}/members", firm.id),
            &serde_json::json!({ "email": email }),
            "remove Firm member",
        )
        .await?;
        Ok(format!("{}: {email} removed", firm.slug))
    }

    async fn calendar_owner(&self, slug: &str, owner: Option<&str>) -> Result<String> {
        let firm = self.firm(slug).await?;
        let path = format!("/app/api/firms/{}/calendar-owner", firm.id);
        if let Some(owner) = owner {
            self.send(
                reqwest::Method::PUT,
                &path,
                &serde_json::json!({"owner":owner}),
                "set Firm calendar owner",
            )
            .await?;
        }
        let response = self
            .http
            .get(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .send()
            .await?
            .error_for_status()?;
        Ok(response.text().await?)
    }

    async fn firms(&self) -> Result<Vec<Firm>> {
        let response = self
            .http
            .get(format!("{}/app/api/firms", self.base))
            .bearer_auth(&self.token)
            .send()
            .await
            .context("GET /app/api/firms")?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("list Firms failed: {}", refusal(status, &body));
        }
        serde_json::from_str(&body).context("parse GET /app/api/firms")
    }

    async fn firm(&self, slug: &str) -> Result<Firm> {
        let slug = slug.trim();
        self.firms()
            .await?
            .into_iter()
            .find(|firm| firm.slug == slug)
            .ok_or_else(|| anyhow!("no Firm with the slug {slug:?} is visible to this caller"))
    }

    async fn wearer(&self, key: &str) -> Result<Firm> {
        self.firms()
            .await?
            .into_iter()
            .find(|firm| firm.brands.iter().any(|brand| brand == key))
            .ok_or_else(|| anyhow!("no Firm visible to this caller wears the Brand {key:?}"))
    }

    async fn set_mail_provider(
        &self,
        slug: &str,
        settings: model::mail_provider::MailProvider,
    ) -> Result<String> {
        let firm = self.firm(slug).await?;
        self.send(
            reqwest::Method::PUT,
            &format!("/app/api/firms/{}/mail-provider", firm.id),
            &serde_json::to_value(settings)?,
            "set Firm Mail Provider",
        )
        .await?;
        Ok("Firm Mail Provider saved.".into())
    }

    /// Move or close every Project the Firm owns, then delete the Firm and
    /// read the directory back. `dry_run` prints the plan and writes nothing.
    async fn retire(&self, slug: &str, mode: &RetireMode<'_>, dry_run: bool) -> Result<String> {
        use reqwest::Method;
        let firm = self.firm(slug).await?;
        if !firm.brands.is_empty() {
            bail!(
                "{slug} still wears Brand(s) {}; `navigator site brand move` or `detach` each first",
                firm.brands.join(", ")
            );
        }
        let owned = |projects: Vec<crate::projects::surfaces::VisibleProject>| {
            let mut owned: Vec<_> = projects
                .into_iter()
                .filter(|project| project.firm_id == Some(firm.id))
                .collect();
            owned.sort_by(|a, b| a.code.cmp(&b.code));
            owned
        };
        let projects =
            owned(crate::projects::surfaces::list_visible_projects(&self.base, &self.token).await?);
        let target = match mode {
            RetireMode::MoveTo { firm: to, brand } => {
                let target = self.firm(to).await?;
                if target.id == firm.id {
                    bail!("a Firm cannot be retired into itself");
                }
                let brand = match (*brand, target.brands.as_slice()) {
                    (Some(key), brands) if brands.iter().any(|b| b == key) => key.to_string(),
                    (Some(key), _) => bail!("{} does not wear Brand {key}", target.slug),
                    (None, [only]) => only.clone(),
                    (None, _) => bail!("{} wears no single Brand; pass --brand", target.slug),
                };
                Some((target, brand))
            }
            RetireMode::Close { .. } => None,
        };
        let mut report = Vec::new();
        for project in &projects {
            let status = project.status.as_deref().unwrap_or("unknown");
            let closed = status == "closed";
            let verb = match (&target, closed) {
                (Some((target, brand)), _) => format!("move to {} ({brand})", target.slug),
                (None, true) => "already closed".to_string(),
                (None, false) => "close".to_string(),
            };
            report.push(format!(
                "{}{}\t{status}\t{verb}",
                if dry_run { "would: " } else { "" },
                project.code
            ));
            if dry_run {
                continue;
            }
            match (&target, mode) {
                (Some((target, brand)), _) => {
                    let body = serde_json::json!({ "firm_id": target.id, "brand": brand });
                    let path = format!("/app/api/projects/{}", project.id);
                    self.send(Method::PATCH, &path, &body, "move Project")
                        .await?;
                }
                (None, RetireMode::Close { reason, deadlines }) if !closed => {
                    let choice = crate::projects::archive::confirm_close_work(
                        Some(&self.base),
                        &project.code,
                        deadlines.map(crate::commands::DeadlineCloseArg::into_choice),
                    )
                    .await?;
                    let mut body = serde_json::json!({ "transition": "close", "reason": reason });
                    if let Some(disposition) = choice {
                        body["close_deadlines"] = serde_json::json!(disposition);
                    }
                    let path = format!("/app/api/projects/{}/lifecycle", project.id);
                    self.send(Method::POST, &path, &body, "close Project")
                        .await?;
                }
                _ => {}
            }
        }
        if dry_run {
            report.push(format!("would: delete Firm {slug}; nothing was written"));
            return Ok(report.join("\n"));
        }
        if let RetireMode::MoveTo { .. } = mode {
            let left = owned(
                crate::projects::surfaces::list_visible_projects(&self.base, &self.token).await?,
            );
            if !left.is_empty() {
                bail!("{slug} still owns {} Project(s) after the move", left.len());
            }
        }
        let path = format!("/app/api/firms/{}", firm.id);
        self.send(Method::DELETE, &path, &serde_json::json!({}), "delete Firm")
            .await
            .context(
                "the Firm still owns the Projects it closed; retire with --to to reassign them instead",
            )?;
        if self.firms().await?.iter().any(|f| f.id == firm.id) {
            bail!("{slug} still appears in the Firm directory after delete");
        }
        report.push(format!("{slug}: retired and deleted {:?}", firm.name));
        Ok(report.join("\n"))
    }

    async fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &serde_json::Value,
        doing: &str,
    ) -> Result<String> {
        let response = self
            .http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            // A body on every write, so the request states its length to the
            // ingress (ENG-1226).
            .json(body)
            .send()
            .await
            .with_context(|| doing.to_string())?;
        let status = response.status();
        let body = response.text().await.with_context(|| doing.to_string())?;
        if !status.is_success() {
            bail!("{doing} refused: {}", refusal(status, &body));
        }
        Ok(body)
    }
}

/// One warning for each Firm visible to the caller whose approved email domain excludes `email`.
/// A caller who cannot read the Firm directory gets none.
pub(crate) async fn approved_domain_warnings(base: &str, token: &str, email: &str) -> Vec<String> {
    let site = Site {
        http: reqwest::Client::new(),
        base: base.to_string(),
        token: token.to_string(),
    };
    let domain = email
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    site.firms()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|firm| {
            let approved = firm.approved_email_domain.filter(|approved| *approved != domain)?;
            Some(format!(
                "warning: {email} is outside the approved email domain {approved} of {slug}; new Firm-side \
                 assignments there, including opening a Project, are refused until an Owner runs \
                 `navigator site firm approved-email-domain {slug} {domain}`",
                slug = firm.slug
            ))
        })
        .collect()
}

fn listing(firms: &[Firm]) -> String {
    firms
        .iter()
        .map(|firm| {
            let brands = if firm.brands.is_empty() {
                "(no brands)".to_string()
            } else {
                firm.brands.join(", ")
            };
            format!("{}\t{}\t{brands}", firm.slug, firm.name)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[allow(clippy::too_many_lines)] // One arm per administrative verb.
async fn run_at(base: &str, token: &str, action: Action<'_>) -> Result<String> {
    use reqwest::Method;
    let site = Site {
        http: reqwest::Client::new(),
        base: base.to_string(),
        token: token.to_string(),
    };
    let empty = serde_json::json!({});
    match action {
        Action::CalendarOwner { slug, owner } => site.calendar_owner(slug, owner).await,
        Action::HearingPolicy { slug, policy } => site.hearing_policy(slug, policy).await,
        Action::List => Ok(listing(&site.firms().await?)),
        Action::Library => {
            let libraries = crate::projects::workspace_skills::list_firm_libraries::<
                serde_json::Value,
            >(base, token)
            .await?;
            Ok(serde_json::to_string_pretty(&libraries)?)
        }
        Action::QuarantineProjectResource { project, provider } => {
            let body = serde_json::json!({ "project_code": project, "provider": provider });
            let report = site
                .send(
                    Method::POST,
                    "/app/api/integrations/project-resources/quarantine",
                    &body,
                    "quarantine Project resource",
                )
                .await?;
            let report: serde_json::Value =
                serde_json::from_str(&report).context("read quarantine outcome")?;
            match report["results"][0]["outcome"].as_str() {
                Some("quarantined") => Ok(format!("{project}: references quarantined")),
                Some("no_references") => Ok(format!("{project}: no recorded references")),
                _ => bail!("quarantine did not return a recognized outcome"),
            }
        }
        Action::MailProvider { slug, settings } => site.set_mail_provider(slug, settings).await,
        Action::Rename { slug, name } => {
            let firm = site.firm(slug).await?;
            let body = serde_json::json!({ "name": name });
            let path = format!("/app/api/firms/{}", firm.id);
            site.send(Method::PATCH, &path, &body, "rename Firm")
                .await?;
            Ok(format!(
                "{}: renamed {:?} to {name:?}",
                firm.slug, firm.name
            ))
        }
        Action::Theme { slug, key } => {
            let firm = site.firm(slug).await?;
            let body = serde_json::json!({ "portal_theme_brand_key": key });
            let path = format!("/app/api/firms/{}", firm.id);
            site.send(Method::PATCH, &path, &body, "set portal theme")
                .await?;
            Ok(match key {
                Some(key) => format!("{}: portal theme is now {key}", firm.slug),
                None => format!("{}: portal theme cleared", firm.slug),
            })
        }
        Action::ApprovedEmailDomain { slug, domain } => {
            let firm = site.firm(slug).await?;
            let Some(domain) = domain else {
                return Ok(match firm.approved_email_domain {
                    Some(domain) => format!("{}: approved email domain is {domain}", firm.slug),
                    None => format!("{}: no approved email domain", firm.slug),
                });
            };
            let body = serde_json::json!({ "approved_email_domain": domain });
            let path = format!("/app/api/firms/{}", firm.id);
            let response = site
                .send(Method::PATCH, &path, &body, "set approved email domain")
                .await?;
            let response: serde_json::Value = serde_json::from_str(&response)?;
            let saved = response
                .get("approved_email_domain")
                .and_then(serde_json::Value::as_str);
            anyhow::ensure!(
                saved == Some(domain),
                "the site did not confirm the approved email domain"
            );
            Ok(format!("{}: approved email domain is {domain}", firm.slug))
        }
        Action::PlanContactEmail { slug, email } => {
            let firm = site.firm(slug).await?;
            let body = serde_json::json!({ "plan_contact_email": email });
            let path = format!("/app/api/firms/{}", firm.id);
            site.send(Method::PATCH, &path, &body, "set plan contact address")
                .await?;
            Ok(match email {
                Some(email) => format!("{}: plan contact address is now {email}", firm.slug),
                None => format!("{}: plan contact address cleared", firm.slug),
            })
        }
        Action::Delete { slug } => {
            let firm = site.firm(slug).await?;
            let path = format!("/app/api/firms/{}", firm.id);
            site.send(Method::DELETE, &path, &empty, "delete Firm")
                .await?;
            Ok(format!("{}: deleted {:?}", firm.slug, firm.name))
        }
        Action::Retire {
            slug,
            mode,
            dry_run,
        } => site.retire(slug, &mode, dry_run).await,
        Action::AdminDri { slug, person_id } => site.admin_dri(slug, person_id).await,
        Action::DemoteAdmin { slug, person_id } => site.demote_admin(slug, person_id).await,
        Action::AddMember { slug, email } => site.add_member(slug, email).await,
        Action::RemoveMember { slug, email } => site.remove_member(slug, email).await,
        Action::MoveBrand { key, to } => {
            let target = site.firm(to).await?;
            let body = serde_json::json!({ "firm_id": target.id });
            let path = format!("/app/api/brands/{key}/firm");
            site.send(Method::PUT, &path, &body, "move Brand").await?;
            Ok(format!(
                "{key}: now worn by {} ({})",
                target.name, target.slug
            ))
        }
        Action::DetachBrand { key } => {
            let firm = site.wearer(key).await?;
            let path = format!("/app/api/firms/{}/brands/{key}", firm.id);
            site.send(Method::DELETE, &path, &empty, "detach Brand")
                .await?;
            Ok(format!(
                "{key}: no longer worn by {} ({})",
                firm.name, firm.slug
            ))
        }
        Action::DeleteBrand { key } => {
            let path = format!("/app/api/brands/{key}");
            site.send(Method::DELETE, &path, &empty, "delete Brand")
                .await?;
            Ok(format!("{key}: deleted"))
        }
    }
}

/// Run one `navigator site firm` or `navigator site brand` administrative verb.
pub async fn run(host: Option<&str>, action: Action<'_>) -> ExitCode {
    let result = async {
        let (base, token) = crate::remote::resolve(host)?;
        run_at(&base, &token, action).await
    }
    .await;
    match result {
        Ok(report) => {
            println!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{run_at, Action};
    use serde_json::json;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// A lost request and a reply cut short both name the verb that failed.
    #[tokio::test]
    async fn a_lost_or_partial_answer_names_the_verb() {
        let gone = "http://127.0.0.1:1".to_string();
        for base in [gone, crate::test_paths::hangs_up_mid_body().await] {
            let site = super::Site {
                http: reqwest::Client::new(),
                base,
                token: "t".into(),
            };
            let body = json!({});
            let sent = site.send(reqwest::Method::DELETE, "/firm", &body, "delete Firm");
            assert_eq!(sent.await.unwrap_err().to_string(), "delete Firm");
        }
    }

    #[tokio::test]
    async fn quarantine_posts_one_project_and_reads_the_outcome() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/app/api/integrations/project-resources/quarantine"))
            .and(body_json(
                json!({"project_code":"sample-litigation","provider":"notion"}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": [{"outcome": "quarantined"}]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let result = run_at(
            &server.uri(),
            "token",
            Action::QuarantineProjectResource {
                project: "sample-litigation",
                provider: super::CollaborationProvider::Notion,
            },
        )
        .await
        .unwrap();
        assert_eq!(result, "sample-litigation: references quarantined");
    }

    #[tokio::test]
    async fn library_read_prints_only_the_server_directory_as_json() {
        let server = MockServer::start().await;
        let rows = json!([{
            "slug": "sample-firm", "repository_url": null,
            "rules_repository_url": "https://forge.example.test/sample-firm/rules",
        }]);
        Mock::given(method("GET"))
            .and(path("/app/api/firm-libraries"))
            .and(wiremock::matchers::header(
                "authorization",
                "Bearer synthetic",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(&rows))
            .expect(1)
            .mount(&server)
            .await;
        let response = run_at(&server.uri(), "synthetic", Action::Library)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&response).unwrap(),
            rows
        );
    }

    const SOURCE: &str = "0192f0a0-0000-7000-8000-000000000001";
    const TARGET: &str = "0192f0a0-0000-7000-8000-000000000002";

    async fn directory() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": SOURCE, "name": "Example Duplicate", "slug": "example-duplicate",
                  "brands": ["example-brand"], "approved_email_domain": "example.com" },
                { "id": TARGET, "name": "Example Survivor", "slug": "example-survivor",
                  "brands": [] }
            ])))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn calendar_owner_writes_the_visible_firm_then_reads_the_effective_mailbox() {
        let server = directory().await;
        let path_name = format!("/app/api/firms/{SOURCE}/calendar-owner");
        let owner = "calendar@example.test";
        Mock::given(method("PUT"))
            .and(path(&*path_name))
            .and(body_json(json!({"owner":owner})))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(&*path_name))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"owner":owner})))
            .expect(2)
            .mount(&server)
            .await;
        for input in [Some(owner), None] {
            let result = run_at(
                &server.uri(),
                "t",
                Action::CalendarOwner {
                    slug: "example-duplicate",
                    owner: input,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&result).unwrap()["owner"],
                owner
            );
        }
    }

    #[tokio::test]
    async fn the_directory_lists_each_firm_with_its_brands() {
        let server = directory().await;
        let report = run_at(&server.uri(), "t", Action::List).await.unwrap();
        assert_eq!(
            report,
            "example-duplicate\tExample Duplicate\texample-brand\n\
             example-survivor\tExample Survivor\t(no brands)"
        );
    }

    #[tokio::test]
    async fn slugs_and_brand_keys_resolve_to_the_ids_each_door_takes() {
        let server = directory().await;
        Mock::given(method("PUT"))
            .and(path("/app/api/brands/example-brand/firm"))
            .and(body_json(json!({ "firm_id": TARGET })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path(format!(
                "/app/api/firms/{SOURCE}/brands/example-brand"
            )))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/firms/{TARGET}")))
            .and(body_json(json!({ "name": "Example Survivor PC" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        let base = server.uri();
        let moved = Action::MoveBrand {
            key: "example-brand",
            to: "example-survivor",
        };
        assert_eq!(
            run_at(&base, "t", moved).await.unwrap(),
            "example-brand: now worn by Example Survivor (example-survivor)"
        );
        let detached = Action::DetachBrand {
            key: "example-brand",
        };
        run_at(&base, "t", detached).await.unwrap();
        let renamed = Action::Rename {
            slug: "example-survivor",
            name: "Example Survivor PC",
        };
        run_at(&base, "t", renamed).await.unwrap();
    }

    #[tokio::test]
    async fn theme_sets_or_clears_the_firm_s_portal_theme_brand() {
        let server = directory().await;
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/firms/{SOURCE}")))
            .and(body_json(
                json!({ "portal_theme_brand_key": "example-brand" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/firms/{SOURCE}")))
            .and(body_json(json!({ "portal_theme_brand_key": null })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        let base = server.uri();
        let set = Action::Theme {
            slug: "example-duplicate",
            key: Some("example-brand"),
        };
        assert_eq!(
            run_at(&base, "t", set).await.unwrap(),
            "example-duplicate: portal theme is now example-brand"
        );
        let cleared = Action::Theme {
            slug: "example-duplicate",
            key: None,
        };
        assert_eq!(
            run_at(&base, "t", cleared).await.unwrap(),
            "example-duplicate: portal theme cleared"
        );
    }

    #[tokio::test]
    async fn add_member_posts_the_email_to_the_visible_firm_and_reports_the_membership() {
        let server = directory().await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{TARGET}/members")))
            .and(body_json(json!({ "email": "member@example.test" })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "person_id": SOURCE, "firm_id": TARGET, "membership": "lawyer"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let added = Action::AddMember {
            slug: "example-survivor",
            email: "member@example.test",
        };
        assert_eq!(
            run_at(&server.uri(), "t", added).await.unwrap(),
            "example-survivor: member@example.test joined as lawyer"
        );
    }

    #[tokio::test]
    async fn remove_member_deletes_the_email_from_the_visible_firm() {
        let server = directory().await;
        Mock::given(method("DELETE"))
            .and(path(format!("/app/api/firms/{TARGET}/members")))
            .and(body_json(json!({ "email": "member@example.test" })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let removed = Action::RemoveMember {
            slug: "example-survivor",
            email: "member@example.test",
        };
        assert_eq!(
            run_at(&server.uri(), "t", removed).await.unwrap(),
            "example-survivor: member@example.test removed"
        );
    }

    #[tokio::test]
    async fn the_servers_refusal_is_reported_and_an_unknown_slug_writes_nothing() {
        let server = directory().await;
        Mock::given(method("DELETE"))
            .and(path(format!("/app/api/firms/{SOURCE}")))
            .respond_with(ResponseTemplate::new(409).set_body_json(json!({
                "error": "conflict", "message": "That firm still owns brands."
            })))
            .mount(&server)
            .await;
        let base = server.uri();
        let error = run_at(
            &base,
            "t",
            Action::Delete {
                slug: "example-duplicate",
            },
        )
        .await
        .unwrap_err()
        .to_string();
        assert_eq!(
            error,
            "delete Firm refused: 409 Conflict: That firm still owns brands."
        );
        let error = run_at(
            &base,
            "t",
            Action::Delete {
                slug: "no-such-firm",
            },
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("no Firm with the slug"), "{error}");
    }

    #[tokio::test]
    async fn retire_lists_every_project_then_moves_them_and_deletes_the_firm() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        use wiremock::{Request, ResponseTemplate};
        let moved = Arc::new(AtomicBool::new(false));
        let deleted = Arc::new(AtomicBool::new(false));
        let server = MockServer::start().await;
        let (open_id, closed_id) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
        let flag = Arc::clone(&moved);
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(move |_: &Request| {
                let owner = if flag.load(Ordering::SeqCst) {
                    TARGET
                } else {
                    SOURCE
                };
                ResponseTemplate::new(200).set_body_json(json!([
                    {"id": open_id, "code": "a-open", "firm_id": owner, "status": "open"},
                    {"id": closed_id, "code": "b-closed", "firm_id": owner, "status": "closed"}
                ]))
            })
            .mount(&server)
            .await;
        let gone = Arc::clone(&deleted);
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .respond_with(move |_: &Request| {
                let mut firms = vec![json!({"id": TARGET, "name": "Example Survivor",
                    "slug": "example-survivor", "brands": ["example-brand"]})];
                if !gone.load(Ordering::SeqCst) {
                    firms.push(json!({"id": SOURCE, "name": "Example Duplicate",
                        "slug": "example-duplicate", "brands": []}));
                }
                ResponseTemplate::new(200).set_body_json(firms)
            })
            .mount(&server)
            .await;
        for id in [open_id, closed_id] {
            let flag = Arc::clone(&moved);
            Mock::given(method("PATCH"))
                .and(path(format!("/app/api/projects/{id}")))
                .and(body_json(
                    json!({"firm_id": TARGET, "brand": "example-brand"}),
                ))
                .respond_with(move |_: &Request| {
                    flag.store(true, Ordering::SeqCst);
                    ResponseTemplate::new(200)
                })
                .expect(1)
                .mount(&server)
                .await;
        }
        let gone = Arc::clone(&deleted);
        Mock::given(method("DELETE"))
            .and(path(format!("/app/api/firms/{SOURCE}")))
            .respond_with(move |_: &Request| {
                gone.store(true, Ordering::SeqCst);
                ResponseTemplate::new(204)
            })
            .expect(1)
            .mount(&server)
            .await;
        let retire = |dry_run| Action::Retire {
            slug: "example-duplicate",
            mode: super::RetireMode::MoveTo {
                firm: "example-survivor",
                brand: None,
            },
            dry_run,
        };
        let plan = run_at(&server.uri(), "t", retire(true)).await.unwrap();
        assert!(plan.contains("a-open\topen\tmove"), "{plan}");
        assert!(plan.contains("b-closed\tclosed\tmove"), "{plan}");
        assert!(!moved.load(Ordering::SeqCst) && !deleted.load(Ordering::SeqCst));
        let report = run_at(&server.uri(), "t", retire(false)).await.unwrap();
        assert!(report.contains("retired and deleted"), "{report}");
        assert!(deleted.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn retire_refuses_a_firm_that_still_wears_a_brand_before_writing() {
        let server = directory().await;
        let error = run_at(
            &server.uri(),
            "t",
            Action::Retire {
                slug: "example-duplicate",
                mode: super::RetireMode::MoveTo {
                    firm: "example-survivor",
                    brand: None,
                },
                dry_run: false,
            },
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("still wears Brand"), "{error}");
    }

    #[derive(clap::Parser)]
    struct FirmCli {
        #[command(subcommand)]
        action: super::SiteFirmCmd,
    }

    #[derive(clap::Parser)]
    struct BrandCli {
        #[command(subcommand)]
        action: super::SiteBrandCmd,
    }

    async fn firm(args: &[&str]) -> std::process::ExitCode {
        use clap::Parser;
        let cli = FirmCli::try_parse_from(std::iter::once("firm").chain(args.iter().copied()))
            .expect("invariant: the test names a firm verb");
        super::run_firm(cli.action).await
    }

    async fn brand(args: &[&str]) -> std::process::ExitCode {
        use clap::Parser;
        let cli = BrandCli::try_parse_from(std::iter::once("brand").chain(args.iter().copied()))
            .expect("invariant: the test names a brand verb");
        super::run_brand(cli.action).await
    }

    async fn write(server: &MockServer, verb: &str, route: String, status: u16) {
        Mock::given(method(verb))
            .and(path(route))
            .respond_with(ResponseTemplate::new(status).set_body_json(json!({})))
            .expect(1)
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn forgejo_provisioning_stops_when_the_site_cannot_list_the_firm() {
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let host = server.uri();
        let code = firm(&["provision-forgejo", "sample-firm", "--host", &host]).await;
        assert_eq!(code, std::process::ExitCode::FAILURE);
        let requests = server.received_requests().await.unwrap();
        assert!(requests
            .iter()
            .all(|request| request.method.as_str() == "GET"));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One walk reaches every verb's door.
    async fn every_firm_and_brand_verb_reaches_its_door_through_the_stored_login() {
        use std::process::ExitCode;
        let server = directory().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        Mock::given(method("PUT"))
            .and(path(format!("/app/api/firms/{SOURCE}/mail-provider")))
            .and(body_json(json!({ "provider": "gmail" })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!("/app/api/firms/{SOURCE}/hearing-policy")))
            .and(body_json(json!({
                "remote_buffer_minutes": 15,
                "in_person_buffer_minutes": 45,
                "daily_cap": 3
            })))
            .respond_with(ResponseTemplate::new(200).set_body_string("saved"))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!("/app/api/firms/{SOURCE}/calendar-owner")))
            .and(body_json(json!({ "owner": "" })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{SOURCE}/calendar-owner")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "owner": null })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/integrations/project-resources/quarantine"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": [{ "outcome": "no_references" }]
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/firm-libraries"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/firms/{SOURCE}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(3)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{SOURCE}/members")))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(json!({ "membership": "lawyer" })),
            )
            .expect(1)
            .mount(&server)
            .await;
        write(
            &server,
            "DELETE",
            format!("/app/api/firms/{SOURCE}/members"),
            204,
        )
        .await;
        write(&server, "DELETE", format!("/app/api/firms/{TARGET}"), 204).await;
        write(
            &server,
            "PUT",
            "/app/api/brands/example-brand/firm".into(),
            200,
        )
        .await;
        write(
            &server,
            "DELETE",
            format!("/app/api/firms/{SOURCE}/brands/example-brand"),
            204,
        )
        .await;
        write(
            &server,
            "DELETE",
            "/app/api/brands/example-brand".into(),
            204,
        )
        .await;

        let slug = "example-duplicate";
        let email = "member@example.test";
        for args in [
            &["mail-provider", slug, "gmail"][..],
            &[
                "hearing-policy",
                slug,
                "--remote-buffer-minutes",
                "15",
                "--in-person-buffer-minutes",
                "45",
                "--daily-cap",
                "3",
            ],
            &["calendar-owner", slug, "--clear"],
            &["quarantine-project-resource", "sample-litigation", "slack"],
            &["list"],
            &["library"],
            &["rename", slug, "Example Renamed"],
            &["theme", slug, "example-brand"],
            &["theme", slug, "--clear"],
            &["add-member", slug, "--email", email],
            &["remove-member", slug, "--email", email],
            &["delete", "example-survivor"],
        ] {
            assert_eq!(firm(args).await, ExitCode::SUCCESS, "{args:?}");
        }
        for args in [
            &["move", "example-brand", "--to", "example-survivor"][..],
            &["detach", "example-brand"],
            &["delete", "example-brand"],
        ] {
            assert_eq!(brand(args).await, ExitCode::SUCCESS, "{args:?}");
        }
    }

    #[tokio::test]
    async fn refusals_and_mismatched_mail_settings_exit_nonzero_without_writing() {
        use std::process::ExitCode;
        let server = directory().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let tenant = "0192f0a0-0000-7000-8000-0000000000aa";
        // Outlook needs both ids and Gmail takes neither; nothing is sent.
        assert_eq!(
            firm(&["mail-provider", "example-duplicate", "outlook"]).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            firm(&[
                "mail-provider",
                "example-duplicate",
                "gmail",
                "--tenant-id",
                tenant,
                "--client-id",
                tenant
            ])
            .await,
            ExitCode::FAILURE
        );
        // A Brand no visible Firm wears cannot be detached.
        assert_eq!(brand(&["detach", "unworn-brand"]).await, ExitCode::FAILURE);
        // An unrecognized quarantine outcome is a failure, not a success.
        Mock::given(method("POST"))
            .and(path("/app/api/integrations/project-resources/quarantine"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "results": [] })))
            .mount(&server)
            .await;
        assert_eq!(
            firm(&["quarantine-project-resource", "sample-litigation", "notion"]).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .filter(|r| r.method != wiremock::http::Method::GET)
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn outlook_settings_carry_both_ids_and_a_refused_directory_fails() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .respond_with(ResponseTemplate::new(403).set_body_json(json!({
                "error": "forbidden", "message": "Not an administrator."
            })))
            .mount(&server)
            .await;
        let error = run_at(&server.uri(), "t", Action::List)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "list Firms failed: 403 Forbidden: Not an administrator."
        );

        let server = directory().await;
        let tenant = uuid::Uuid::now_v7();
        let client = uuid::Uuid::now_v7();
        Mock::given(method("PUT"))
            .and(path(format!("/app/api/firms/{SOURCE}/mail-provider")))
            .and(body_json(json!({
                "provider": "outlook", "tenant_id": tenant, "client_id": client
            })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let saved = run_at(
            &server.uri(),
            "t",
            Action::MailProvider {
                slug: "example-duplicate",
                settings: model::mail_provider::MailProvider::Outlook {
                    tenant_id: tenant,
                    client_id: client,
                },
            },
        )
        .await
        .unwrap();
        assert_eq!(saved, "Firm Mail Provider saved.");
    }

    #[tokio::test]
    async fn approved_email_domain_is_normalized_and_must_be_confirmed() {
        use std::process::ExitCode;
        let server = directory().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/firms/{SOURCE}")))
            .and(body_json(json!({ "approved_email_domain": "example.com" })))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "approved_email_domain": "example.com" })),
            )
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/firms/{SOURCE}")))
            .and(body_json(json!({ "approved_email_domain": "example.org" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(&server)
            .await;
        let domain = |domain| firm_args(["approved-email-domain", "example-duplicate", domain]);
        assert_eq!(domain(" Example.COM ").await, ExitCode::SUCCESS);
        assert_eq!(domain("example.org").await, ExitCode::FAILURE);
        assert_eq!(
            firm_args(["approved-email-domain", "example-duplicate"]).await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn plan_contact_address_is_set_or_cleared() {
        use std::process::ExitCode;
        let server = directory().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        for email in [Some("contact@example.com"), None] {
            Mock::given(method("PATCH"))
                .and(path(format!("/app/api/firms/{SOURCE}")))
                .and(body_json(json!({ "plan_contact_email": email })))
                .respond_with(ResponseTemplate::new(200))
                .expect(1)
                .mount(&server)
                .await;
            let setting = email.unwrap_or("--clear");
            assert_eq!(
                firm_args(["plan-contact-email", "example-duplicate", setting]).await,
                ExitCode::SUCCESS
            );
        }
    }

    #[tokio::test]
    async fn approved_email_domain_is_read_back_and_warns_about_an_address_outside_it() {
        let server = directory().await;
        let uri = server.uri();
        let read = |slug| {
            run_at(
                &uri,
                "t",
                Action::ApprovedEmailDomain { slug, domain: None },
            )
        };
        assert_eq!(
            read("example-duplicate").await.unwrap(),
            "example-duplicate: approved email domain is example.com"
        );
        assert_eq!(
            read("example-survivor").await.unwrap(),
            "example-survivor: no approved email domain"
        );
        let warnings = |email| super::approved_domain_warnings(&uri, "t", email);
        assert_eq!(
            warnings("sample-lawyer@firm-b.test").await,
            ["warning: sample-lawyer@firm-b.test is outside the approved email domain example.com of \
              example-duplicate; new Firm-side assignments there, including opening a Project, are \
              refused until an Owner runs `navigator site firm approved-email-domain example-duplicate \
              firm-b.test`"]
        );
        assert!(warnings("sample-lawyer@Example.COM").await.is_empty());
        assert!(
            super::approved_domain_warnings("http://127.0.0.1:1", "t", "a@firm-b.test")
                .await
                .is_empty()
        );
    }

    async fn firm_args<const N: usize>(args: [&str; N]) -> std::process::ExitCode {
        firm(&args).await
    }

    #[tokio::test]
    async fn outlook_settings_and_an_absent_admin_dri_reach_the_site_through_the_cli() {
        use std::process::ExitCode;
        let server = directory().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let tenant = "0192f0a0-0000-7000-8000-0000000000aa";
        Mock::given(method("PUT"))
            .and(path(format!("/app/api/firms/{SOURCE}/mail-provider")))
            .and(body_json(json!({
                "provider": "outlook", "tenant_id": tenant, "client_id": tenant
            })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{SOURCE}/admin-dri")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "person_id": null })))
            .expect(1)
            .mount(&server)
            .await;
        let outlook = [
            "mail-provider",
            "example-duplicate",
            "outlook",
            "--tenant-id",
            tenant,
            "--client-id",
            tenant,
        ];
        assert_eq!(firm(&outlook).await, ExitCode::SUCCESS);
        assert_eq!(
            firm(&["admin-dri", "example-duplicate"]).await,
            ExitCode::SUCCESS
        );
    }

    /// A transfer writes the new Admin DRI and confirms it on readback; a
    /// demotion confirms the Lawyer membership the site reports, and a
    /// readback that disagrees fails the verb.
    #[tokio::test]
    async fn admin_dri_transfer_and_demotion_confirm_the_sites_readback() {
        use std::process::ExitCode;
        let server = directory().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let person = "0192f0a0-0000-7000-8000-0000000000bb";
        let other = "0192f0a0-0000-7000-8000-0000000000cc";
        Mock::given(method("PUT"))
            .and(path(format!("/app/api/firms/{SOURCE}/admin-dri")))
            .and(body_json(json!({ "person_id": person })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{SOURCE}/admin-dri")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "person_id": person })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{SOURCE}/members/demote")))
            .and(body_json(json!({ "person_id": person })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "firm_id": SOURCE, "person_id": person, "membership": "lawyer", "is_dri": false
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{SOURCE}/members/demote")))
            .and(body_json(json!({ "person_id": other })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "firm_id": SOURCE, "person_id": other, "membership": "admin", "is_dri": false
            })))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            firm(&["admin-dri", "example-duplicate", "--person-id", person]).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            firm(&["demote-admin", "example-duplicate", "--person-id", person]).await,
            ExitCode::SUCCESS
        );
        assert_ne!(
            firm(&["demote-admin", "example-duplicate", "--person-id", other]).await,
            ExitCode::SUCCESS
        );
    }

    /// A move names a Brand the target wears, never the retiring Firm itself.
    #[tokio::test]
    async fn retire_refuses_a_target_that_cannot_take_the_projects() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": SOURCE, "name": "Example Duplicate", "slug": "example-duplicate",
                  "brands": [] },
                { "id": TARGET, "name": "Example Survivor", "slug": "example-survivor",
                  "brands": ["example-one", "example-two"] }
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        let retire = |firm, brand| Action::Retire {
            slug: "example-duplicate",
            mode: super::RetireMode::MoveTo { firm, brand },
            dry_run: true,
        };
        for (firm, brand, refusal) in [
            ("example-duplicate", None, "into itself"),
            (
                "example-survivor",
                Some("example-other"),
                "does not wear Brand",
            ),
            ("example-survivor", None, "wears no single Brand"),
        ] {
            let error = run_at(&server.uri(), "t", retire(firm, brand))
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(refusal), "{error}");
        }
        let plan = run_at(
            &server.uri(),
            "t",
            retire("example-survivor", Some("example-two")),
        )
        .await
        .unwrap();
        assert!(plan.contains("would: delete Firm"), "{plan}");
    }

    /// `--close` closes each open Project, skips a closed one, and deletes the
    /// Firm only after the directory stops listing it.
    #[tokio::test]
    async fn retire_close_closes_open_projects_then_deletes_the_firm() {
        use std::process::ExitCode;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use wiremock::Request;
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let open_id = uuid::Uuid::now_v7();
        let closed_id = uuid::Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": open_id, "code": "a-open", "firm_id": SOURCE, "status": "open"},
                {"id": closed_id, "code": "b-closed", "firm_id": SOURCE, "status": "closed"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{open_id}/deadlines")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/projects/{open_id}/lifecycle")))
            .and(body_json(
                json!({ "transition": "close", "reason": "engagement_completed", "close_deadlines": "cancel" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(3)
            .mount(&server)
            .await;
        let deleted = Arc::new(AtomicBool::new(false));
        let gone = Arc::clone(&deleted);
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .respond_with(move |_: &Request| {
                let mut firms = vec![json!({"id": TARGET, "name": "Example Survivor",
                    "slug": "example-survivor", "brands": []})];
                if !gone.load(Ordering::SeqCst) {
                    firms.push(json!({"id": SOURCE, "name": "Example Duplicate",
                        "slug": "example-duplicate", "brands": []}));
                }
                ResponseTemplate::new(200).set_body_json(firms)
            })
            .mount(&server)
            .await;
        // The first delete is answered but the Firm stays listed; the second
        // takes it out of the directory.
        Mock::given(method("DELETE"))
            .and(path(format!("/app/api/firms/{SOURCE}")))
            .respond_with(ResponseTemplate::new(204))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let flag = Arc::clone(&deleted);
        Mock::given(method("DELETE"))
            .and(path(format!("/app/api/firms/{SOURCE}")))
            .respond_with(move |_: &Request| {
                flag.store(true, Ordering::SeqCst);
                ResponseTemplate::new(204)
            })
            .mount(&server)
            .await;
        let close = [
            "retire",
            "example-duplicate",
            "--close",
            "--reason",
            "engagement_completed",
            "--deadlines",
            "cancel",
        ];
        assert_eq!(firm(&close).await, ExitCode::FAILURE);
        Mock::given(method("DELETE"))
            .respond_with(ResponseTemplate::new(409))
            .with_priority(1)
            .up_to_n_times(1)
            .mount(&server)
            .await;
        assert_eq!(firm(&close).await, ExitCode::FAILURE);
        assert!(!deleted.load(Ordering::SeqCst));
        assert_eq!(firm(&close).await, ExitCode::SUCCESS);
    }

    /// A move whose Projects are still owned afterwards stops before deleting.
    #[tokio::test]
    async fn retire_move_stops_when_the_firm_still_owns_projects() {
        use std::process::ExitCode;
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let project = uuid::Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": SOURCE, "name": "Example Duplicate", "slug": "example-duplicate",
                  "brands": [] },
                { "id": TARGET, "name": "Example Survivor", "slug": "example-survivor",
                  "brands": ["example-brand"] }
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": project, "code": "a-open", "firm_id": SOURCE, "status": "open"}
            ])))
            .mount(&server)
            .await;
        write(
            &server,
            "PATCH",
            format!("/app/api/projects/{project}"),
            200,
        )
        .await;
        Mock::given(method("DELETE"))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&server)
            .await;
        let args = [
            "retire",
            "example-duplicate",
            "--to",
            "example-survivor",
            "--brand",
            "example-brand",
        ];
        assert_eq!(firm(&args).await, ExitCode::FAILURE);
    }
}

use crate::{firm_forgejo, HostOpt};
use clap::Subcommand;

#[derive(Clone, Copy, clap::ValueEnum, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CollaborationProvider {
    Slack,
    Notion,
}

#[derive(Subcommand)]
pub enum SiteFirmCmd {
    /// Select Gmail or configure the Firm's Outlook public client.
    MailProvider {
        slug: String,
        #[arg(value_parser = ["gmail", "outlook"])]
        provider: String,
        #[arg(long, requires = "client_id")]
        tenant_id: Option<uuid::Uuid>,
        #[arg(long, requires = "tenant_id")]
        client_id: Option<uuid::Uuid>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Set hearing buffers and the daily cap (Owner).
    HearingPolicy {
        slug: String,
        #[arg(long)]
        remote_buffer_minutes: u16,
        #[arg(long)]
        in_person_buffer_minutes: u16,
        #[arg(long)]
        daily_cap: u8,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Read or set the Firm's shared Google Calendar owner (Owner only).
    CalendarOwner {
        slug: String,
        #[arg(long, conflicts_with = "clear")]
        owner: Option<String>,
        #[arg(long)]
        clear: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Manage Firm integration credentials.
    #[command(subcommand)]
    Secret(secret::Command),
    /// Detach a Project's stale collaboration references and record the action.
    QuarantineProjectResource {
        /// The Project's exact code.
        project: String,
        /// The provider whose references should be detached.
        provider: CollaborationProvider,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Create or reconcile the Firm's Forgejo organization.
    ///
    /// The deployment's provisioning identity creates the private
    /// organization the Firm's slug names, and adds the account the Firm's
    /// own Forgejo access token authenticates to its owners team, so the
    /// Firm's Project repositories can be created or copied there without
    /// anyone holding site administration. Safe to re-run: an existing
    /// organization and owner are left as they are. Owner, or an Admin of
    /// the Firm.
    ProvisionForgejo {
        /// The Firm's slug, as `GET /app/api/firms` lists it.
        slug: String,
        /// Ensure the private Firm Library has a main branch.
        #[arg(long)]
        library: bool,
        /// Record this selected-repository read team as the Firm's Project
        /// team. Each night, Firm members whose primary email is on the
        /// Firm's approved email domain are kept in it.
        #[arg(long, value_name = "TEAM_ID")]
        project_team: Option<i64>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// List the Firms this login may administer: slug, name, and the Brands
    /// each wears, one Firm per tab-separated line.
    List {
        #[command(flatten)]
        host: HostOpt,
    },
    /// List this login's Firm Library and rules bindings on the selected host as JSON.
    Library {
        #[command(flatten)]
        host: HostOpt,
    },
    /// Rename a Firm. Its slug, and the Forgejo organization the slug names,
    /// is unchanged. Owner, or an Admin of the Firm.
    Rename {
        /// The Firm's slug, as `navigator site firm list` prints it.
        slug: String,
        /// The Firm's new display name.
        name: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Set the Firm's Portal Theme Brand: the Brand it owns whose colours,
    /// logo, and name every signed-in `/app` page reached through the
    /// Firm's hosts wears. Owner, or an Admin of the Firm.
    #[command(group(clap::ArgGroup::new("theme").required(true).args(["key", "clear"])))]
    Theme {
        /// The Firm's slug, as `navigator site firm list` prints it.
        slug: String,
        /// The key of a Brand this Firm owns.
        key: Option<String>,
        /// Clear the theme, so each host keeps its own Brand's look.
        #[arg(long)]
        clear: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Set the primary email domain required for new firm-side assignments at this Firm (Owner), or print it.
    ApprovedEmailDomain {
        /// The Firm's slug, as `navigator site firm list` prints it.
        slug: String,
        /// An email domain such as example.com. Omit it to print the current domain.
        domain: Option<String>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Set the one address drafts go out from on every matter a Legal Plan
    /// pays for, whatever Brand it wears. Owner, or an Admin of the Firm.
    #[command(group(clap::ArgGroup::new("contact").required(true).args(["email", "clear"])))]
    PlanContactEmail {
        /// The Firm's slug, as `navigator site firm list` prints it.
        slug: String,
        /// An address the Firm receives, such as contact@example.com.
        email: Option<String>,
        /// Clear it, so drafts go out from the lawyer's own address.
        #[arg(long)]
        clear: bool,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Read the Firm's Admin DRI. An Owner can transfer the designation with --person-id.
    AdminDri {
        /// The Firm's slug, as `navigator site firm list` prints it.
        slug: String,
        /// The Person UUID, as `navigator site person show` prints it.
        #[arg(long)]
        person_id: Option<uuid::Uuid>,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Demote another Admin to Lawyer membership as Owner or the Firm's Admin DRI.
    DemoteAdmin {
        /// The Firm's slug, as `navigator site firm list` prints it.
        slug: String,
        /// The Person UUID, as `navigator site person show` prints it.
        #[arg(long)]
        person_id: uuid::Uuid,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Give an existing Person a membership at this Firm: the membership
    /// their role names. Owner, or an Admin of the Firm for a Person already
    /// in its directory; only the Owner grants an Admin membership.
    AddMember {
        /// The Firm's slug, as `navigator site firm list` prints it.
        slug: String,
        /// The Person's email address, primary or alias.
        #[arg(long)]
        email: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Remove a Person's membership at this Firm. Their Person record,
    /// Project participation, and conflicts history are unchanged. Owner, or
    /// an Admin of the Firm. Owner and the Firm's Admin DRI may remove another
    /// Admin after transferring the designation if the target holds it.
    RemoveMember {
        /// The Firm's slug, as `navigator site firm list` prints it.
        slug: String,
        /// The Person's email address, primary or alias.
        #[arg(long)]
        email: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Delete a Firm and its memberships. Refused while the Firm owns any
    /// Project or Brand: move each Brand with `navigator site brand move`
    /// first. Owner, or an Admin of the Firm.
    Delete {
        /// The Firm's slug, as `navigator site firm list` prints it.
        slug: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Empty a Firm and delete it: list every Project it owns, then move each
    /// to another Firm (`--to`) or close each open one (`--close`), with no
    /// checkout needed. The Firm must wear no Brand. `--dry-run` prints the
    /// plan and writes nothing.
    #[command(group(clap::ArgGroup::new("retire_mode").required(true).args(["to", "close"])))]
    Retire {
        /// The Firm's slug, as `navigator site firm list` prints it.
        slug: String,
        /// The slug of the Firm that takes every Project.
        #[arg(long)]
        to: Option<String>,
        /// The target Firm's Brand for the moved Projects; optional when it wears one.
        #[arg(long, requires = "to")]
        brand: Option<String>,
        /// Close every open Project instead of moving it.
        #[arg(long, requires = "reason")]
        close: bool,
        /// Why the matters closed.
        #[arg(long, value_enum, requires = "close")]
        reason: Option<crate::commands::ClosureReasonArg>,
        /// Confirm Task closeout and choose how to resolve all open Deadlines.
        #[arg(long, value_enum, requires = "close")]
        deadlines: Option<crate::commands::DeadlineCloseArg>,
        /// Print the plan and write nothing.
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        host: HostOpt,
    },
}

#[derive(Subcommand)]
pub enum SiteBrandCmd {
    /// Move a Brand to another Firm, so its public pages name that Firm's
    /// legal entity. Owner only.
    Move {
        /// The Brand's key, as `navigator site firm list` prints it.
        key: String,
        /// The slug of the Firm the Brand moves to.
        #[arg(long)]
        to: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Stop the Firm that wears a Brand from wearing it. The Brand row
    /// remains. Owner, or an Admin of that Firm.
    Detach {
        /// The Brand's key, as `navigator site firm list` prints it.
        key: String,
        #[command(flatten)]
        host: HostOpt,
    },
    /// Delete a Brand. Refused while any Firm wears it (`detach` it first)
    /// or any Project names it. Owner, or the owning Firm's Admin DRI.
    Delete {
        /// The Brand's key.
        key: String,
        #[command(flatten)]
        host: HostOpt,
    },
}

async fn set_mail_provider(
    host: Option<&str>,
    slug: &str,
    provider: &str,
    tenant_id: Option<uuid::Uuid>,
    client_id: Option<uuid::Uuid>,
) -> ExitCode {
    use model::mail_provider::MailProvider;
    let settings = match (provider, tenant_id, client_id) {
        ("gmail", None, None) => MailProvider::Gmail,
        ("outlook", Some(tenant_id), Some(client_id)) => MailProvider::Outlook {
            tenant_id,
            client_id,
        },
        _ => {
            eprintln!("Outlook requires --tenant-id and --client-id; Gmail takes neither.");
            return ExitCode::FAILURE;
        }
    };
    run(host, Action::MailProvider { slug, settings }).await
}

async fn set_hearing_policy(
    host: Option<&str>,
    slug: &str,
    policy: model::project_deadlines::HearingPolicy,
) -> ExitCode {
    run(host, Action::HearingPolicy { slug, policy }).await
}

#[allow(clippy::too_many_lines)] // One arm per Firm verb.
pub async fn run_firm(action: SiteFirmCmd) -> ExitCode {
    match action {
        SiteFirmCmd::MailProvider {
            slug,
            provider,
            tenant_id,
            client_id,
            host,
        } => set_mail_provider(host.host.as_deref(), &slug, &provider, tenant_id, client_id).await,
        SiteFirmCmd::HearingPolicy {
            slug,
            remote_buffer_minutes,
            in_person_buffer_minutes,
            daily_cap,
            host,
        } => {
            let policy = model::project_deadlines::HearingPolicy {
                remote_buffer_minutes,
                in_person_buffer_minutes,
                daily_cap,
            };
            set_hearing_policy(host.host.as_deref(), &slug, policy).await
        }
        SiteFirmCmd::CalendarOwner {
            slug,
            owner,
            clear,
            host,
        } => {
            run(
                host.host.as_deref(),
                Action::CalendarOwner {
                    slug: &slug,
                    owner: if clear { Some("") } else { owner.as_deref() },
                },
            )
            .await
        }
        SiteFirmCmd::Secret(command) => command.run().await,
        SiteFirmCmd::QuarantineProjectResource {
            project,
            provider,
            host,
        } => {
            run(
                host.host.as_deref(),
                Action::QuarantineProjectResource {
                    project: &project,
                    provider,
                },
            )
            .await
        }
        SiteFirmCmd::ProvisionForgejo {
            slug,
            library,
            project_team,
            host,
        } => firm_forgejo::provision(host.host.as_deref(), &slug, library, project_team).await,
        SiteFirmCmd::List { host } => run(host.host.as_deref(), Action::List).await,
        SiteFirmCmd::Library { host } => run(host.host.as_deref(), Action::Library).await,
        SiteFirmCmd::Rename { slug, name, host } => {
            run(
                host.host.as_deref(),
                Action::Rename {
                    slug: &slug,
                    name: &name,
                },
            )
            .await
        }
        SiteFirmCmd::Theme {
            slug,
            key,
            clear: _,
            host,
        } => {
            run(
                host.host.as_deref(),
                Action::Theme {
                    slug: &slug,
                    key: key.as_deref(),
                },
            )
            .await
        }
        SiteFirmCmd::ApprovedEmailDomain { slug, domain, host } => {
            let domain = domain.map(|domain| domain.trim().to_ascii_lowercase());
            run(
                host.host.as_deref(),
                Action::ApprovedEmailDomain {
                    slug: &slug,
                    domain: domain.as_deref(),
                },
            )
            .await
        }
        SiteFirmCmd::PlanContactEmail {
            slug, email, host, ..
        } => {
            run(
                host.host.as_deref(),
                Action::PlanContactEmail {
                    slug: &slug,
                    email: email.as_deref(),
                },
            )
            .await
        }
        SiteFirmCmd::AdminDri {
            slug,
            person_id,
            host,
        } => {
            run(
                host.host.as_deref(),
                Action::AdminDri {
                    slug: &slug,
                    person_id,
                },
            )
            .await
        }
        SiteFirmCmd::DemoteAdmin {
            slug,
            person_id,
            host,
        } => {
            run(
                host.host.as_deref(),
                Action::DemoteAdmin {
                    slug: &slug,
                    person_id,
                },
            )
            .await
        }
        SiteFirmCmd::AddMember { slug, email, host } => {
            let (slug, email) = (slug.as_str(), email.as_str());
            run(host.host.as_deref(), Action::AddMember { slug, email }).await
        }
        SiteFirmCmd::RemoveMember { slug, email, host } => {
            let (slug, email) = (slug.as_str(), email.as_str());
            run(host.host.as_deref(), Action::RemoveMember { slug, email }).await
        }
        SiteFirmCmd::Delete { slug, host } => {
            run(host.host.as_deref(), Action::Delete { slug: &slug }).await
        }
        SiteFirmCmd::Retire {
            slug,
            to,
            brand,
            close: _,
            reason,
            deadlines,
            dry_run,
            host,
        } => {
            let mode = match (to.as_deref(), reason) {
                (Some(firm), _) => RetireMode::MoveTo {
                    firm,
                    brand: brand.as_deref(),
                },
                (None, reason) => RetireMode::Close {
                    reason: reason
                        .expect("invariant: clap requires --to or --close with --reason")
                        .into_reason(),
                    deadlines,
                },
            };
            run(
                host.host.as_deref(),
                Action::Retire {
                    slug: &slug,
                    mode,
                    dry_run,
                },
            )
            .await
        }
    }
}

pub async fn run_brand(action: SiteBrandCmd) -> ExitCode {
    match action {
        SiteBrandCmd::Move { key, to, host } => {
            run(
                host.host.as_deref(),
                Action::MoveBrand { key: &key, to: &to },
            )
            .await
        }
        SiteBrandCmd::Detach { key, host } => {
            run(host.host.as_deref(), Action::DetachBrand { key: &key }).await
        }
        SiteBrandCmd::Delete { key, host } => {
            run(host.host.as_deref(), Action::DeleteBrand { key: &key }).await
        }
    }
}
