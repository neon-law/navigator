//! `navigator project reference add` and `navigator project adverse add` —
//! a matter's write paths into the Conflict-Check Graph.
//!
//! A reference names a counterparty Person or Entity the matter verified
//! without granting them any standing: it goes through `POST /app/api/seed`
//! as a one-record `project_reference` document, the same door a Project
//! repository's `seeds/ProjectReference.yaml` reconciles through. Adversity
//! is then asserted against a referenced party through
//! `POST /app/api/projects/{id}/relationships/adverse`; `adverse add` given
//! what a reference needs records the `adverse_party` reference first.

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};

use crate::{
    projects::{manifest, surfaces},
    remote,
};

/// The party a verb names: exactly one of a Person by email or an Entity by
/// name, as the seed documents spell them.
pub struct PartyArgs {
    pub person_email: Option<String>,
    pub person_name: Option<String>,
    pub entity_name: Option<String>,
    pub entity_type: Option<String>,
    pub jurisdiction: Option<String>,
}

fn project_code(project: Option<&str>) -> Result<String> {
    let local = manifest::read(Path::new("."));
    project
        .map(str::to_string)
        .or_else(|| local.as_ref().and_then(|m| m.project.clone()))
        .ok_or_else(|| anyhow!("pass --project or run from a Project checkout"))
}

pub(super) fn host_from_manifest(host: Option<&str>) -> Option<String> {
    host.map(str::to_string)
        .or_else(|| manifest::read(Path::new(".")).and_then(|m| m.host))
}

