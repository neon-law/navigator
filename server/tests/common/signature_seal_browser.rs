//! Real-browser verification of the Signature Seal on private Notation and
//! Matter Pages. The browser only connects to its synthetic local router.

#[path = "signature_seal.rs"]
mod fixture;

use std::sync::Arc;
use std::time::Duration;

use fantoccini::{Client, Locator};
use fixture::{file_copy, CERTIFICATE, COMPLETED_AT, SIGNED_AT, SIGNED_PDF};
use serde_json::{json, Value};
use store::application_store::ApplicationStore;
use store::notations::{self, NewNotation};
use store::persons::{NewPerson, Role};
use store::postgres::PostgresDb;
use store::projects::Project;
use store::signatures::{
    self,
    seal::{self, SignerBinding, SignerPlan},
    SignatureProvider::DocuSign,
};
use tower_cookies::cookie::{Cookie, SameSite};
use uuid::Uuid;

const ONBOARDING: &str =
    include_str!("../../../templates/notations/neon_law/onboarding__letter.md");
const AGREEMENT: &str =
    include_str!("../../../templates/notations/neon_law/firm/engagement_scope_amendment.md");

struct SignedCopy {
    notation: Uuid,
    envelope: Uuid,
    digest: String,
    certificate_digest: String,
}

struct MatterFixture {
    db: ApplicationStore,
    pg: PostgresDb,
    storage: Arc<dyn cloud::StorageService>,
    project: Project,
    firm: Uuid,
    lawyer: Uuid,
    client: Uuid,
}

impl MatterFixture {
    async fn notation(&self, code: &str, draft: &str, state: &str) -> Uuid {
        let template = store::template_source::persist_contents(
            &self.db,
            &self.storage,
            self.project.id,
            code,
            draft.into(),
            "b".repeat(40),
        )
        .await
        .unwrap()
        .template;
        notations::create(
            &self.db,
            &NewNotation::new(template.id, self.client, self.project.id, state)
                .with_entity(self.project.entity_id),
        )
        .await
        .unwrap()
        .id
    }

    async fn executed(&self, code: &str, draft: &str, kind: &str) -> SignedCopy {
        let notation = self.notation(code, draft, "END").await;
        let account = Uuid::now_v7();
        let envelope = Uuid::now_v7();
        seal::save(
            self.storage.as_ref(),
            notation,
            envelope,
            &SignerPlan {
                account,
                signers: vec![
                    SignerBinding {
                        role: "client".into(),
                        mailbox: "provider-signer@example.test".into(),
                        bar_number: None,
                    },
                    SignerBinding {
                        role: "firm".into(),
                        mailbox: "lawyer-signer@example.test".into(),
                        bar_number: Some("NV 00001".into()),
                    },
                ],
            },
        )
        .await
        .unwrap();
        signatures::record_request(&self.db, notation, DocuSign, &envelope.to_string())
            .await
            .unwrap();
        let observed = serde_json::from_value(json!({
            "envelopeId": envelope,
            "status": "completed",
            "completedDateTime": COMPLETED_AT,
            "signers": [
                {
                    "name": "Synthetic Provider Signer",
                    "email": "provider-signer@example.test",
                    "status": "completed",
                    "signedDateTime": SIGNED_AT,
                    "routingOrder": "2"
                },
                {
                    "name": "Synthetic Provider Counsel",
                    "email": "lawyer-signer@example.test",
                    "status": "completed",
                    "signedDateTime": "2026-12-10T12:45:00-08:00",
                    "routingOrder": "1"
                }
            ]
        }))
        .unwrap();
        store::project_envelopes::observe(
            &self.pg,
            self.firm,
            account,
            self.project.id,
            chrono::Utc::now(),
            &observed,
        )
        .await
        .unwrap();
        let signed = file_copy(
            &self.db,
            &self.storage,
            self.project.id,
            envelope,
            &notations::signed_document_storage_key(notation),
            kind,
            false,
        )
        .await;
        let certificate = file_copy(
            &self.db,
            &self.storage,
            self.project.id,
            envelope,
            &notations::certificate_of_completion_storage_key(notation),
            kind,
            true,
        )
        .await;
        assert!(
            signatures::stamp_signed(&self.db, DocuSign, &envelope.to_string(), COMPLETED_AT)
                .await
                .unwrap()
        );
        SignedCopy {
            notation,
            envelope,
            digest: signed.sha256_hex,
            certificate_digest: certificate.sha256_hex,
        }
    }
}

