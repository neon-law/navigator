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
async fn notations_search_and_kind_filter_render_in_the_http_response() {
    let app = public_app().await;
    let get = |path| {
        app.clone().oneshot(
            Request::builder()
                .uri(path)
                .header("host", "www.neonlaw.com")
                .body(Body::empty())
                .unwrap(),
        )
    };
    for (path, expected) in [
        ("/notations?q=CIV-SC-50&kind=filing", true),
        ("/notations?q=CIV-SC-50&kind=onboarding", false),
    ] {
        let response = get(path).await.unwrap();
        assert_eq!(response.status(), 200);
        let bytes = axum::body::to_bytes(response.into_body(), 600_000)
            .await
            .unwrap();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(html.contains(r#"action="/notations""#));
        assert!(html.contains(r#"value="CIV-SC-50""#));
        assert_eq!(
            html.contains(r#"href="/notations/ny-civ-sc50-statement-of-claim""#),
            expected
        );
        assert_eq!(html.contains("No matching templates."), !expected);
    }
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
    let host = "www.guiebshook.com";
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

    let neon_testimonials = get("www.neonlaw.com", "/testimonials").await.unwrap();
    assert_eq!(neon_testimonials.status(), 301);
    assert_eq!(
        neon_testimonials.headers()["location"],
        views::brand::GUIEB_SHOOK_TESTIMONIALS_URL
    );
    let neon_sitemap = neon::sitemap_for(&[], views::brand::BrandKey::Neon);
    assert!(!neon_sitemap.contains("/testimonials"));
}

#[tokio::test]
async fn design_gallery_lists_all_four_brand_cards_on_the_firm_host() {
    use views::brand::{BrandKey, DEFAULT_BRANDING};

    let app = public_app().await;
    let response = app
        .oneshot(
            Request::builder()
                .uri("/design")
                .header("host", BrandKey::GuiebShook.canonical_host())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let html = std::str::from_utf8(&bytes).unwrap();
    let cards = html
        .split_once(r#"class="design-brands__grid""#)
        .and_then(|(_, rest)| rest.split_once("</section>"))
        .map(|(cards, _)| cards)
        .expect("brand gallery");
    for key in [
        BrandKey::Vesta,
        BrandKey::Daybridge,
        BrandKey::Neon,
        BrandKey::GuiebShook,
    ] {
        let brand = key.resolve_branding(&DEFAULT_BRANDING);
        assert!(cards.contains(brand.firm.logo_href), "{key:?}");
        assert!(cards.contains(&key.public_home_href()), "{key:?}");
    }
}

#[tokio::test]
async fn practice_pages_link_to_vesta_and_abhaya() {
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
    let firm = "www.guiebshook.com";
    for (path, destination) in [
        (
            "/practice/probate",
            "https://www.vestaestateplanning.com/probate",
        ),
        (
            "/practice/immigration",
            "https://www.abhayaimmigration.com/services#eligibility",
        ),
    ] {
        let response = get(firm, path).await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let bytes = axum::body::to_bytes(response.into_body(), 300_000)
            .await
            .unwrap();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(html.contains(destination), "{path} links to {destination}");
    }
    for path in [
        "/practice/estate-planning-trusts",
        "/practice/estate-planning-trusts.html",
    ] {
        let response = get(firm, path).await.unwrap();
        assert_eq!(response.status(), 308);
        assert_eq!(response.headers()["location"], "/practice/probate");
    }

    let vesta_host = "www.vestaestateplanning.com";
    let vesta = get(vesta_host, "/probate").await.unwrap();
    assert_eq!(vesta.status(), 200);
    let bytes = axum::body::to_bytes(vesta.into_body(), 300_000)
        .await
        .unwrap();
    let html = std::str::from_utf8(&bytes).unwrap();
    for href in [
        "/#estate-plan",
        "/probate#probate",
        "/probate#trust-administration",
    ] {
        assert!(
            html.contains(&format!(r#"href="{href}""#)),
            "missing Vesta practice link {href}"
        );
    }

    for (anchor, copy) in [
        ("probate", "creditor claims"),
        ("trust-administration", "successor trustee"),
    ] {
        let section = html
            .split_once(&format!(r#"id="{anchor}""#))
            .and_then(|(_, after)| after.split_once("</section>"))
            .expect("Vesta practice section")
            .0;
        assert!(
            section.contains(copy),
            "{anchor} is missing its service guidance"
        );
    }
    assert!(neon::sitemap_for(&[], views::brand::BrandKey::Vesta).contains("/probate"));
    assert_eq!(
        get("www.neonlaw.com", "/probate").await.unwrap().status(),
        404
    );
}

#[tokio::test]
async fn retired_services_redirects_to_the_brand_homepage() {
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
    for (host, destination) in [
        ("www.neonlaw.com", "/"),
        ("www.guiebshook.com", "/#practice"),
        ("www.abhayaimmigration.com", "/"),
        ("www.cinchcompliance.com", "/#included"),
    ] {
        let response = get(host, "/services").await.unwrap();
        assert_eq!(response.status(), 301, "{host}");
        assert_eq!(response.headers()["location"], destination);
    }
    let search = get("www.abhayaimmigration.com", "/services?q=employment")
        .await
        .unwrap();
    assert_eq!(search.status(), 301);
    assert_eq!(search.headers()["location"], "/?q=employment");
    let abhaya = get("www.abhayaimmigration.com", "/").await.unwrap();
    assert_eq!(abhaya.status(), 200);
    let bytes = axum::body::to_bytes(abhaya.into_body(), 600_000)
        .await
        .unwrap();
    let html = std::str::from_utf8(&bytes).unwrap();
    assert!(html.contains(r#"id="eligibility""#));
    assert!(
        html.contains(r#"id="ppp""#),
        "Abhaya services publish the PPP band"
    );
    assert!(
        !html.contains(r#"id="how""#),
        "the next-step band is retired"
    );
    for marker in ["$4,950", "$1,150", "$3,450", "Government filing fees"] {
        assert!(html.contains(marker), "Abhaya services missing {marker}");
    }

    let sitemap = neon::sitemap_for(&[], views::brand::BrandKey::Abhaya);
    let home = html.to_string();
    for (path, price, title) in [
        ("/h-1b-visa", "$3,450", "H-1B visa petitions"),
        ("/o-1-visa", "From $6,950", "O-1 visa petitions"),
        ("/tn-visa", "$2,450", "TN visas"),
        ("/e-1-visa", "$7,450", "E-1 treaty trader visas"),
        ("/eb-1-green-card", "$8,950", "EB-1 green card petitions"),
        ("/e-2-visa", "$6,950", "E-2 investor visas"),
        ("/e-3-visa", "$3,450", "E-3 visas for Australians,"),
        ("/j-1-visa", "$3,450", "J-1 exchange visitor visas"),
        ("/l-1-visa", "$6,950", "L-1 company transfer visas"),
        (
            "/p-1-visa",
            "$4,950",
            "P-1 visas for athletes and entertainers,",
        ),
        ("/r-1-visa", "$3,450", "R-1 religious worker visas"),
        ("/eb-2-niw", "$8,950", "EB-2 national interest waivers"),
        ("/eb-2-perm", "$7,950", "EB-2 sponsorship with PERM"),
        ("/eb-3-green-card", "$7,950", "EB-3 employer sponsorship"),
        ("/eb-5-green-card", "$29,950", "EB-5 investor petitions"),
        ("/gold-card", "quote", "Gold Card"),
        ("/marriage-green-card", "$4,950", "Marriage green cards"),
        ("/family-green-card", "$2,950", "Family petitions"),
        ("/k-1-visa", "$3,450", "K-1 fiancé visas"),
        ("/consular-processing", "$1,450", "Consular processing"),
        ("/rfe-response", "quote", "Request for Evidence"),
        ("/noid-response", "quote", "Notice of Intent to Deny"),
    ] {
        let response = get("www.abhayaimmigration.com", path).await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let bytes = axum::body::to_bytes(response.into_body(), 600_000)
            .await
            .unwrap();
        let page = std::str::from_utf8(&bytes).unwrap();
        for marker in [price, "Government fees", "cannot promise approval"] {
            assert!(page.contains(marker), "{path} missing {marker}");
        }
        assert!(
            page.contains(&format!("<title>Abhaya Immigration | {title} ")),
            "{path} keeps its written title"
        );
        assert!(home.contains(price), "the homepage repeats {price}");
        assert!(home.contains(&format!(r#"href="{path}""#)), "{path} link");
        assert!(sitemap.contains(path), "{path} in the sitemap");
        assert_eq!(
            get("www.neonlaw.com", path).await.unwrap().status(),
            404,
            "{path} belongs to Abhaya"
        );
    }
}

#[tokio::test]
async fn practice_homepages_offer_their_published_fee_schedules() {
    store::test_support::with_postgres(async {
        let db = store::postgres::PostgresDb::application().await.unwrap();
        let app = public_app_with_store(ApplicationStore::from(db.clone()))
            .await
            .layer(axum::Extension(db));
        assert_daybridge_home_and_testimonials(app.clone()).await;
        assert_vesta_one_page(app).await;
    })
    .await;
}

async fn assert_daybridge_home_and_testimonials(app: axum::Router) {
    let brand = &views::brand::DAYBRIDGE_BRANDING;
    let get = |path| {
        app.clone().oneshot(
            Request::builder()
                .uri(path)
                .header("host", brand.brand_key.canonical_host())
                .body(Body::empty())
                .unwrap(),
        )
    };

    for (path, destination) in [
        ("/services", "/#prices"),
        ("/pricing", "/#prices"),
        ("/ppp", "/#ppp"),
    ] {
        let response = get(path).await.unwrap();
        assert_eq!(response.status(), 301, "{path}");
        assert_eq!(response.headers()["location"], destination);
    }

    let response = get("/").await.unwrap();
    assert_eq!(response.status(), 200);
    let bytes = axum::body::to_bytes(response.into_body(), 500_000)
        .await
        .unwrap();
    let html = std::str::from_utf8(&bytes).unwrap();
    let hero = html
        .find("A brighter way through divorce.")
        .expect("home lead");
    let pricing = html.find(r#"id="prices""#).expect("fee schedule");
    let reduced_fees = html.find(r#"id="ppp""#).expect("income-based fees");
    assert!(hero < pricing && pricing < reduced_fees);
    assert!(!html.contains("<dialog"));
    for marker in [
        "/public/brand/daybridge/crossing.svg",
        r#"href="/#prices""#,
        r#"href="/#ppp""#,
        r#"href="/testimonials""#,
        r#"href="/auth/signup?return_to=/app/projects""#,
        r#"href="/contact""#,
        "Purchasing power parity (PPP)",
        "The best case is the one that never gets filed.",
    ] {
        assert!(html.contains(marker), "missing {marker}");
    }
    let operator = brand.firm.legal_entity.replace('&', "&#38;");
    assert!(html.contains(&format!("{} by {operator}", brand.firm.site_name)));
    assert!(html[pricing..reduced_fees].contains("$500"));
    assert!(html[pricing..reduced_fees].contains("$10,000"));
    assert!(
        !html.contains("data-lead-modal"),
        "contact is a page, not a dialog"
    );
    assert_eq!(html.matches(brand.consultation_url).count(), 2);
    assert!(!html.contains(r#"class="testimonial-grid""#));

    let response = get("/testimonials").await.unwrap();
    assert_eq!(response.status(), 200);
    let bytes = axum::body::to_bytes(response.into_body(), 500_000)
        .await
        .unwrap();
    let html = std::str::from_utf8(&bytes).unwrap();
    let invitation = html
        .split_once(r#"href="/portal/projects""#)
        .and_then(|(_, rest)| rest.split_once("</a>"))
        .map(|(link, _)| link)
        .expect("link to the client's matters");
    assert!(invitation.contains("Open your matter to share a testimonial."));
}

async fn assert_vesta_one_page(app: axum::Router) {
    let get = |path| {
        app.clone().oneshot(
            Request::builder()
                .uri(path)
                .header("host", views::brand::BrandKey::Vesta.canonical_host())
                .body(Body::empty())
                .unwrap(),
        )
    };
    for (path, destination) in [("/services", "/#prices"), ("/ppp", "/#ppp")] {
        let response = get(path).await.unwrap();
        assert_eq!(response.status(), 301, "{path}");
        assert_eq!(response.headers()["location"], destination);
    }
    let response = get("/").await.unwrap();
    assert_eq!(response.status(), 200);
    let bytes = axum::body::to_bytes(response.into_body(), 700_000)
        .await
        .unwrap();
    let html = std::str::from_utf8(&bytes).unwrap();
    let byline = html
        .find("Vesta Estate Planning by Guieb &#38; Shook P.C.")
        .expect("firm byline");
    let hero = html.find(r#"id="vesta-title""#).expect("home hero");
    assert!(byline < hero);
    assert!(!html.contains("Attorney responsible for this page"));
    assert!(html.contains(r#"id="estate-plan""#));
    let plan_title = html
        .split_once(r#"id="vesta-plan-title""#)
        .and_then(|(_, after)| after.split_once("</h2>"))
        .expect("estate planning section title")
        .0;
    assert!(plan_title.contains("Estate Planning"), "{plan_title}");
    let pricing = html.find(r#"id="prices""#).expect("fee schedule");
    let reduced_fees = html.find(r#"id="ppp""#).expect("income-based fees");
    assert!(hero < pricing && pricing < reduced_fees);
    for price in ["$950", "$50"] {
        assert!(
            html[pricing..reduced_fees].contains(price),
            "missing {price}"
        );
    }
    for retired in ["$1,111", "$300", "Nevada asset protection", "blockchain"] {
        assert!(!html.contains(retired), "retired offer {retired}");
    }
    assert!(html[reduced_fees..].contains("Purchasing power parity (PPP)"));
    for href in ["/testimonials", "/consultation"] {
        assert!(
            html.contains(&format!(r#"href="{href}""#)),
            "missing {href}"
        );
    }
    assert!(!html.contains("data-lead-modal") && !html.contains("<dialog"));
    assert_eq!(get("/contact").await.unwrap().status(), 200);
    let sitemap = neon::sitemap_for(&[], views::brand::BrandKey::Vesta);
    assert!(sitemap.contains("/testimonials"));
    assert!(!sitemap.contains("/services") && !sitemap.contains("/ppp"));
}

async fn body(response: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), 600_000)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn cinch_serves_its_one_page_only_on_its_own_host() {
    let app = public_app().await;
    let get = |host: &'static str, path: &'static str| {
        app.clone().oneshot(
            Request::builder()
                .uri(path)
                .header("host", host)
                .body(Body::empty())
                .unwrap(),
        )
    };
    let brand = &views::brand::CINCH_BRANDING;
    let host = brand.brand_key.canonical_host();
    let catalog = include_str!("../locales/en/cinch/home.yaml");
    let price = "$5,950";
    assert_eq!(
        catalog.matches("5,950").count(),
        1,
        "one catalog value holds the price"
    );

    let response = get(host, "/").await.unwrap();
    assert_eq!(response.status(), 200);
    let html = body(response).await;
    for expected in [
        "One project gets you ready for all four",
        "we strongly prefer Kubernetes",
        r#"id="cinch-home""#,
        "separate, independent CPA firm",
        &format!("Their fees vary and are not included in our {price}."),
        "fractional general counsel",
        "Kubernetes and approved vendors both feed ongoing compliance",
        r#"href="https://www.guiebshook.com/practice/corporate-governance""#,
        r#"role="status""#,
        r#"href="/public/css/cinch.css""#,
        &views::assets::asset_url("fonts/fira-sans/FiraSans-Regular.woff2"),
        &views::assets::asset_url("fonts/fira-sans/FiraSans-Bold.woff2"),
        "© 2026",
        "Attorney advertisement.",
        "Booking a call does not create an attorney-client relationship.",
    ] {
        assert!(html.contains(expected), "{expected}");
    }
    let after_fit_link = html
        .split_once(r##"href="#fit""##)
        .and_then(|(_, rest)| rest.split_once("</a>"))
        .expect("hero qualification link")
        .1;
    assert!(after_fit_link.starts_with(r#"<p class="cinch-hero__note">"#));
    let cpa_note = after_fit_link.split_once("</p>").expect("hero CPA note").0;
    assert!(cpa_note.contains("CPA services are billed separately."));
    let cloud_figure = html
        .split_once(r#"class="cinch-cloud""#)
        .and_then(|(_, rest)| rest.split_once("</figure>"))
        .expect("Cinch cloud illustration")
        .0;
    let (diagram, caption) = cloud_figure.split_once("</svg>").expect("cloud diagram");
    assert!(diagram.contains("Approved vendors"));
    for example in ["AWS SageMaker", "GCP Cloud Run", "Databricks", "and more"] {
        assert!(diagram.contains(example), "missing {example} in diagram");
        assert!(caption.contains(example), "missing {example} in caption");
    }
    assert_eq!(html.matches(r#"class="cinch-card""#).count(), 4);
    assert!(!html.contains(r#"id="testimonials""#));
    assert!(html.contains(r#"href="/testimonials""#));
    assert!(html.contains("ongoing retainer with Guieb &#38; Shook"));
    assert!(
        html.split('$').skip(1).all(|rest| {
            rest.starts_with("5,950") || !rest.starts_with(|c: char| c.is_ascii_digit())
        }),
        "the one-time fee is the only price the page publishes"
    );
    let footer = html.split("site-footer__brand").nth(1).unwrap();
    assert!(footer.starts_with(r#"" href="/" aria-label="Cinch Compliance home""#));
    for retired in ["Not in the", "/#extras", "/#questions", "is a service of"] {
        assert!(!html.contains(retired), "{retired}");
    }
    assert!(!html.contains("fonts.googleapis.com") && !html.contains("EB Garamond"));
    assert!(
        html.matches(&format!(r#"href="{}""#, brand.consultation_url))
            .count()
            >= 3,
        "the header, the fit check and the closing band each book a call"
    );

    for path in ["/contact", "/privacy", "/terms"] {
        let response = get(host, path).await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let html = body(response).await;
        assert!(html.contains("Guieb &#38; Shook P.C."), "{path}");
        assert!(html.contains("Attorney advertisement."), "{path}");
    }
    for other in [
        "www.neonlaw.com",
        "www.daybridgedivorce.com",
        "www.guiebshook.com",
    ] {
        let html = body(get(other, "/").await.unwrap()).await;
        assert!(!html.contains("Cinch Compliance"), "{other}");
        assert!(!html.contains("5,950"), "{other}");
    }
    assert_eq!(get(host, "/notations").await.unwrap().status(), 404);
}

#[tokio::test]
async fn signals_serves_its_priced_beta_page_on_its_own_host() {
    let app = public_app().await;
    let get = |host: &'static str, path: &'static str| {
        app.clone().oneshot(
            Request::builder()
                .uri(path)
                .header("host", host)
                .body(Body::empty())
                .unwrap(),
        )
    };
    let host = views::brand::SIGNALS_BRANDING.brand_key.canonical_host();

    let response = get(host, "/").await.unwrap();
    assert_eq!(response.status(), 200);
    let html = body(response).await;
    for expected in [
        "$50 a month",
        r#"action="/leads""#,
        r#"href="/public/css/signals.css""#,
        &views::assets::asset_url("fonts/public-sans/PublicSans-Regular.woff2"),
        "Attorney advertisement.",
    ] {
        assert!(html.contains(expected), "{expected}");
    }

    for path in ["/contact", "/privacy", "/terms"] {
        let response = get(host, path).await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        assert!(
            body(response).await.contains("Guieb &#38; Shook P.C."),
            "{path}"
        );
    }
    assert_eq!(get(host, "/notations").await.unwrap().status(), 404);
}
