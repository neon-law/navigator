//! Cucumber runner for `features/client_email_plan.feature`.
//!
//! Drives `POST /app/api/mail/plan` end-to-end through the mounted
//! `server::neon_router` against PostgreSQL using only synthetic data.

#![allow(clippy::unused_async)]
#![allow(clippy::doc_markdown)]

use std::collections::{HashMap, HashSet};
use std::path::Path;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use cucumber::{given, then, when, World};
use http_body_util::BodyExt;
use portal::{SessionData, SessionStore};
use serde_json::json;
use store::application_store::ApplicationStore;
use store::documents::{visibility, DocumentIdentity, IngestArgs};
use store::firms::{FirmMembership, NewPersonFirmRole};
use store::mail_plan::{
    ClientEmailHoldReason, ClientEmailPlan, ClientEmailPlanRow, ClientEmailReadiness,
    DO_NOT_EMAIL_LABEL,
};
use store::participation::{add_participant, AddParticipantCommand, DriActor, DriRequest};
use store::persons::{NewPerson, Role};
use store::project_labels;
use store::projects::{ClosureReason, DriSide, NewProject, Transition};
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Default, World)]
#[world(init = Self::default)]
struct MailPlanWorld {
    app: Option<axum::Router>,
    lawyer_cookie: String,
    lawyer_csrf: String,
    client_cookie: String,
    client_csrf: String,
    prefix: String,
    expected_codes: Vec<String>,
    unreadable_code: String,
    unchecked_plan: Option<ClientEmailPlan>,
    first_plan: Option<ClientEmailPlan>,
    second_plan: Option<ClientEmailPlan>,
}

impl std::fmt::Debug for MailPlanWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MailPlanWorld")
            .field("prefix", &self.prefix)
            .finish_non_exhaustive()
    }
}

impl MailPlanWorld {
    fn code(&self, suffix: &str) -> String {
        format!("{}-{suffix}", self.prefix)
    }

    async fn post_plan(
        &self,
        cookie: &str,
        csrf: &str,
        body: serde_json::Value,
    ) -> (StatusCode, String) {
        self.post_plan_with_host(cookie, csrf, Some("www.neonlaw.com"), body)
            .await
    }

    async fn post_plan_with_host(
        &self,
        cookie: &str,
        csrf: &str,
        host: Option<&str>,
        body: serde_json::Value,
    ) -> (StatusCode, String) {
        let app = self.app.as_ref().expect("mounted app").clone();
        let mut builder = Request::builder()
            .method("POST")
            .uri("/app/api/mail/plan")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, cookie)
            .header("x-csrf-token", csrf);
        if let Some(host) = host {
            builder = builder.header(header::HOST, host);
        }
        let request = builder.body(Body::from(body.to_string())).expect("request");
        let response = app.oneshot(request).await.expect("response");
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }
}

fn session_cookie(person_id: Uuid, role: Role) -> (String, String) {
    let mut session = SessionData::fresh(person_id.to_string(), role);
    session.person_id = Some(person_id);
    let cookie = format!(
        "{}={}",
        portal::session::SESSION_COOKIE_NAME,
        SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session)
    );
    (cookie, session.csrf_token)
}

fn row_by_code<'a>(plan: &'a ClientEmailPlan, code: &str) -> &'a ClientEmailPlanRow {
    plan.rows
        .iter()
        .find(|row| row.project_code == code)
        .unwrap_or_else(|| panic!("expected row for {code}"))
}