async fn session(browser: &Client, origin: &str, role: Role, person: Uuid) {
    browser.goto(origin).await.unwrap();
    let url = browser.current_url().await.unwrap();
    assert_eq!(url.origin(), url::Url::parse(origin).unwrap().origin());
    browser.delete_all_cookies().await.unwrap();
    let mut session = portal::SessionData::fresh("signature-seal-browser", role);
    session.person_id = Some(person);
    let token = portal::SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session);
    let mut cookie = Cookie::new(portal::session::SESSION_COOKIE_NAME, token);
    cookie.set_secure(true);
    cookie.set_domain(url.host_str().unwrap().to_string());
    cookie.set_path("/");
    cookie.set_same_site(SameSite::Lax);
    browser.add_cookie(cookie).await.unwrap();
}

async fn capture(figure: &fantoccini::elements::Element, name: &str) {
    if let Some(directory) = std::env::var_os("NAV_SIGNATURE_SEAL_SHOTS") {
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join(name), figure.screenshot().await.unwrap()).unwrap();
    }
}

async fn fetch_document(browser: &Client, path: &str) -> Value {
    assert!(path.starts_with('/') && !path.starts_with("//"));
    browser
        .execute_async(
            "const done = arguments[arguments.length - 1];
         fetch(arguments[0]).then(async response => done({
             status: response.status,
             mime: response.headers.get('content-type'),
             body: await response.text()
         }), error => done({error: String(error)}));",
            vec![json!(path)],
        )
        .await
        .unwrap()
}

async fn check_pdf_link(
    browser: &Client,
    figure: &fantoccini::elements::Element,
    page: &str,
    copy: &SignedCopy,
    certificate: bool,
) {
    let (document, digest, bytes) = if certificate {
        ("certificate", &copy.certificate_digest, CERTIFICATE)
    } else {
        ("signed", &copy.digest, SIGNED_PDF)
    };
    let href = figure
        .find(Locator::Css(&format!("a[href*='/{document}?']")))
        .await
        .unwrap()
        .attr("href")
        .await
        .unwrap()
        .unwrap();
    let page = url::Url::parse(page).unwrap();
    let link = page.join(&href).unwrap();
    assert_eq!(link.origin(), page.origin());
    assert!(link
        .path()
        .ends_with(&format!("/{}/documents/{document}", copy.notation)));
    assert_eq!(link.query(), Some(format!("sha256={digest}").as_str()));
    let pdf = fetch_document(
        browser,
        &format!("{}?{}", link.path(), link.query().unwrap()),
    )
    .await;
    assert_eq!(pdf["status"], 200, "{pdf}");
    assert_eq!(pdf["mime"], "application/pdf", "{pdf}");
    assert_eq!(pdf["body"], std::str::from_utf8(bytes).unwrap());
}

async fn check_page(
    browser: &Client,
    url: &str,
    selector: &str,
    copy: &SignedCopy,
    lawyer: bool,
    screenshot: Option<&str>,
) {
    browser.goto(url).await.unwrap();
    let figure = browser
        .wait()
        .at_most(Duration::from_secs(15))
        .for_element(Locator::Css(selector))
        .await
        .unwrap_or_else(|error| panic!("executed seal at {url}: {error}"));
    let text = figure.text().await.unwrap();
    assert!(
        text.contains("Synthetic Provider Signer — client"),
        "{text}"
    );
    assert!(
        text.contains("Synthetic Provider Counsel — firm, Bar No. NV 00001"),
        "{text}"
    );
    assert_eq!(text.contains("lawyer-signer@example.test"), lawyer);
    assert!(text.contains(&copy.envelope.to_string()), "{text}");
    assert!(text.contains(&copy.digest), "{text}");
    assert_eq!(
        figure
            .find_all(Locator::Css(".navigator-signature__seal"))
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        figure
            .find(Locator::Css("time"))
            .await
            .unwrap()
            .attr("datetime")
            .await
            .unwrap()
            .as_deref(),
        Some(SIGNED_AT)
    );
    check_pdf_link(browser, &figure, url, copy, false).await;
    if lawyer {
        check_pdf_link(browser, &figure, url, copy, true).await;
    } else {
        assert!(figure
            .find(Locator::Css("a[href*='/certificate']"))
            .await
            .is_err());
        let certificate_path = format!("/portal/notations/{}/documents/certificate", copy.notation);
        let response_status = browser
            .execute(
                "return fetch(arguments[0]).then(response => response.status);",
                vec![json!(certificate_path)],
            )
            .await;
        assert!(
            response_status.is_ok_and(|status| status.as_u64() == Some(404)),
            "a direct Client Certificate download must return HTTP 404"
        );
    }
    if let Some(name) = screenshot {
        browser
            .execute(
                "document.querySelector(arguments[0]).scrollIntoView({block:'center'});",
                vec![json!(selector)],
            )
            .await
            .unwrap();
        capture(&figure, name).await;
    }
}

