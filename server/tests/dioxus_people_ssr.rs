//! #355 Tranche 1 / #641 — the Dioxus people directory: database-backed SSR and
//! the JSON:API `?sort=` URL contract.
//!
//! `webapp::people::AdminPeople`'s server function reads the request query and
//! the `store::Db` handle injected through the render context, queries the
//! shared directory, and `use_server_future` server-side renders the sorted rows
//! into the HTML — readable before hydration, sort headers as real anchors.
//!
//! ENG-304 deleted the `/app/lawyer/people` mirror, so `/app/admin/people` is the one
//! browser surface this covers, and its gate is `require_admin`.

use std::any::Any;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::get;
use axum::Router;
use dioxus_server::{render_handler, FullstackState, ServeConfig};
use http_body_util::BodyExt;
use store::persons::Role;
use tower::ServiceExt;

/// A minimal, CDN-free bundle `index.html` with the `main` mount point.
const INDEX_HTML: &str = "<!DOCTYPE html>\n\
<html lang=\"en\"><head><meta charset=\"UTF-8\" />\
<title>Neon Law Navigator</title></head>\
<body><div id=\"main\"></div></body></html>\n";

/// Insert a person with a given display name and email.
async fn insert_person(
    application_store: &store::application_store::ApplicationStore,
    name: &str,
    email: &str,
) {
    store::persons::create(
        application_store,
        &store::persons::NewPerson::new(name.to_string(), email.to_string()),
    )
    .await
    .expect("insert person");
}

/// Insert a person with an explicit role, for asserting the directory renders
/// the user-facing role label rather than the internal `Role::as_str()` token.
async fn insert_person_with_role(
    application_store: &store::application_store::ApplicationStore,
    name: &str,
    email: &str,
    role: Role,
) {
    store::persons::create(
        application_store,
        &store::persons::NewPerson::with_role(name.to_string(), email.to_string(), role),
    )
    .await
    .expect("insert person");
}

/// Render `AdminPeople` at `uri` against `db` with `role` injected as the viewer
/// tier (mirroring `portal::dioxus_app::inject_viewer_role`, which the real route
/// runs behind its auth + embedded policy gate), returning the SSR HTML body. Owns the
/// process-global `DIOXUS_PUBLIC_PATH` (safe under nextest's process-per-test
/// isolation).
async fn render_people_as(
    application_store: &store::application_store::ApplicationStore,
    uri: &str,
    role: webapp::people::ViewerRole,
) -> (StatusCode, String) {
    render_directory_page(
        application_store,
        "/app/admin/people",
        uri,
        webapp::people::AdminPeople,
        role,
        None,
    )
    .await
}

async fn render_directory_page(
    application_store: &store::application_store::ApplicationStore,
    route: &str,
    uri: &str,
    component: fn() -> dioxus::prelude::Element,
    role: webapp::people::ViewerRole,
    person: Option<uuid::Uuid>,
) -> (StatusCode, String) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("index.html"), INDEX_HTML).expect("write index.html");
    std::env::set_var("DIOXUS_PUBLIC_PATH", dir.path());
    let provider_surreal = application_store.clone();
    let cfg = ServeConfig::new().context_providers(Arc::new(vec![
        // The people surfaces read `persons` from the other engine
        // (#1093; ENG-19); a server fn only reaches what this list
        // provides, so omitting it is a 500 at render time.
        Box::new(move || Box::new(provider_surreal.clone()) as Box<dyn Any>)
            as Box<dyn Fn() -> Box<dyn Any> + Send + Sync>,
    ]));

    let pg = store::postgres::PostgresDb::application()
        .await
        .expect("fixture pool");
    let router: Router = Router::<FullstackState>::new()
        .route(route, get(render_handler))
        .with_state(FullstackState::new(cfg, component))
        .layer(axum::Extension(role))
        .layer(axum::Extension(webapp::portal_project_list::PersonId(
            person.map(|id| id.to_string()),
        )))
        .layer(axum::Extension(webapp::personal_chart::BirthDetailsPerson(
            person,
        )))
        .layer(axum::Extension(webapp::csrf::CsrfToken(
            "synthetic-token".into(),
        )))
        .layer(axum::Extension(pg));

    let response = router
        .oneshot(
            Request::builder()
                .uri(uri)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("router response");
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    std::env::remove_var("DIOXUS_PUBLIC_PATH");
    (
        status,
        String::from_utf8(body.to_vec()).expect("utf-8 body"),
    )
}

#[tokio::test]
async fn admin_people_component_ssrs_directory_from_the_database() {
    store::test_support::with_required_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        store::test_support::dri_person(&application_store).await;

        let (status, html) = render_people_as(
            &application_store,
            "/app/admin/people",
            webapp::people::ViewerRole::Owner,
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert!(
            html.contains("DRI Fixture"),
            "SSR HTML must carry the database-backed person directory before hydration; got: {html}",
        );
    })
    .await;
}