#[given("a synthetic Firm with Projects covering ready status and every hold reason")]
#[allow(clippy::too_many_lines)]
async fn seed_synthetic_firm(world: &mut MailPlanWorld) {
    let pg = store::postgres::PostgresDb::application()
        .await
        .expect("admitted PostgreSQL fixture");
    let db = ApplicationStore::uninitialized();
    let storage = features::fs_storage("client_email_plan").await;
    let unique = Uuid::now_v7();
    let tag = &unique.simple().to_string()[..8];
    world.prefix = format!("syn-plan-{tag}");

    let jurisdiction = store::jurisdictions::create(
        &db,
        &store::jurisdictions::NewJurisdiction::new(
            format!("Synthetic Plan Jurisdiction {tag}"),
            format!("SP{tag}"),
            "state",
        ),
    )
    .await
    .expect("jurisdiction");
    let entity_type = store::entity_types::create(&db, &format!("Synthetic Plan Type {tag}"))
        .await
        .expect("entity type");
    let base_entity = store::entities::NewEntity {
        name: format!("Synthetic Plan Firm Entity {tag}"),
        entity_type_id: entity_type.id,
        jurisdiction_id: jurisdiction.id,
        phone: None,
        url: None,
        accounting_contact_id: None,
        firm_anchor_key: None,
    };
    let firm_entity = store::entities::create(&db, &base_entity)
        .await
        .expect("firm entity");
    let client_entity = store::entities::create(
        &db,
        &store::entities::NewEntity {
            name: format!("Synthetic Plan Client {tag}"),
            ..base_entity
        },
    )
    .await
    .expect("client entity");

    let admin = store::persons::create(
        &db,
        &NewPerson::with_role(
            "Synthetic Plan Admin",
            format!("admin-{tag}@neonlaw.com"),
            Role::Admin,
        ),
    )
    .await
    .expect("admin");

    let firm_id = match store::brands::find_by_key(&db, "neon")
        .await
        .expect("brand lookup")
    {
        Some(brand) if brand.firm_id.is_some() => brand.firm_id.expect("firm id"),
        existing => {
            let firm = store::firms::create(
                &db,
                &store::firms::NewFirm {
                    name: format!("Synthetic Plan Firm {tag}"),
                    status: "active".into(),
                    entity_id: firm_entity.id,
                    admin_dri_person_id: admin.id,
                },
            )
            .await
            .expect("firm");
            if existing.is_none() {
                store::brands::create(
                    &db,
                    Role::Admin,
                    Some(admin.id),
                    &store::brands::NewBrand {
                        name: "Neon Law".into(),
                        key: "neon".into(),
                        firm_id: Some(firm.id),
                        ..Default::default()
                    },
                )
                .await
                .expect("brand");
            }
            store::firms::attach_brand(&db, Role::Owner, None, firm.id, "neon")
                .await
                .expect("attach brand");
            firm.id
        }
    };

    let lawyer = store::persons::create(
        &db,
        &NewPerson::with_role(
            "Synthetic Plan Lawyer",
            format!("lawyer-{tag}@neonlaw.com"),
            Role::Lawyer,
        ),
    )
    .await
    .expect("lawyer");
    store::firms::add_membership(
        &db,
        &NewPersonFirmRole {
            person_id: lawyer.id,
            firm_id,
            membership: FirmMembership::Lawyer,
            is_dri: false,
        },
    )
    .await
    .expect("firm membership");

    let mut clients = HashMap::new();
    for (key, name, email) in [
        (
            "ready",
            "Synthetic ready client",
            format!("ada-{tag}@client.test"),
        ),
        (
            "placeholder",
            "Synthetic placeholder client",
            format!("pat-{tag}@example.com"),
        ),
        (
            "no-letter",
            "Synthetic unsigned client",
            format!("noel-{tag}@client.test"),
        ),
        (
            "multi",
            "Synthetic repeat client",
            format!("morgan-{tag}@client.test"),
        ),
        (
            "closed-pitch",
            "Synthetic pitch client",
            format!("casey-{tag}@client.test"),
        ),
        (
            "notation-letter",
            "Synthetic notation client",
            format!("notation-{tag}@client.test"),
        ),
        (
            "no-access",
            "Synthetic unadmitted client",
            format!("no-access-{tag}@client.test"),
        ),
        (
            "do-not-email",
            "Synthetic held client",
            format!("dana-{tag}@client.test"),
        ),
    ] {
        let person = store::persons::create(&db, &NewPerson::with_role(name, email, Role::Client))
            .await
            .expect("client");
        if key == "no-access" {
            store::persons::set_admitted(&db, person.id, false)
                .await
                .expect("withdraw admission");
        }
        clients.insert(key, person.id);
    }

    let specs = [
        ("ready", "open", false, Some("ready"), visibility::CLIENT),
        (
            "placeholder",
            "open",
            false,
            Some("placeholder"),
            visibility::CLIENT,
        ),
        ("no-dri", "open", false, None, visibility::CLIENT),
        (
            "no-letter",
            "open",
            false,
            Some("no-letter"),
            visibility::INTERNAL,
        ),
        (
            "no-access",
            "open",
            false,
            Some("no-access"),
            visibility::CLIENT,
        ),
        (
            "notation-letter",
            "open",
            false,
            Some("notation-letter"),
            visibility::INTERNAL,
        ),
        ("multi-a", "open", false, Some("multi"), visibility::CLIENT),
        ("multi-b", "open", false, Some("multi"), visibility::CLIENT),
        (
            "closed-pitch",
            "open",
            true,
            Some("closed-pitch"),
            visibility::CLIENT,
        ),
        (
            "do-not-email",
            "open",
            false,
            Some("do-not-email"),
            visibility::CLIENT,
        ),
    ];

    let actor = DriActor::System;
    let mut do_not_email_project = None;
    let mut notation_project = None;
    for (suffix, initial_status, close_pitch, client_key, letter_visibility) in specs {
        let code = world.code(suffix);
        world.expected_codes.push(code.clone());
        let project = store::projects::create(
            &db,
            &NewProject {
                code: code.clone(),
                name: format!("Synthetic {suffix}"),
                status: initial_status.into(),
                brand: "neon".into(),
                entity_id: client_entity.id,
                firm_id: Some(firm_id),
                ..Default::default()
            },
        )
        .await
        .expect("project");

        add_participant(
            &db,
            &AddParticipantCommand {
                project_id: project.id,
                person_id: lawyer.id,
                dri: DriRequest::Designate(DriSide::Lawyer),
                actor,
            },
        )
        .await
        .expect("lawyer participant");

        if let Some(key) = client_key {
            add_participant(
                &db,
                &AddParticipantCommand {
                    project_id: project.id,
                    person_id: clients[key],
                    dri: DriRequest::Designate(DriSide::Client),
                    actor,
                },
            )
            .await
            .expect("client participant");
        }

        let pdf_bytes = format!("%PDF-1.4\n% synthetic {code}\n%%EOF\n");
        let slug = "2026.12.01_engagement-letter_signed.pdf";
        store::assets::file_revision(
            &db,
            &storage,
            &IngestArgs {
                project_id: project.id,
                source: "upload",
                filename: slug,
                kind: "onboarding",
                content_type: "application/pdf",
                description: None,
                visibility: letter_visibility,
                secondary_storage_key: None,
            },
            &DocumentIdentity {
                slug: Some(slug),
                published_at: Some("2026-12-01T00:00:00Z"),
                ..Default::default()
            },
            pdf_bytes.as_bytes(),
        )
        .await
        .expect("signed letter revision");

        if close_pitch {
            let offboard_slug = "2026.12.01_pitch-offboarding.pdf";
            store::assets::file_revision(
                &db,
                &storage,
                &IngestArgs {
                    project_id: project.id,
                    source: "upload",
                    filename: offboard_slug,
                    kind: "offboarding",
                    content_type: "application/pdf",
                    description: None,
                    visibility: visibility::INTERNAL,
                    secondary_storage_key: None,
                },
                &DocumentIdentity {
                    slug: Some(offboard_slug),
                    published_at: Some("2026-12-01T00:00:00Z"),
                    ..Default::default()
                },
                pdf_bytes.as_bytes(),
            )
            .await
            .expect("offboarding revision");
            store::projects::transition_project_with_reason(
                &db,
                project.id,
                Transition::Close,
                Some(ClosureReason::PitchDeclined),
                None,
            )
            .await
            .expect("close pitch");
        }

        if suffix == "notation-letter" {
            store::test_support::seed_signed_onboarding(&db, project.id, clients[suffix]).await;
            notation_project = Some(project.id);
        }
        if suffix == "do-not-email" {
            do_not_email_project = Some(project.id);
        }
    }

    project_labels::create(
        &pg,
        firm_id,
        DO_NOT_EMAIL_LABEL,
        "Do Not Email",
        "Lawyer safety or dispute hold",
    )
    .await
    .expect("label");
    project_labels::set_assigned(
        &pg,
        firm_id,
        do_not_email_project.expect("do-not-email project"),
        &[DO_NOT_EMAIL_LABEL.to_owned()],
        true,
    )
    .await
    .expect("assign label");

    let unreadable_code = world.code("unreadable");
    world.unreadable_code.clone_from(&unreadable_code);
    store::projects::create(
        &db,
        &NewProject {
            code: unreadable_code,
            name: "Synthetic Unreadable".into(),
            status: "open".into(),
            brand: "neon".into(),
            entity_id: client_entity.id,
            firm_id: Some(firm_id),
            ..Default::default()
        },
    )
    .await
    .expect("unreadable project");

    let (lawyer_cookie, lawyer_csrf) = session_cookie(lawyer.id, Role::Lawyer);
    let (client_cookie, client_csrf) = session_cookie(clients["ready"], Role::Client);
    world.lawyer_cookie = lawyer_cookie;
    world.lawyer_csrf = lawyer_csrf;
    world.client_cookie = client_cookie;
    world.client_csrf = client_csrf;
    let notations = store::notations::current_by_projects(
        &db,
        &[notation_project.expect("notation-letter project")],
    )
    .await
    .expect("signed Notation");
    let mut state = portal::test_support::app_state(db).await;
    state
        .storage
        .put(
            &store::notations::signed_document_storage_key(notations[0].id),
            b"%PDF-1.4 synthetic",
            "application/pdf",
        )
        .await
        .expect("signed copy");
    state.policy = portal::policy::PolicyClient::embedded().expect("embedded policy compiles");
    world.app = Some(server::neon_router(
        state,
        Path::new(portal::DEFAULT_PUBLIC_DIR),
    ));
}