async fn check_browser(browser: &Client, origin: &str, matter: &MatterFixture) {
    let onboarding = matter
        .executed("example__engagement", ONBOARDING, "onboarding")
        .await;
    let agreement = matter
        .executed("example__agreement", AGREEMENT, "agreement")
        .await;
    let refused = matter.notation("example__declined", AGREEMENT, "END").await;
    let refused_envelope = Uuid::now_v7().to_string();
    signatures::record_request(&matter.db, refused, DocuSign, &refused_envelope)
        .await
        .unwrap();
    assert!(
        signatures::stamp_declined(&matter.db, DocuSign, &refused_envelope)
            .await
            .unwrap()
    );

    browser.set_window_rect(0, 0, 1280, 900).await.unwrap();
    session(browser, origin, Role::Lawyer, matter.lawyer).await;
    let notation_path = format!("{origin}/app/lawyer/notations/{}", agreement.notation);
    check_page(
        browser,
        &format!("{notation_path}/run"),
        "#notation-run .navigator-signature[data-state=executed]",
        &agreement,
        true,
        Some("signature-seal-00.png"),
    )
    .await;
    check_page(
        browser,
        &format!("{notation_path}/review"),
        "#intake-review .navigator-signature[data-state=executed]",
        &agreement,
        true,
        None,
    )
    .await;

    session(browser, origin, Role::Client, matter.client).await;
    let portal = format!("{origin}/portal/projects/{}", matter.project.code);
    check_page(
        browser,
        &format!("{portal}/signing"),
        "[data-section=notation_document] .navigator-signature[data-state=executed]",
        &agreement,
        false,
        Some("signature-seal-01.png"),
    )
    .await;
    check_page(
        browser,
        &format!("{portal}/engagement"),
        "[data-section=engagement_letter] .navigator-signature[data-state=executed]",
        &onboarding,
        false,
        Some("signature-seal-02.png"),
    )
    .await;
    check_page(
        browser,
        &format!("{portal}/closing"),
        "[data-section=signature_tracker] .navigator-signature[data-state=executed]",
        &agreement,
        false,
        Some("signature-seal-03.png"),
    )
    .await;
    let declined = browser
        .find(Locator::Css(
            "[data-section=signature_tracker] .navigator-signature[data-state=declined]",
        ))
        .await
        .unwrap();
    assert!(declined
        .text()
        .await
        .unwrap()
        .contains("declined the envelope"));
    assert!(declined
        .find(Locator::Css(".navigator-signature__seal"))
        .await
        .is_err());
    capture(&declined, "signature-seal-05.png").await;
    check_dark_seal(
        origin,
        &format!("{portal}/closing"),
        matter.client,
        &agreement,
    )
    .await;
    check_print_seal(browser).await;
}