#[tokio::test]
async fn admin_people_renders_role_display_labels_not_raw_tokens() {
    store::test_support::with_required_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        insert_person_with_role(
            &application_store,
            "Cleo Clerk",
            "cleo@test.invalid",
            Role::Clerk,
        )
        .await;

        let (status, html) = render_people_as(
            &application_store,
            "/app/admin/people",
            webapp::people::ViewerRole::Owner,
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // The role column must show the user-facing label from the contract,
        // not the internal `Role::as_str()` token (`clerk`).
        assert!(
            html.contains("Clerk (non-lawyer)"),
            "role column must render the display label, not the raw token; got: {html}",
        );
        assert!(
            !html.contains(">clerk<"),
            "the internal lowercase role token must not reach the UI; got: {html}",
        );
    })
    .await;
}

#[tokio::test]
async fn admin_people_honors_jsonapi_sort_descending_by_name() {
    store::test_support::with_required_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        insert_person(&application_store, "Aaa Person", "aaa@test.invalid").await;
        insert_person(&application_store, "Zzz Person", "zzz@test.invalid").await;

        let (status, html) = render_people_as(
            &application_store,
            "/app/admin/people?sort=-name",
            webapp::people::ViewerRole::Owner,
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let zzz = html.find("Zzz Person").expect("Zzz row rendered");
        let aaa = html.find("Aaa Person").expect("Aaa row rendered");
        assert!(
            zzz < aaa,
            "?sort=-name must render descending (Zzz before Aaa); got: {html}",
        );
        // The sort headers are real anchors carrying the toggled ?sort= value.
        assert!(
            html.contains("/app/admin/people?sort=name")
                || html.contains("/app/admin/people?sort=-name"),
            "sort header must be an anchor with a ?sort= toggle; got: {html}",
        );
    })
    .await;
}

#[tokio::test]
async fn admin_people_searches_names_and_emails_before_paginating() {
    store::test_support::with_required_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        insert_person(
            &application_store,
            "directory-quartz-fixture-01",
            "first@test.invalid",
        )
        .await;
        insert_person(
            &application_store,
            "directory-sample-fixture-02",
            "quartz@test.invalid",
        )
        .await;
        insert_person(
            &application_store,
            "directory-unmatched-fixture-03",
            "other@test.invalid",
        )
        .await;

        let (status, first) = render_people_as(
            &application_store,
            "/app/admin/people?filter%5Bsearch%5D=QUARTZ&page%5Bsize%5D=1",
            webapp::people::ViewerRole::Owner,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(first.contains(r#"name="filter[search]""#));
        assert!(first.contains(r#"value="QUARTZ""#));
        assert!(first.contains("directory-quartz-fixture-01"));
        assert!(!first.contains("directory-sample-fixture-02"));
        assert!(!first.contains("directory-unmatched-fixture-03"));
        let document = scraper::Html::parse_document(&first);
        let sort = scraper::Selector::parse("a.sort-name").unwrap();
        let href = document.select(&sort).next().unwrap().attr("href").unwrap();
        let link = url::Url::parse("http://localhost")
            .unwrap()
            .join(href)
            .unwrap();
        let query: std::collections::HashMap<_, _> = link.query_pairs().into_owned().collect();
        assert_eq!(
            query.get("filter[search]").map(String::as_str),
            Some("QUARTZ")
        );
        assert_eq!(query.get("sort").map(String::as_str), Some("-name"));

        let (status, second) = render_people_as(
            &application_store,
            "/app/admin/people?filter%5Bsearch%5D=QUARTZ&page%5Bsize%5D=1&page%5Boffset%5D=1",
            webapp::people::ViewerRole::Owner,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(second.contains("directory-sample-fixture-02"));
        assert!(!second.contains("directory-quartz-fixture-01"));
        assert!(!second.contains("directory-unmatched-fixture-03"));
    })
    .await;
}

/// An Admin with no `person_id` (and therefore no `person_firm_role`) sees
/// an empty directory rather than every person in the deployment.
#[tokio::test]
async fn admin_people_without_membership_renders_no_rows() {
    store::test_support::with_required_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        insert_person(&application_store, "Hidden Person", "hidden@test.invalid").await;

        let (status, html) = render_people_as(
            &application_store,
            "/app/admin/people",
            webapp::people::ViewerRole::Admin,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            !html.contains("Hidden Person"),
            "an unscoped Admin listing would leak every person; got: {html}",
        );
    })
    .await;
}

#[tokio::test]
async fn list_admin_people_refuses_a_non_admin_viewer() {
    store::test_support::with_required_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        insert_person(&application_store, "Secret Person", "secret@test.invalid").await;

        // A direct hit on the generated `#[server]` endpoint need not carry the
        // route's auth + embedded Rego policy gate, so the injected tier defaults to
        // the least-privileged `Client`. The server function must refuse it on its
        // own authority, so the directory never reaches a non-admin caller.
        //
        // `Lawyer` is the interesting tier here rather than `Client`: since ENG-304
        // deleted the `/app/lawyer/people` mirror, a lawyer has no browser surface onto
        // the directory at all, and `require_admin` is what makes that true.
        //
        // `require_admin` commits a real `403` rather than answering `200` with an
        // error body, so the refusal reads as a refusal to clients, caches, and
        // monitoring — not as a successful render.
        for (label, role) in [
            ("client", webapp::people::ViewerRole::Client),
            ("clerk", webapp::people::ViewerRole::Clerk),
            ("lawyer", webapp::people::ViewerRole::Lawyer),
        ] {
            let (status, html) =
                render_people_as(&application_store, "/app/admin/people", role).await;

            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "a {label} viewer must be refused with a real 403; got: {html}",
            );
            assert!(
                !html.contains("Secret Person"),
                "a {label} viewer must not see the admin-only directory; got: {html}",
            );
            assert!(
                html.contains("Failed to load people."),
                "the refused load must render the error state, not the directory; got: {html}",
            );
        }
    })
    .await;
}