#[when(
    expr = "the lawyer requests the client email plan for template {string} without checking drafts"
)]
async fn request_unchecked_plan(world: &mut MailPlanWorld, template: String) {
    let (status, body) = world
        .post_plan(
            &world.lawyer_cookie,
            &world.lawyer_csrf,
            json!({ "template": template }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "unexpected response: {body}");
    world.unchecked_plan = Some(serde_json::from_str(&body).expect("unchecked plan json"));
}

#[then("the unchecked plan holds the otherwise-ready Project until drafts are checked")]
async fn check_unchecked_plan(world: &mut MailPlanWorld) {
    let plan = world.unchecked_plan.as_ref().expect("unchecked plan");
    let ready_row = row_by_code(plan, &world.code("ready"));
    assert_eq!(
        ready_row.readiness,
        ClientEmailReadiness::Held {
            reasons: vec![ClientEmailHoldReason::DraftsNotChecked],
        }
    );
    let do_not_email_row = row_by_code(plan, &world.code("do-not-email"));
    assert_eq!(
        do_not_email_row.readiness,
        ClientEmailReadiness::Held {
            reasons: vec![ClientEmailHoldReason::DoNotEmail],
        }
    );
}

#[when(expr = "the lawyer requests the checked client email plan for template {string}")]
async fn request_first_plan(world: &mut MailPlanWorld, template: String) {
    let (status, body) = world
        .post_plan(
            &world.lawyer_cookie,
            &world.lawyer_csrf,
            json!({ "template": template, "drafts_checked": true }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "unexpected response: {body}");
    let plan: ClientEmailPlan = serde_json::from_str(&body).expect("plan json");
    world.first_plan = Some(plan);
}

#[then("the plan lists every readable Project exactly once without sending mail")]
async fn check_exact_once(world: &mut MailPlanWorld) {
    let plan = world.first_plan.as_ref().expect("first plan");
    assert_eq!(plan.template, "client-update");
    let codes: Vec<&str> = plan
        .rows
        .iter()
        .map(|row| row.project_code.as_str())
        .collect();
    let unique: HashSet<&str> = codes.iter().copied().collect();
    assert_eq!(
        codes.len(),
        unique.len(),
        "duplicate Project rows: {codes:?}"
    );
    for expected in &world.expected_codes {
        assert!(
            unique.contains(expected.as_str()),
            "missing readable Project {expected} in {codes:?}"
        );
    }
    assert!(
        !unique.contains(world.unreadable_code.as_str()),
        "unreadable Project leaked into plan"
    );
}

#[then("the ready Project includes recipient, Brand CC, portal link, and verified facts")]
async fn check_ready_row(world: &mut MailPlanWorld) {
    let plan = world.first_plan.as_ref().expect("first plan");
    let code = world.code("ready");
    let row = row_by_code(plan, &code);
    assert_eq!(row.readiness, ClientEmailReadiness::Ready);
    assert!(row
        .recipient
        .as_ref()
        .is_some_and(|r| r.name == "Synthetic ready client" && r.email.ends_with("@client.test")));
    assert_eq!(row.brand_cc.as_deref(), Some("contact@neonlaw.com"));
    assert_eq!(
        row.portal_link.as_deref(),
        Some(format!("https://www.neonlaw.com/portal/projects/{code}").as_str())
    );
    let blocked = &row_by_code(plan, &world.code("no-access")).facts;
    assert!(!blocked.signed_letter_visible);
    assert!(blocked.signed_letter_name.is_none() && blocked.visible_documents.is_empty());
    let notation_row = row_by_code(plan, &world.code("notation-letter"));
    assert_eq!(notation_row.readiness, ClientEmailReadiness::Ready);
    assert!(notation_row.facts.signed_letter_visible);
    assert!(row.facts.signed_letter_visible);
    assert_eq!(
        row.facts.signed_letter_name.as_deref(),
        Some("2026.12.01_engagement-letter_signed.pdf")
    );
    assert_eq!(
        row.facts.visible_documents,
        vec!["2026.12.01_engagement-letter_signed.pdf"]
    );
}

#[then("each held Project reports its explicit hold reason")]
async fn check_hold_reasons(world: &mut MailPlanWorld) {
    let plan = world.first_plan.as_ref().expect("first plan");
    let expected = [
        (
            "placeholder",
            vec![ClientEmailHoldReason::PlaceholderOrMissingAddress],
        ),
        ("no-dri", vec![ClientEmailHoldReason::NoClientDri]),
        (
            "no-access",
            vec![
                ClientEmailHoldReason::ClientPageUnavailable,
                ClientEmailHoldReason::NoSignedLetterVisible,
            ],
        ),
        (
            "no-letter",
            vec![ClientEmailHoldReason::NoSignedLetterVisible],
        ),
        (
            "multi-a",
            vec![ClientEmailHoldReason::SeveralProjectsForClient],
        ),
        (
            "multi-b",
            vec![ClientEmailHoldReason::SeveralProjectsForClient],
        ),
        (
            "closed-pitch",
            vec![ClientEmailHoldReason::ClosedNeverEngaged],
        ),
        ("do-not-email", vec![ClientEmailHoldReason::DoNotEmail]),
    ];
    for (suffix, reasons) in expected {
        let row = row_by_code(plan, &world.code(suffix));
        assert_eq!(
            row.readiness,
            ClientEmailReadiness::Held { reasons },
            "unexpected readiness for {suffix}"
        );
    }
}

#[when("the lawyer runs the checked plan a second time after drafting the ready Project")]
async fn request_second_plan(world: &mut MailPlanWorld) {
    let ready_code = world.code("ready");
    let (status, body) = world
        .post_plan(
            &world.lawyer_cookie,
            &world.lawyer_csrf,
            json!({
                "template": "client-update",
                "drafts_checked": true,
                "existing_draft_projects": [ready_code],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "unexpected response: {body}");
    world.second_plan = Some(serde_json::from_str(&body).expect("second plan json"));
}

#[then("the drafted Project is held for an existing unsent draft")]
async fn check_second_plan(world: &mut MailPlanWorld) {
    let plan = world.second_plan.as_ref().expect("second plan");
    let row = row_by_code(plan, &world.code("ready"));
    assert_eq!(
        row.readiness,
        ClientEmailReadiness::Held {
            reasons: vec![ClientEmailHoldReason::ExistingUnsentDraft],
        }
    );
}

#[then(
    "a client session is refused, a blank template is rejected, and a missing Host holds for missing portal link"
)]
async fn check_auth_and_validation(world: &mut MailPlanWorld) {
    let (client_status, _) = world
        .post_plan(
            &world.client_cookie,
            &world.client_csrf,
            json!({ "template": "client-update", "drafts_checked": true }),
        )
        .await;
    assert_eq!(client_status, StatusCode::FORBIDDEN);

    let (blank_status, _) = world
        .post_plan(
            &world.lawyer_cookie,
            &world.lawyer_csrf,
            json!({ "template": "   ", "drafts_checked": true }),
        )
        .await;
    assert_eq!(blank_status, StatusCode::BAD_REQUEST);

    let (no_host_status, no_host_body) = world
        .post_plan_with_host(
            &world.lawyer_cookie,
            &world.lawyer_csrf,
            None,
            json!({ "template": "client-update", "drafts_checked": true }),
        )
        .await;
    assert_eq!(no_host_status, StatusCode::OK, "{no_host_body}");
    let no_host_plan: ClientEmailPlan = serde_json::from_str(&no_host_body).expect("no-host plan");
    let row = row_by_code(&no_host_plan, &world.code("ready"));
    assert_eq!(row.portal_link, None);
    assert_eq!(
        row.readiness,
        ClientEmailReadiness::Held {
            reasons: vec![ClientEmailHoldReason::MissingPortalLink],
        }
    );
}

#[tokio::main]
async fn main() {
    store::test_support::with_postgres(async {
        MailPlanWorld::cucumber()
            .fail_on_skipped()
            .run_and_exit("tests/features/client_email_plan.feature")
            .await;
    })
    .await;
}