/// `navigator project reference add --reason <reason> (--person-email <email>
/// --person-name <name> | --entity-name <name> --entity-type <type>
/// --jurisdiction <name>)`.
pub async fn add_reference(
    host: Option<&str>,
    project: Option<&str>,
    reason: &str,
    party: PartyArgs,
) -> ExitCode {
    let result: Result<()> = async {
        let code = project_code(project)?;
        let host = host_from_manifest(host);
        let record = reference_record(&code, reason, &party)?;
        let session = remote::resolve(host.as_deref())?;
        let body = send_reference(&session, record).await?;
        println!("{body}");
        Ok(())
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator project reference add: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// A reference's natural key within the Project.
#[derive(clap::Args)]
#[command(group(clap::ArgGroup::new("reference_party").args(["person_id", "entity_id"]).required(true)))]
pub struct ReferenceSelection {
    /// Person id from project reference list.
    #[arg(long)]
    person_id: Option<uuid::Uuid>,
    /// Entity id from project reference list.
    #[arg(long)]
    entity_id: Option<uuid::Uuid>,
    /// Current reason from project reference list.
    #[arg(long)]
    reason: String,
    #[arg(long)]
    project: Option<String>,
    #[command(flatten)]
    host: crate::HostOpt,
}

#[derive(serde::Serialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum Change {
    Remove,
    Retype { new_reason: String },
    CorrectEntityType { entity_type: String },
}

pub async fn change(reference: ReferenceSelection, change: Change) -> ExitCode {
    let result = async {
        let (base, token, project_id) =
            coordinates(reference.host.host.as_deref(), reference.project.as_deref()).await?;
        let party = match (reference.person_id, reference.entity_id) {
            (Some(id), None) => serde_json::json!({ "kind": "person", "id": id }),
            (None, Some(id)) => serde_json::json!({ "kind": "entity", "id": id }),
            _ => anyhow::bail!("pass exactly one of --person-id or --entity-id"),
        };
        let response = reqwest::Client::new()
            .patch(format!("{base}/app/api/projects/{project_id}/references"))
            .timeout(Duration::from_secs(30))
            .bearer_auth(token)
            .json(&serde_json::json!({
                "party": party,
                "reason": reference.reason,
                "change": change,
            }))
            .send()
            .await
            .context("change Project reference")?;
        json_response(response).await
    }
    .await;
    print_result(result)
}

pub async fn list(host: Option<&str>, project: Option<&str>) -> ExitCode {
    let result = async {
        let (base, token, project_id) = coordinates(host, project).await?;
        let response = reqwest::Client::new()
            .get(format!("{base}/app/api/projects/{project_id}/references"))
            .timeout(Duration::from_secs(30))
            .bearer_auth(token)
            .send()
            .await
            .context("list Project references")?;
        json_response(response).await
    }
    .await;
    print_result(result)
}

pub async fn types(host: Option<&str>, jurisdiction: &str) -> ExitCode {
    #[derive(serde::Deserialize)]
    struct Name {
        name: String,
    }

    let result = async {
        let host = host_from_manifest(host);
        let (base, token) = remote::resolve(host.as_deref())?;
        let client = reqwest::Client::new();
        let jurisdictions = client
            .get(format!("{base}/app/api/jurisdictions"))
            .timeout(Duration::from_secs(30))
            .bearer_auth(&token)
            .send()
            .await?
            .error_for_status()?
            .json::<Vec<Name>>()
            .await?;
        let jurisdiction = jurisdictions
            .into_iter()
            .find(|item| item.name.eq_ignore_ascii_case(jurisdiction.trim()))
            .ok_or_else(|| anyhow!("unknown jurisdiction {jurisdiction:?}"))?;
        // Jurisdiction belongs to the Entity, so all catalog types are selectable.
        let response = client
            .get(format!("{base}/app/api/entity-types"))
            .timeout(Duration::from_secs(30))
            .bearer_auth(token)
            .send()
            .await
            .context("list Entity types")?;
        Ok(serde_json::json!({
            "jurisdiction": jurisdiction.name,
            "entity_types": json_response(response).await?,
        }))
    }
    .await;
    print_result(result)
}

pub(super) async fn coordinates(
    host: Option<&str>,
    project: Option<&str>,
) -> Result<(String, String, uuid::Uuid)> {
    let project = project_code(project)?;
    let host = host_from_manifest(host);
    let (base, token) = remote::resolve(host.as_deref())?;
    let project_id = surfaces::resolve_project_id(&base, &token, &project).await?;
    Ok((base, token, project_id))
}

async fn json_response(response: reqwest::Response) -> Result<serde_json::Value> {
    let status = response.status();
    if !status.is_success() {
        let document = response.json::<serde_json::Value>().await.ok();
        let message = document
            .as_ref()
            .and_then(|document| document["message"].as_str())
            .unwrap_or("Project reference request refused");
        anyhow::bail!("{message} (HTTP {status})");
    }
    response
        .json()
        .await
        .context("read Project reference response")
}

fn print_result(result: Result<serde_json::Value>) -> ExitCode {
    match result {
        Ok(body) => {
            println!("{body}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project reference: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Send one reference record through the seed door, which creates a new
/// Person or Entity from it and leaves an existing reference unchanged.
async fn send_reference(session: &(String, String), record: serde_json::Value) -> Result<String> {
    let yaml = serde_yaml::to_string(&serde_json::json!({
        "lookup_fields": ["project_id", "reason"],
        "records": [record],
    }))
    .context("encode project_reference seed")?;
    remote::send_seed_document(session, "project_reference", &yaml).await
}

/// One `project_reference` seed record, in the shape
/// `model::seed::SeedModel::ProjectReference` parses.
fn reference_record(code: &str, reason: &str, party: &PartyArgs) -> Result<serde_json::Value> {
    if !model::project_references::is_reason(reason) {
        return Err(anyhow!(
            "--reason must be one of {}",
            model::project_references::REASONS.join(", ")
        ));
    }
    let mut record = serde_json::json!({
        "reason": reason,
        "project": { "code": code },
    });
    match (&party.person_email, &party.entity_name) {
        (Some(email), None) => {
            let name = party
                .person_name
                .as_deref()
                .ok_or_else(|| anyhow!("--person-email needs --person-name"))?;
            record["person"] = serde_json::json!({ "email": email, "name": name });
        }
        (None, Some(name)) => {
            let entity_type = party
                .entity_type
                .as_deref()
                .ok_or_else(|| anyhow!("--entity-name needs --entity-type"))?;
            let jurisdiction = party
                .jurisdiction
                .as_deref()
                .ok_or_else(|| anyhow!("--entity-name needs --jurisdiction"))?;
            record["entity"] = serde_json::json!({
                "name": name,
                "entity_type": { "name": entity_type, "jurisdiction": { "name": jurisdiction } },
            });
        }
        _ => {
            return Err(anyhow!(
                "name exactly one party: --person-email or --entity-name"
            ));
        }
    }
    Ok(record)
}

/// `navigator project adverse add (--person-email <email> [--person-name
/// <name>] | --entity-name <name> [--entity-type <type> --jurisdiction
/// <name>]) [--subject entity|client_dri]`.
pub async fn add_adversity(
    host: Option<&str>,
    project: Option<&str>,
    party: PartyArgs,
    subject: &str,
) -> ExitCode {
    let result: Result<String> = async {
        let code = project_code(project)?;
        let host = host_from_manifest(host);
        let body = adversity_body(&party, subject)?;
        let reference = adverse_reference(&code, &party)?;
        let session = remote::resolve(host.as_deref())?;
        record_adversity(&session, &code, reference, &body).await
    }
    .await;
    match result {
        Ok(edge) => {
            println!("{edge}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project adverse add: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// The `adverse_party` reference to record first, when the verb names what
/// one needs — `--person-name`, or `--entity-type` and `--jurisdiction` —
/// since adversity is asserted only against a party the matter references.
fn adverse_reference(code: &str, party: &PartyArgs) -> Result<Option<serde_json::Value>> {
    if party.person_name.is_none() && party.entity_type.is_none() && party.jurisdiction.is_none() {
        return Ok(None);
    }
    reference_record(code, model::project_references::REASON_ADVERSE_PARTY, party).map(Some)
}

/// Reference the party when asked, creating it if new, then assert the
/// client's adversity to it.
async fn record_adversity(
    session: &(String, String),
    code: &str,
    reference: Option<serde_json::Value>,
    body: &serde_json::Value,
) -> Result<String> {
    if let Some(record) = reference {
        send_reference(session, record).await?;
    }
    let (base, token) = session;
    let id = surfaces::resolve_project_id(base, token, code).await?;
    let response = reqwest::Client::new()
        .post(format!(
            "{base}/app/api/projects/{id}/relationships/adverse"
        ))
        .timeout(Duration::from_secs(30))
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .context("record adversity")?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if status != reqwest::StatusCode::CREATED {
        return Err(anyhow!("adversity refused: {status}: {text}"));
    }
    Ok(text)
}

fn adversity_body(party: &PartyArgs, subject: &str) -> Result<serde_json::Value> {
    if !matches!(subject, "entity" | "client_dri") {
        return Err(anyhow!("--subject must be `entity` or `client_dri`"));
    }
    let mut body = serde_json::json!({ "subject": subject });
    match (&party.person_email, &party.entity_name) {
        (Some(email), None) => body["person_email"] = serde_json::json!(email),
        (None, Some(name)) => body["entity_name"] = serde_json::json!(name),
        _ => {
            return Err(anyhow!(
                "name exactly one party: --person-email or --entity-name"
            ));
        }
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::{
        add_adversity, add_reference, adverse_reference, adversity_body, change, list,
        record_adversity, reference_record, types, Change, PartyArgs, ReferenceSelection,
    };
    use std::process::ExitCode;
    use wiremock::matchers::{body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn entity() -> PartyArgs {
        PartyArgs {
            person_email: None,
            person_name: None,
            entity_name: Some("Widget Works LLC".into()),
            entity_type: Some("LLC".into()),
            jurisdiction: Some("Nevada".into()),
        }
    }

    #[test]
    fn a_reference_record_carries_the_project_and_exactly_one_party() {
        let record = reference_record("acme", "counterparty_entity", &entity()).unwrap();
        assert_eq!(record["project"]["code"], "acme");
        assert_eq!(
            record["entity"]["entity_type"]["jurisdiction"]["name"],
            "Nevada"
        );
        assert!(record.get("person").is_none());

        let both = PartyArgs {
            person_email: Some("a@example.com".into()),
            person_name: Some("A".into()),
            ..entity()
        };
        assert!(reference_record("acme", "signatory", &both).is_err());
        assert!(reference_record("acme", "co_counsel", &entity()).is_err());

        let official = PartyArgs {
            person_email: Some("auditor@example.com".into()),
            person_name: Some("Agency Auditor".into()),
            entity_name: None,
            entity_type: None,
            jurisdiction: None,
        };
        let record = reference_record("acme", "government_official", &official).unwrap();
        assert_eq!(record["reason"], "government_official");
        assert_eq!(record["person"]["email"], "auditor@example.com");
        assert!(record.get("entity").is_none());
    }

    #[test]
    fn an_adversity_body_names_the_party_by_natural_key() {
        let body = adversity_body(&entity(), "entity").unwrap();
        assert_eq!(body["entity_name"], "Widget Works LLC");
        assert_eq!(body["subject"], "entity");
        assert!(adversity_body(&entity(), "client").is_err());
    }

    #[tokio::test]
    async fn a_new_person_is_referenced_as_an_adverse_party_before_the_edge() {
        let server = MockServer::start().await;
        let project = uuid::Uuid::nil();
        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .and(body_partial_json(
                serde_json::json!({ "model": "project_reference" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_string("created 1"))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([{ "id": project, "code": "acme" }])),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project}/relationships/adverse"
            )))
            .and(body_partial_json(
                serde_json::json!({ "person_email": "counsel@example.com" }),
            ))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(serde_json::json!({"kind": "adverse_to"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let party = PartyArgs {
            person_email: Some("counsel@example.com".into()),
            person_name: Some("Synthetic Counsel".into()),
            entity_name: None,
            entity_type: None,
            jurisdiction: None,
        };
        let reference = adverse_reference("acme", &party).unwrap();
        let body = adversity_body(&party, "entity").unwrap();
        let session = (server.uri(), "token".to_string());
        let edge = record_adversity(&session, "acme", reference, &body)
            .await
            .unwrap();
        assert!(edge.contains("adverse_to"));
        let requests = server.received_requests().await.unwrap();
        let seed = requests
            .iter()
            .find(|request| request.url.path() == "/app/api/seed")
            .unwrap();
        let seed: serde_json::Value = serde_json::from_slice(&seed.body).unwrap();
        let yaml = seed["yaml"].as_str().unwrap();
        assert!(yaml.contains("reason: adverse_party"), "{yaml}");
        assert!(yaml.contains("name: Synthetic Counsel"), "{yaml}");

        // A party named by email alone is asserted against as it stands.
        let bare = PartyArgs {
            person_name: None,
            ..party
        };
        assert!(adverse_reference("acme", &bare).unwrap().is_none());
    }

    fn person(email: &str, name: Option<&str>) -> PartyArgs {
        PartyArgs {
            person_email: Some(email.into()),
            person_name: name.map(str::to_owned),
            entity_name: None,
            entity_type: None,
            jurisdiction: None,
        }
    }

    async fn matter(project: uuid::Uuid) -> (MockServer, crate::projects::test_login::Login) {
        crate::projects::test_login::site(serde_json::json!([{ "id": project, "code": "acme" }]))
            .await
    }

    #[test]
    fn an_incomplete_party_names_the_missing_flag() {
        let missing = |party: &PartyArgs| {
            reference_record("acme", "adverse_party", party)
                .unwrap_err()
                .to_string()
        };
        assert!(missing(&person("a@example.test", None)).contains("--person-name"));
        let mut untyped = entity();
        untyped.entity_type = None;
        assert!(missing(&untyped).contains("--entity-type"));
        let mut unplaced = entity();
        unplaced.jurisdiction = None;
        assert!(missing(&unplaced).contains("--jurisdiction"));
        let nobody = PartyArgs {
            entity_name: None,
            ..entity()
        };
        assert!(missing(&nobody).contains("exactly one party"));
        assert!(adversity_body(&nobody, "client_dri").is_err());
        assert_eq!(
            adversity_body(&person("a@example.test", None), "client_dri").unwrap()["person_email"],
            "a@example.test"
        );
    }

    #[tokio::test]
    async fn list_and_change_address_the_resolved_project() {
        let project = uuid::Uuid::new_v4();
        let (server, _login) = matter(project).await;
        let route = format!("/app/api/projects/{project}/references");
        Mock::given(method("GET"))
            .and(path(&route))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .expect(1)
            .mount(&server)
            .await;
        let person_id = uuid::Uuid::new_v4();
        Mock::given(method("PATCH"))
            .and(path(&route))
            .and(body_partial_json(serde_json::json!({
                "party": { "kind": "person", "id": person_id },
                "reason": "adverse_party",
                "change": { "operation": "retype", "new_reason": "counterparty_person" },
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok": 1})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(&route))
            .and(body_partial_json(serde_json::json!({
                "party": { "kind": "entity" },
                "change": { "operation": "remove" },
            })))
            .respond_with(
                ResponseTemplate::new(409)
                    .set_body_json(serde_json::json!({"message": "reference is in use"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let uri = server.uri();
        assert_eq!(list(Some(&uri), Some("acme")).await, ExitCode::SUCCESS);
        assert_eq!(list(Some(&uri), Some("other")).await, ExitCode::FAILURE);
        let selection = |person_id, entity_id| ReferenceSelection {
            person_id,
            entity_id,
            reason: "adverse_party".into(),
            project: Some("acme".into()),
            host: crate::HostOpt {
                host: Some(uri.clone()),
            },
        };
        let retype = Change::Retype {
            new_reason: "counterparty_person".into(),
        };
        assert_eq!(
            change(selection(Some(person_id), None), retype).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            change(selection(None, Some(uuid::Uuid::new_v4())), Change::Remove).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            change(selection(None, None), Change::Remove).await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn types_lists_the_catalog_for_a_known_jurisdiction_only() {
        let (server, _login) = matter(uuid::Uuid::new_v4()).await;
        Mock::given(method("GET"))
            .and(path("/app/api/jurisdictions"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!([{ "name": "Nevada" }])),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/entity-types"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!([{ "name": "LLC" }])),
            )
            .expect(1)
            .mount(&server)
            .await;
        let uri = server.uri();
        assert_eq!(types(Some(&uri), " nevada ").await, ExitCode::SUCCESS);
        assert_eq!(types(Some(&uri), "Atlantis").await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn add_reference_and_adversity_go_through_the_seed_and_edge_doors() {
        let project = uuid::Uuid::new_v4();
        let (server, _login) = matter(project).await;
        Mock::given(method("POST"))
            .and(path("/app/api/seed"))
            .respond_with(ResponseTemplate::new(200).set_body_string("created 1"))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{project}/relationships/adverse"
            )))
            .and(body_partial_json(
                serde_json::json!({ "entity_name": "Widget Works LLC" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_string("exists"))
            .expect(1)
            .mount(&server)
            .await;
        let uri = server.uri();
        assert_eq!(
            add_reference(Some(&uri), Some("acme"), "counterparty_entity", entity()).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            add_reference(Some(&uri), Some("acme"), "co_counsel", entity()).await,
            ExitCode::FAILURE
        );
        let named_only = PartyArgs {
            entity_type: None,
            jurisdiction: None,
            ..entity()
        };
        // The site answered 200, not 201 Created, so the edge is not confirmed.
        assert_eq!(
            add_adversity(Some(&uri), Some("acme"), named_only, "entity").await,
            ExitCode::FAILURE
        );
        assert_eq!(
            add_adversity(Some(&uri), Some("acme"), entity(), "nobody").await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn a_checkout_supplies_the_project_and_host_for_references() {
        use crate::projects::test_login::{answer, site};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_checkout_supplies_the_project_and_host_for_references"
        )) {
            return;
        }
        let id = uuid::Uuid::from_u128(1);
        let (server, _login) = site(serde_json::json!([{"id": id, "code": "acme"}])).await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let party = || PartyArgs {
            entity_type: None,
            jurisdiction: None,
            ..entity()
        };
        let assert_adverse = || add_adversity(None, None, party(), "entity");
        assert_eq!(assert_adverse().await, ExitCode::FAILURE);
        assert_eq!(list(None, None).await, ExitCode::FAILURE);

        let manifest = format!("host: {}\nproject: acme\n", server.uri());
        std::fs::write("navigator.yaml", manifest).unwrap();
        let route = format!("/app/api/projects/{id}/references");
        answer(&server, "GET", &route, 200, serde_json::json!([])).await;
        assert_eq!(list(None, None).await, ExitCode::SUCCESS);
        let route = format!("/app/api/projects/{id}/relationships/adverse");
        answer(&server, "POST", &route, 201, serde_json::json!({"id": id})).await;
        assert_eq!(assert_adverse().await, ExitCode::SUCCESS);
    }
}