#[tokio::test]
async fn self_service_profile_shows_only_the_signed_in_persons_settings() {
    use webapp::people::ViewerRole;
    store::test_support::with_required_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let db = store::application_store::ApplicationStore::from(pg.clone());
        store::test_support::seed_compiled_brands_postgres(&db).await;
        let client = store::persons::create(
            &db,
            &store::persons::NewPerson::with_role(
                "Synthetic Client",
                "client@example.test",
                Role::Client,
            ),
        )
        .await
        .unwrap()
        .id;
        let lawyer = store::persons::create(
            &db,
            &store::persons::NewPerson::with_role(
                "Synthetic Lawyer",
                "lawyer@example.test",
                Role::Lawyer,
            ),
        )
        .await
        .unwrap()
        .id;
        store::person_birth_details::save(
            &pg,
            client,
            &store::person_birth_details::BirthDetails {
                birth_date: "2000-02-29".parse().unwrap(),
                birth_time: "09:15".parse().unwrap(),
                city: "Sample City".into(),
                country: "US".into(),
            },
        )
        .await
        .unwrap();

        let (status, html) = render_directory_page(
            &db,
            "/portal/profile",
            "/portal/profile?birth_details=invalid&top_up=pending",
            webapp::profile::Profile,
            ViewerRole::Client,
            Some(client),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        for value in [
            "client@example.test",
            "Sample City",
            "2000-02-29",
            "/portal/profile/birth-details/remove",
            "Enter a birth date",
            "Your balance updates once Stripe confirms payment.",
        ] {
            assert!(html.contains(value), "missing {value} in {html}");
        }
        for value in [
            "/app/profile/ssh-keys",
            "/app/profile/mail-signature",
            "lawyer@example.test",
        ] {
            assert!(!html.contains(value), "unexpected {value}");
        }

        let (status, html) = render_directory_page(
            &db,
            "/app/profile",
            "/app/profile?birth_details=removed&calendar_invites=on",
            webapp::profile::Profile,
            ViewerRole::Lawyer,
            Some(lawyer),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("lawyer@example.test"));
        assert!(html.contains("Birth details removed."));
        assert!(html.contains("id=\"calendar-invites\""));
        for value in [
            "client@example.test",
            "Sample City",
            "2000-02-29",
            "/portal/profile/birth-details/remove",
        ] {
            assert!(!html.contains(value), "unexpected {value}");
        }

        let (status, html) = render_directory_page(
            &db,
            "/app/profile",
            "/app/profile",
            webapp::profile::Profile,
            ViewerRole::Lawyer,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Your session has no linked profile to show."));
    })
    .await;
}

