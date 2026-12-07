//! The public redesign uses the same mounted router as the deployed brand.
use axum::{body::Body, http::Request};
use store::application_store::ApplicationStore;
use tower::ServiceExt;

async fn public_app() -> axum::Router {
    public_app_with_store(ApplicationStore::uninitialized()).await
}

async fn public_app_with_store(store: ApplicationStore) -> axum::Router {
    let state = portal::test_support::app_state(store).await;
    let dioxus = neon::public_dioxus_routers(&state);
    portal::bootstrap(
        state,
        std::path::Path::new(portal::DEFAULT_PUBLIC_DIR),
        neon::public_routes(),
        neon::PUBLIC_PATHS,
        dioxus,
    )
    .expect("public router")
}

#[tokio::test]
async fn the_new_site_publish_routes_and_navigator_entry_points_are_brand_scoped() {
    let app = public_app().await;
    let get = |host, path| {
        app.clone().oneshot(
            Request::builder()
                .uri(path)
                .header("host", host)
                .body(Body::empty())
                .unwrap(),
        )
    };
    let host = "staging.guiebshook.com";
    for (path, marker) in [
        ("/", "Modern tools."),
        ("/our-story", "Built in New York,"),
        ("/testimonials", "Client testimonials"),
        ("/practice/business-litigation", "Business Litigation"),
        ("/attorneys/nicholas-shook", "Nicholas Shook"),
        ("/legal/privacy-policy", "Information you send us"),
        ("/contact", "How can we help?"),
        ("/contact/sent", "Thank you for reaching out."),
    ] {
        let response = get(host, path).await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        if path == "/contact" {
            assert!(response.headers()["set-cookie"]
                .to_str()
                .unwrap()
                .contains("navigator_lead_csrf"));
        }
        let bytes = axum::body::to_bytes(response.into_body(), 300_000)
            .await
            .unwrap();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(html.contains(marker), "{path} is missing {marker}");
        let nav = html
            .split_once(r#"id="primary-nav""#)
            .and_then(|(_, rest)| rest.split_once("</nav>"))
            .map(|(nav, _)| nav)
            .expect("primary navigation");
        assert!(
            nav.contains(r#"href="/auth/login""#),
            "{path} keeps Sign in in the primary navigation row"
        );
        assert!(html.contains("guieb-shook-website.css"));
        assert!(html.contains(r#"href="/public/brand/guieb-shook/favicon.svg""#));
        assert!(!html.contains(r#".html""#), "{path} links a .html path");
        if path == "/" {
            assert!(html.contains(r#"class="nav-slide-dot is-active""#));
        }
        if path == "/contact/sent" {
            let booking = html
                .split_once(r#"href="/consultation""#)
                .and_then(|(_, rest)| rest.split_once("</a>"))
                .map(|(link, _)| link)
                .expect("thank-you page links to booking");
            assert!(booking.contains("Book a consultation"), "{booking}");
        }
        if path == "/contact" {
            assert!(!html.contains(r#"href="/consultation""#));
            assert!(html.contains(r#"action="/leads""#));
            assert!(html.contains(r#"name="concern""#));
            assert!(html.contains(r#"name="csrf_token""#));
            assert!(html.contains(r#"for="cf-email""#));
            assert!(html.contains(r#"name="email""#));
            assert!(html.contains(r#"autocomplete="email""#));
        }
    }
    let booking = get(host, "/consultation").await.unwrap();
    for domain in ["www.daybridgedivorce.com", "www.vestaestateplanning.com"] {
        let response = get(domain, "/ppp").await.unwrap();
        assert_eq!(response.status(), 200, "{domain}");
        let body = axum::body::to_bytes(response.into_body(), 300_000)
            .await
            .unwrap();
        let body = std::str::from_utf8(&body).unwrap();
        assert!(body.contains(" | PPP</title>"), "{domain}");
        assert!(body.contains("Purchasing power parity (PPP)"), "{domain}");
    }
    assert_eq!(get(host, "/ppp").await.unwrap().status(), 404);
    assert_eq!(booking.status(), 307);
    assert_eq!(
        booking.headers()["location"],
        views::brand::GUIEB_SHOOK_BRANDING.consultation_url
    );
    for (old, new) in [
        ("/our-story.html", "/our-story"),
        (
            "/practice/business-litigation.html",
            "/practice/business-litigation",
        ),
    ] {
        let response = get(host, old).await.unwrap();
        assert_eq!(response.status(), 308, "{old}");
        assert_eq!(response.headers()["location"], new, "{old}");
    }
    let neon = get("www.neonlaw.com", "/practice/business-litigation")
        .await
        .unwrap();
    assert_eq!(neon.status(), 404);
}

/// Probate is Guieb & Shook's own work: its page does not hand off to Vesta,
/// and Vesta's retired `/probate` lands on it.
#[tokio::test]
async fn probate_stays_with_guieb_shook_and_vesta_hands_off() {
    let app = public_app().await;
    let get = |host, path| {
        app.clone().oneshot(
            Request::builder()
                .uri(path)
                .header("host", host)
                .body(Body::empty())
                .unwrap(),
        )
    };
    let host = "staging.guiebshook.com";
    let probate = get(host, "/practice/probate").await.unwrap();
    assert_eq!(probate.status(), 200);
    let bytes = axum::body::to_bytes(probate.into_body(), 300_000)
        .await
        .unwrap();
    let main = std::str::from_utf8(&bytes)
        .unwrap()
        .split_once("<main")
        .and_then(|(_, rest)| rest.split_once("</main>"))
        .map(|(main, _)| main.to_owned())
        .expect("probate page main");
    assert!(!main.contains("vestaestateplanning.com"), "{main}");
    let vesta = get("www.vestaestateplanning.com", "/probate")
        .await
        .unwrap();
    assert_eq!(vesta.status(), 301);
    assert_eq!(
        vesta.headers()["location"],
        views::brand::GUIEB_SHOOK_PROBATE_URL
    );
    let neon = get("www.neonlaw.com", "/probate").await.unwrap();
    assert_eq!(neon.status(), 404);
}

#[tokio::test]
async fn practice_homepages_link_to_their_published_fee_schedules() {
    store::test_support::with_postgres(async {
        let db = store::postgres::PostgresDb::application().await.unwrap();
        let app = public_app_with_store(ApplicationStore::from(db.clone()))
            .await
            .layer(axum::Extension(db));
        assert_published_fee_schedules(app).await;
    })
    .await;
}

async fn assert_published_fee_schedules(app: axum::Router) {
    for (brand, hero, label, headline_prices, schedule_prices) in [
        (
            views::brand::BrandKey::Daybridge,
            "daybridge-title",
            "See full divorce pricing",
            &["$500", "$10,000"][..],
            ["$500", "$10,000"],
        ),
        (
            views::brand::BrandKey::Vesta,
            "vesta-title",
            "See full estate planning pricing",
            &["From $1,111"][..],
            ["$1,111", "$300"],
        ),
    ] {
        let get = |path| {
            app.clone().oneshot(
                Request::builder()
                    .uri(path)
                    .header("host", brand.canonical_host())
                    .body(Body::empty())
                    .unwrap(),
            )
        };

        let response = get("/").await.unwrap();
        assert_eq!(response.status(), 200, "{brand:?}");
        let bytes = axum::body::to_bytes(response.into_body(), 500_000)
            .await
            .unwrap();
        let html = std::str::from_utf8(&bytes).unwrap();
        let nav = html
            .split_once("site-header__links")
            .and_then(|(_, rest)| rest.split_once("</ul>"))
            .map(|(nav, _)| nav)
            .unwrap_or_else(|| panic!("{brand:?}: missing site navigation"));
        let hero = html
            .split_once(&format!(r#"aria-labelledby="{hero}""#))
            .and_then(|(_, rest)| rest.split_once("</section>"))
            .map(|(hero, _)| hero)
            .expect("home hero");
        assert!(hero.contains("2027 prices"), "{brand:?}: {hero}");
        for price in headline_prices {
            assert!(
                hero.contains(price),
                "{brand:?}: missing headline price {price}"
            );
        }
        for (section, label) in [(nav, "Pricing"), (hero, label)] {
            let link = section
                .split_once(r#"href="/services#prices""#)
                .and_then(|(_, rest)| rest.split_once("</a>"))
                .map(|(link, _)| link)
                .expect("fee schedule link");
            assert!(link.contains(label), "{brand:?}: {link}");
        }

        let response = get("/services").await.unwrap();
        assert_eq!(response.status(), 200, "{brand:?}");
        let bytes = axum::body::to_bytes(response.into_body(), 500_000)
            .await
            .unwrap();
        let html = std::str::from_utf8(&bytes).unwrap();
        let fees = html
            .split_once(r#"id="prices""#)
            .and_then(|(_, rest)| rest.split_once("</section>"))
            .map(|(fees, _)| fees)
            .expect("fee schedule anchor");
        for price in schedule_prices {
            assert!(fees.contains(price), "{brand:?}: missing {price}");
        }
    }
}