async fn check_print_seal(browser: &Client) {
    browser
        .issue_cmd(super::viewport::Cdp {
            command: "Emulation.setEmulatedMedia",
            params: json!({"media":"print"}),
        })
        .await
        .unwrap();
    let ring = browser
        .execute(
            "const mark = document.querySelector('.navigator-signature__seal');
         return [getComputedStyle(mark).borderTopStyle, mark.getClientRects().length > 0];",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(ring, json!(["double", true]));
}

async fn check_dark_seal(origin: &str, url: &str, person: Uuid, copy: &SignedCopy) {
    use features::webdriver::{new_client_in_scheme, ColorScheme};

    let browser = new_client_in_scheme(ColorScheme::Dark).await;
    session(&browser, origin, Role::Client, person).await;
    check_page(
        &browser,
        url,
        "[data-section=signature_tracker] .navigator-signature[data-state=executed]",
        copy,
        false,
        Some("signature-seal-04.png"),
    )
    .await;
    assert_eq!(
        browser
            .execute(
                "return matchMedia('(prefers-color-scheme: dark)').matches;",
                vec![]
            )
            .await
            .unwrap(),
        true
    );
    browser.close().await.unwrap();
}

async fn browser_fixture(pg: &PostgresDb) {
    let db = ApplicationStore::from(pg.clone());
    let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, "neon").await;
    let lawyer = store::persons::create(
        &db,
        &NewPerson::with_role(
            "Synthetic Firm lawyer",
            "seal-lawyer@example.test",
            Role::Lawyer,
        ),
    )
    .await
    .unwrap()
    .id;
    store::firms::ensure_membership(
        &db,
        &store::firms::NewPersonFirmRole {
            person_id: lawyer,
            firm_id: firm,
            membership: store::firms::FirmMembership::Lawyer,
            is_dri: false,
        },
    )
    .await
    .unwrap();
    let project =
        store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic signature review")
            .await;
    let client = store::persons::create(
        &db,
        &NewPerson::new("Synthetic client", "seal-client@example.test"),
    )
    .await
    .unwrap()
    .id;
    for (person, role) in [(lawyer, "lawyer"), (client, "client")] {
        store::projects::add_participation(&db, project.id, person, role)
            .await
            .unwrap();
    }
    let manifest = serde_yaml::from_str::<serde_yaml::Value>(
        r"
pages:
  - slug: signing
    kind: document_workbench
    title: Agreement signing
    draft: drafts/example__agreement.md
    lenses:
      lawyer: [document_body, notation_document, boundary_note, provenance_statement]
      client: [document_body, notation_document, boundary_note, provenance_statement]
  - slug: engagement
    kind: engagement_billing_records
    title: Engagement and billing
    lenses:
      lawyer: [engagement_letter, invoice, boundary_note, provenance_statement]
      client: [engagement_letter, invoice, boundary_note, provenance_statement]
  - slug: closing
    kind: closing_room
    title: Closing signatures
    lenses:
      lawyer: [closing_checklist, signature_tracker, boundary_note, provenance_statement]
      client: [closing_checklist, signature_tracker, boundary_note, provenance_statement]
",
    )
    .unwrap();
    let pages = rules::pages::entries(manifest.as_mapping().unwrap()).unwrap();
    store::matter_pages::replace_for_project(&db, project.id, &pages)
        .await
        .unwrap();

    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut state = portal::test_support::app_state(db.clone()).await;
    // The fixture matter wears Neon Law, so this port serves Neon Law.
    state.canonical_host = portal::CanonicalHost::new(None)
        .with_local_ports([(port, views::brand::BrandKey::Neon)].into_iter().collect());
    state.storage = Arc::new(cloud::FsStorage::new(directory.path()).await.unwrap());
    let fixture = MatterFixture {
        db,
        pg: pg.clone(),
        storage: state.storage.clone(),
        project,
        firm,
        lawyer,
        client,
    };
    let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
    let origin = format!("http://localhost:{port}");
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    if let Some(browser) = features::webdriver::new_client_for_fixture_or_skip(&origin).await {
        let cleanup = browser.clone();
        let outcome =
            tokio::spawn(async move { check_browser(&browser, &origin, &fixture).await }).await;
        cleanup.close().await.unwrap();
        server.abort();
        outcome.expect("private signature browser assertions");
        println!("signature seal browser verified");
    } else {
        server.abort();
    }
}

#[tokio::test]
async fn seal_reaches_the_notation_viewer_and_client_matter_pages_in_chrome() {
    const CHILD: &str = "NAV_TEST_SIGNATURE_SEAL_SUBPROCESS";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "signature_seal_browser::seal_reaches_the_notation_viewer_and_client_matter_pages_in_chrome",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("running 1 test"),
            "{stdout}\n{stderr}"
        );
        if std::env::var("NAV_REQUIRE_HARNESS").as_deref() == Ok("1") {
            assert!(
                stdout.contains("signature seal browser verified"),
                "{stdout}\n{stderr}"
            );
        }
        print!("{stdout}");
        eprint!("{stderr}");
        return;
    }
    store::test_support::with_required_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let database: String = sqlx::query_scalar("SELECT current_database()").fetch_one(pg.pool()).await.unwrap();
        // The mounted HTTP and SSR tasks need the same disposable database.
        for (key, value) in [
            ("NAVIGATOR_POSTGRES_HOST", "127.0.0.1".to_string()),
            ("NAVIGATOR_POSTGRES_PORT", store::test_support::postgres_test_port().to_string()),
            ("NAVIGATOR_POSTGRES_DATABASE", database),
            ("NAVIGATOR_POSTGRES_USER", "postgres".to_string()),
            ("NAVIGATOR_POSTGRES_PASSWORD", "synthetic".to_string()),
            ("NAVIGATOR_POSTGRES_SSLMODE", "disable".to_string()),
        ] {
            std::env::set_var(key, value);
        }
        std::env::remove_var("NAVIGATOR_POSTGRES_ROOT_CERT");
        let fixture_pg = pg.clone();
        let outcome = tokio::spawn(async move { browser_fixture(&fixture_pg).await }).await;
        sqlx::query("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname=current_database() AND pid<>pg_backend_pid()")
            .execute(pg.pool()).await.unwrap();
        outcome.expect("synthetic signature browser fixture");
    }).await;
}