#[tokio::test]
async fn contact_profile_links_shared_projects_and_hides_unshared_project_names() {
    use webapp::people::ViewerRole;
    store::test_support::with_required_postgres(async {
        let db = store::application_store::ApplicationStore::uninitialized();
        store::test_support::seed_compiled_brands_postgres(&db).await;
        let lawyer = store::persons::create(
            &db,
            &store::persons::NewPerson::with_role(
                "Synthetic Lawyer",
                "lawyer@example.test",
                Role::Lawyer,
            ),
        )
        .await
        .unwrap()
        .id;
        let outsider = store::persons::create(
            &db,
            &store::persons::NewPerson::with_role(
                "Synthetic Outsider",
                "outsider@example.test",
                Role::Lawyer,
            ),
        )
        .await
        .unwrap()
        .id;
        let contact = store::persons::create(
            &db,
            &store::persons::NewPerson::new("Synthetic Contact", "contact@example.test"),
        )
        .await
        .unwrap()
        .id;
        let visible = store::test_support::seed_project(&db, "Shared Synthetic Project").await;
        let hidden = store::test_support::seed_project(&db, "Unshared Synthetic Project").await;
        store::projects::add_participation(&db, visible.id, lawyer, "lawyer")
            .await
            .unwrap();
        for project in [&visible, &hidden] {
            store::projects::add_participation(&db, project.id, contact, "client")
                .await
                .unwrap();
        }
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        sqlx::query("UPDATE person SET profile_image_url = $2 WHERE id = $1")
            .bind(contact)
            .bind("https://images.example.test/contact.png")
            .execute(pg.pool())
            .await
            .unwrap();
        let url = format!("/app/contacts/{contact}");
        let (status, html) = render_directory_page(
            &db,
            "/app/contacts/{id}",
            &url,
            webapp::contact_profile::ContactProfile,
            ViewerRole::Lawyer,
            Some(lawyer),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("mailto:contact@example.test"));
        assert!(html.contains(&format!("{url}/avatar")));
        assert!(html.contains(&format!("/app/projects/{}", visible.code)));
        assert!(!html.contains(&hidden.code));
        assert!(!html.contains("Unshared Synthetic Project"));
        let (status, html) = render_directory_page(
            &db,
            "/app/contacts/{id}",
            &url,
            webapp::contact_profile::ContactProfile,
            ViewerRole::Lawyer,
            Some(outsider),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(html.contains("Contact unavailable"));
        assert!(!html.contains("contact@example.test"));
    })
    .await;
}

/// An Admin of the matter's Firm who is not on the matter reads the page of facts and participants, never the matter.
#[tokio::test]
async fn an_admin_who_is_not_on_the_matter_reads_the_unassigned_page() {
    store::test_support::with_native_application_fixture(|db, _| async move {
        let (firm, admin) =
            store::test_support::seed_firm_with_new_brand(&db, "unassigned-admin").await;
        let matter =
            store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic Matter").await;
        let (status, html) = render_directory_page(
            &db,
            "/app/projects/{code}",
            &format!("/app/projects/{}", matter.code),
            webapp::matter_surface::ProjectDetail,
            webapp::people::ViewerRole::Admin,
            Some(admin),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{html}");
        assert!(html.contains("admin-unassigned-project"), "{html}");
    })
    .await;
}

#[tokio::test]
async fn profile_offers_signals_on_the_brand_site_that_holds_it() {
    use webapp::people::ViewerRole;
    store::test_support::with_required_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let db = store::application_store::ApplicationStore::from(pg.clone());
        store::test_support::seed_compiled_brands_postgres(&db).await;
        for statement in [
            "INSERT INTO jurisdiction(name,code,jurisdiction_type) VALUES ('Synthetic State','NV','state') ON CONFLICT DO NOTHING",
            "INSERT INTO jurisdiction(name,code,jurisdiction_type) VALUES ('Synthetic Country','US','country') ON CONFLICT DO NOTHING",
            "INSERT INTO entity_type(name) VALUES ('Human') ON CONFLICT DO NOTHING",
        ] {
            sqlx::query(statement).execute(pg.pool()).await.unwrap();
        }
        let client = store::persons::create(
            &db,
            &store::persons::NewPerson::with_role(
                "Synthetic Client",
                "client@example.test",
                Role::Client,
            ),
        )
        .await
        .unwrap()
        .id;
        let profile = || {
            render_directory_page(
                &db,
                "/portal/profile",
                "/portal/profile",
                webapp::profile::Profile,
                ViewerRole::Client,
                Some(client),
            )
        };
        let (_, first) = profile().await;
        assert!(first.contains("Open Signals"), "{first}");
        assert!(first.contains(r#"action="/portal/profile/personal-project""#));

        // Nextest runs each test in its own process.
        std::env::set_var("NAV_BASE_URL", "https://www.vestaestateplanning.com");
        let firm = store::firms::firm_id_for_brand_key(&db, "daybridge")
            .await
            .unwrap()
            .unwrap();
        store::personal_projects::ensure_credit_project(&pg, client, firm, "daybridge")
            .await
            .unwrap();
        let (_, opened) = profile().await;
        let link = format!(
            r#"href="https://www.daybridgedivorce.com/portal/projects/{}""#,
            store::personal_projects::personal_code(client)
        );
        assert!(opened.contains(&link), "{opened}");
    })
    .await;
}
