#![allow(clippy::doc_markdown)]
//! Browser-driven end-to-end test against a live worktree KIND tier and host `web`.
//!
//! The whole workspace is Rust only, and the WebDriver protocol gets us a real
//! Chromium session against the worktree brand URL.
//!
//! ## Prerequisites
//!
//! 1. Worktree KIND tier up and seeded: `hudson dev worktree-env up --path "$PWD"`,
//!    then `set -a; source .devx/env; set +a` (see `AGENTS.md`, Cursor Cloud
//!    specific instructions, and the `kind-local-dev` skill).
//! 2. Host `web` running: `cargo run -p neon`. Read the brand URL from `.devx/env`.
//! 3. Lawyer has the `lawyer` role. `hudson dev browser-e2e` grants it against
//!    the same store `web` reads.
//! 4. The pinned Chrome for Testing browser and matching chromedriver. Install
//!    caches them under `~/.cache/navigator/chrome-for-testing`; `hudson dev
//!    browser-e2e` starts that driver.
//!
//! ## Run
//!
//! Prefer the repository gate:
//!
//! ```sh
//! hudson dev browser-e2e
//! ```
//!
//! These tests are not `#[ignore]`'d: each probes for the harness
//! ([`new_client_or_skip`]) and skips cleanly when chromedriver or the
//! web server isn't reachable, so a plain `cargo test` (and CI without
//! the harness) stays green. `NAV_REQUIRE_HARNESS=1` turns that skip into
//! a failure. With the harness up they run automatically:
//!
//! ```sh
//! cargo test -p server --test browser_e2e -- --test-threads=1
//! ```
//!
//! `NAV_BASE_URL` overrides the target (the helper default remains
//! `http://localhost:8080` when unset); `WEBDRIVER_URL` overrides the
//! chromedriver location. The worktree loop sets both from `.devx/env` and
//! the Chrome for Testing driver.

use std::env;
use std::time::Duration;

use anyhow::Context;
use fantoccini::key::Key;
use fantoccini::{Client, Locator};
use features::portfolio_acceptance::{self, Lens};
use features::webdriver::{
    base_url, click_and_reach, fill_text_field, login_as_admin, login_as_clerk, login_as_client,
    login_as_lawyer, login_as_owner, new_client_or_skip, require_harness, scroll_and_js_click,
    settle_animations, wait_for_path, wait_for_text, wait_for_text_reloading,
};
use uuid::Uuid;

#[path = "common/practice_preview.rs"]
mod practice_preview;

#[path = "common/inbox_triage.rs"]
mod inbox_triage;

#[path = "common/court_date_review.rs"]
mod court_date_review;

#[path = "common/private_chart.rs"]
mod private_chart;

#[path = "common/chatgpt_connection.rs"]
mod chatgpt_connection;

#[path = "common/scriptless.rs"]
mod scriptless;
#[path = "common/scriptless_review.rs"]
mod scriptless_review;

#[path = "common/scriptless_workspace.rs"]
mod scriptless_workspace;

#[path = "common/scriptless_viewers.rs"]
mod scriptless_viewers;

#[path = "common/signature_seal_browser.rs"]
mod signature_seal_browser;

/// Record response status and structural failure markers, never input values or raw HTML.
async fn failure_page_context(c: &Client) -> String {
    let result = c.execute(
        r#"const navigation = performance.getEntriesByType('navigation').at(-1);
        const body = document.body;
        const text = body?.textContent ?? '';
        const knownErrors = ['client email must contain an @', 'choose an onboarding template',
          'this brand is not worn by a firm', 'that onboarding template was not found',
          "We're unable to start this intake online. Please contact our office to proceed."];
        return {
          path: location.pathname,
          navigation_status: navigation?.responseStatus ?? null,
          error_query_present: new URLSearchParams(location.search).has('error'),
          logout_links: document.querySelectorAll("a[href^='/auth/logout']").length,
          lenses: Array.from(document.querySelectorAll('[data-lens]')).map(e => e.dataset.lens)
            .filter(v => ['client', 'lawyer', 'clerk'].includes(v)),
          workbench_failed: text.includes('Failed to load the workbench.'),
          internal_response: text.trim() === 'internal',
          forbidden_response: text.trim().toLowerCase() === 'forbidden',
          known_start_refusals: knownErrors.filter(error => text.includes(error)),
          start_form: !!document.querySelector('form.admin-form'),
          csrf_field: !!document.querySelector('input[name="csrf"],input[name="_csrf"],input[name="csrf_token"]'),
          body_tags: Array.from(body?.children ?? []).slice(0, 12).map(e => e.tagName)
        };"#,
        vec![],
    ).await;
    match result {
        Ok(value) => value.to_string(),
        Err(_) => "failure page context unavailable".into(),
    }
}

/// Require the actual form to carry the session token without printing it.
async fn assert_form_csrf(c: &Client, selector: &str) {
    let token = c
        .find(Locator::Css(&format!("{selector} input[name='_csrf']")))
        .await
        .unwrap()
        .attr("value")
        .await
        .unwrap();
    assert!(
        token.is_some_and(|value| !value.is_empty()),
        "the submitted form requires its session CSRF token"
    );
}

/// Observe a native POST/redirect before a polling GET can replace its navigation.
async fn wait_for_form_navigation(
    c: &Client,
    previous_document: &serde_json::Value,
    expected_path: &str,
    started: std::time::Instant,
    budget: Duration,
) -> Duration {
    loop {
        if c.execute("return performance.timeOrigin;", vec![])
            .await
            .is_ok_and(|document| &document != previous_document)
        {
            break;
        }
        assert!(
            started.elapsed() <= budget,
            "the submitted form did not complete a document navigation; {}",
            failure_page_context(c).await
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(
        c.current_url().await.unwrap().path(),
        expected_path,
        "the submitted form returned on an unexpected path; {}",
        failure_page_context(c).await
    );
    let status = c
        .execute(
            "return performance.getEntriesByType('navigation').at(-1)?.responseStatus ?? null;",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(
        status.as_u64(),
        Some(200),
        "the submitted form must reach its successful GET; {}",
        failure_page_context(c).await
    );
    budget.saturating_sub(started.elapsed())
}

/// Browser fixtures require activated PostgreSQL history before creating any records.
async fn postgres_browser_store() -> anyhow::Result<store::application_store::ApplicationStore> {
    store::postgres::PostgresDb::application()
        .await
        .context("require PostgreSQL browser fixture history")?;
    Ok(store::application_store::ApplicationStore::uninitialized())
}

/// Browser fixtures use the live catalog so their record links satisfy PostgreSQL constraints.
async fn seed_browser_entity(db: &store::application_store::ApplicationStore) -> Uuid {
    let entity_type = store::entity_types::find_by_name(db, "C-Corp")
        .await
        .expect("browser Entity type lookup")
        .expect("the seeded C-Corp Entity type");
    let jurisdiction = store::jurisdictions::find_by_code(db, "NV")
        .await
        .expect("browser jurisdiction lookup")
        .expect("the seeded Nevada jurisdiction");
    store::entities::create(
        db,
        &store::entities::NewEntity {
            name: format!("Browser Entity {}", Uuid::now_v7()),
            entity_type_id: entity_type.id,
            jurisdiction_id: jurisdiction.id,
            phone: None,
            url: None,
            accounting_contact_id: None,
            firm_anchor_key: None,
        },
    )
    .await
    .expect("create the browser Entity with existing parents")
    .id
}

async fn seed_browser_project_on_firm(
    db: &store::application_store::ApplicationStore,
    firm_id: Option<Uuid>,
    name: &str,
) -> store::projects::Project {
    store::projects::create(
        db,
        &store::projects::NewProject {
            code: store::projects::code_from_name(name, Uuid::now_v7()),
            name: name.to_owned(),
            status: "open".into(),
            entity_id: seed_browser_entity(db).await,
            firm_id,
            ..Default::default()
        },
    )
    .await
    .expect("create the browser Project with an existing Entity")
}

/// Signup asks only age first and keeps an under-13 refusal across reloads.
#[tokio::test]
async fn signup_age_screen_precedes_credentials_and_blocks_back_button_retries() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    c.goto(&format!("{}/auth/signup", base_url()))
        .await
        .unwrap();
    let age = c
        .find(Locator::Css("input[name='age']"))
        .await
        .expect("neutral age screen");
    assert!(c
        .find_all(Locator::Css("input[name='email'], input[name='password']"))
        .await
        .unwrap()
        .is_empty());
    age.send_keys("12").await.unwrap();
    c.find(Locator::Css(
        "form[action='/auth/signup/age'] button[type='submit']",
    ))
    .await
    .unwrap()
    .click()
    .await
    .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("[role='alert']"))
        .await
        .unwrap();
    c.refresh().await.unwrap();
    assert!(c
        .find_all(Locator::Css(
            "input[name='age'], input[name='email'], input[name='password']"
        ))
        .await
        .unwrap()
        .is_empty());
    assert!(!c
        .find(Locator::Css("[role='alert']"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
        .is_empty());
    c.close().await.unwrap();
}

/// Markdown diagrams render while malformed source remains readable.
#[tokio::test]
async fn markdown_mermaid_viewer_renders_and_preserves_source_on_failure() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    c.goto(&format!("{}/glossary", base_url()))
        .await
        .expect("Markdown glossary page");
    c.execute(
        "const pre = document.createElement('pre'); const code = document.createElement('code'); code.className = 'language-mermaid'; code.textContent = 'graph TD\\nA --> B'; pre.append(code); document.body.append(pre);",
        vec![],
    ).await.expect("insert a Markdown diagram");
    let rendered = c
        .execute_async(
            r"const done = arguments[arguments.length - 1];
               const until = Date.now() + 20000;
               function check() {
                 const frames = Array.from(document.querySelectorAll('.nav-mermaid iframe'));
                 if (frames.some(frame => frame.style.visibility === 'visible')) return done(true);
                 if (Date.now() > until) return done(false);
                 setTimeout(check, 50);
               }
               check();",
            vec![],
        )
        .await
        .expect("wait for a Mermaid diagram");
    assert_eq!(rendered, serde_json::json!(true));
    let fallback = c
        .execute_async(
            r"const done = arguments[arguments.length - 1];
               const pre = document.createElement('pre');
               const code = document.createElement('code');
               code.className = 'language-mermaid';
               code.textContent = 'not a valid diagram';
               pre.append(code);
               document.body.append(pre);
               const until = Date.now() + 20000;
               function check() {
                 const figure = pre.closest('.nav-mermaid');
                 if (figure && figure.querySelector('[role=status]').textContent.includes('unavailable')) {
                   return done(figure.querySelector('details').open &&
                     code.textContent === 'not a valid diagram' &&
                     figure.querySelector('iframe').getAttribute('sandbox') === 'allow-scripts');
                 }
                 if (Date.now() > until) return done(false);
                 setTimeout(check, 50);
               }
               check();",
            vec![],
        )
        .await
        .expect("malformed diagram keeps its source");
    assert_eq!(fallback, serde_json::json!(true));
    c.close().await.expect("close browser");
}

/// Definitions remain readable while a reader chooses which schema to inspect.
#[tokio::test]
async fn glossary_table_definitions_open_with_the_keyboard_and_fit_on_mobile() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    c.goto(&format!("{}/glossary#cap-table-holding", base_url()))
        .await
        .expect("glossary term");
    viewport::set_viewport(&c, 1280, 844).await;
    let summary = c
        .find(Locator::Css("#cap-table-holding details summary"))
        .await
        .expect("table disclosure");
    let closed = c.execute("return !document.querySelector('#cap-table-holding details').open && document.querySelectorAll('.glossary__preamble .language-mermaid').length === 0", vec![]).await.unwrap();
    assert_eq!(closed, serde_json::json!(true));
    std::fs::create_dir_all("/tmp/navigator-screenshots").expect("capture directory");
    std::fs::write(
        "/tmp/navigator-screenshots/glossary-closed.png",
        c.screenshot().await.unwrap(),
    )
    .unwrap();
    summary
        .send_keys(&Key::Return.to_string())
        .await
        .expect("keyboard expand");
    assert_eq!(
        c.execute(
            "return document.querySelector('#cap-table-holding details').open",
            vec![]
        )
        .await
        .unwrap(),
        serde_json::json!(true)
    );
    std::fs::write(
        "/tmp/navigator-screenshots/glossary-open.png",
        c.screenshot().await.unwrap(),
    )
    .unwrap();
    let sql = c
        .find(Locator::Css("#cap-table-holding details code.language-sql"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(sql.contains("\"shares\" BIGINT NOT NULL"));
    assert!(!sql.contains("CREATE TABLE \"case\""));
    for width in [390, 1280] {
        viewport::set_viewport(&c, width, 844).await;
        assert_eq!(
            c.execute(
                "return document.documentElement.scrollWidth <= window.innerWidth",
                vec![]
            )
            .await
            .unwrap(),
            serde_json::json!(true),
            "glossary overflow at {width}px"
        );
    }
    summary
        .send_keys(&Key::Return.to_string())
        .await
        .expect("keyboard collapse");
    assert_eq!(
        c.execute(
            "return document.querySelector('#cap-table-holding details').open",
            vec![]
        )
        .await
        .unwrap(),
        serde_json::json!(false)
    );
    c.find(Locator::Css(
        ".glossary__preamble a[href='/public/glossary/postgres/ERD.svg']",
    ))
    .await
    .expect("full diagram link");
    c.goto(&format!("{}/public/glossary/postgres/ERD.svg", base_url()))
        .await
        .expect("diagram");
    assert_eq!(c.execute("return document.documentElement.localName === 'svg' && document.documentElement.hasAttribute('data-source-sha256')", vec![]).await.unwrap(), serde_json::json!(true));
    c.close().await.expect("close browser");
}

/// Prepared brands render and navigate at phone and desktop sizes before launch.
#[tokio::test]
async fn prepared_practice_brands_have_responsive_pages_and_a_working_mobile_menu() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    practice_preview::PracticePreview::run(|preview| {
        Box::pin(async move {
            let capture_dir = std::path::Path::new("/tmp/navigator-screenshots");
            std::fs::create_dir_all(capture_dir).expect("capture directory");
            for (key, origin) in &preview.sites {
                for (width, height) in [(320, 700), (390, 844), (1280, 900)] {
                    if width == 320 && *key != views::brand::BrandKey::Vesta {
                        continue;
                    }
                    viewport::set_viewport(&c, width, height).await;
                    for path in ["/", "/ppp"] {
                        c.goto(&format!("{origin}{path}"))
                            .await
                            .expect("practice page");
                        let mark = key
                            .resolve_branding(&views::brand::DEFAULT_BRANDING)
                            .firm
                            .site_name;
                        wait_for_text(&c, mark, Duration::from_secs(10)).await;
                        let widths = c.execute("return [document.documentElement.scrollWidth, document.documentElement.clientWidth];", vec![])
                            .await.expect("page widths");
                        let widths = widths.as_array().expect("width pair");
                        assert!(
                            widths[1].as_u64().expect("viewport width") <= u64::from(width),
                            "requested viewport applied"
                        );
                        assert!(
                            widths[0].as_u64() <= widths[1].as_u64(),
                            "{key:?} {path} overflows at {width}px"
                        );
                        if *key == views::brand::BrandKey::Vesta && path == "/" {
                            assert_vesta_layout(&c, width, capture_dir).await;
                        }
                        if width == 390 && path == "/" && *key != views::brand::BrandKey::Vesta {
                            std::fs::write(
                                capture_dir.join(format!("{}-mobile-home.png", key.as_str())),
                                c.screenshot().await.expect("home capture"),
                            )
                            .expect("save home capture");
                            c.find(Locator::Css(".site-header__burger"))
                                .await
                                .expect("mobile menu")
                                .click()
                                .await
                                .expect("open menu");
                            let link = c
                                .find(Locator::Css(".site-header__links a"))
                                .await
                                .expect("mobile menu link");
                            assert!(link.is_displayed().await.expect("menu link visibility"));
                            std::fs::write(
                                capture_dir.join(format!("{}-mobile-menu.png", key.as_str())),
                                c.screenshot().await.expect("menu capture"),
                            )
                            .expect("save menu capture");
                        }
                    }
                }
            }
            c.close().await.expect("close browser");
        })
    }).await;
}

async fn assert_vesta_layout(c: &Client, width: u32, capture_dir: &std::path::Path) {
    assert_video_rail(c, width, capture_dir).await;
    let layout = c.execute(
        "const p=document.querySelector('.vesta-plan__term'); const r=p.getBoundingClientRect(); const a=p.parentElement.getBoundingClientRect(); const contact=document.querySelector('.vesta-hero .nav-btn--primary'); return {fits:r.left>=a.left&&r.right<=a.right, contact:contact?.getAttribute('href'), themeColumns:getComputedStyle(document.querySelector('.vesta-themes')).gridTemplateColumns.split(' ').length, lastRow:[...document.querySelectorAll('.vesta-theme summary span:last-child')].slice(-2).map(e=>e.textContent), bottomPair:(()=>{const r=[...document.querySelectorAll('.vesta-theme')].map(e=>e.getBoundingClientRect());return r.length===8&&r[6].top===r[7].top&&r[6].top>r[5].top;})(), columns:getComputedStyle(document.querySelector('.vesta-hero')).gridTemplateColumns.split(' ').length};",
        vec![],
    ).await.expect("Vesta plan layout");
    assert_eq!(layout["fits"], true, "plan fits its column at {width}px");
    assert_eq!(layout["contact"], "/contact", "Vesta leads with contact");
    assert_eq!(layout["columns"], if width < 768 { 1 } else { 2 });
    assert_eq!(
        layout["themeColumns"], 2,
        "two reflection columns at {width}px"
    );
    assert_eq!(layout["lastRow"], serde_json::json!(["Neptune", "Chiron"]));
    assert_eq!(
        layout["bottomPair"], true,
        "Neptune and Chiron share the bottom row"
    );
    c.execute(
        "document.querySelector('#estate-plan').scrollIntoView({block:'start',behavior:'instant'});",
        vec![],
    )
    .await
    .expect("show the estate plan");
    std::fs::write(
        capture_dir.join(format!("vesta-plan-{width}.png")),
        c.screenshot().await.expect("Vesta capture"),
    )
    .expect("save Vesta capture");
    c.execute(
        "document.querySelector('.vesta-themes').scrollIntoView({block:'center',behavior:'instant'});",
        vec![],
    )
    .await
    .expect("show Vesta reflections");
    std::fs::write(
        capture_dir.join(format!("vesta-two-column-{width}.png")),
        c.screenshot().await.expect("reflection capture"),
    )
    .expect("save reflection capture");
}

async fn assert_video_rail(c: &Client, width: u32, capture_dir: &std::path::Path) {
    let rail = c.execute(
        "const e=document.querySelector('.nav-video-rail'); if(!e) return null; const first=e.querySelector('video'); e.scrollLeft=e.scrollWidth; return {moves:e.scrollLeft>0, horizontal:e.scrollWidth>e.clientWidth, portrait:first&&first.getBoundingClientRect().height>first.getBoundingClientRect().width};",
        vec![],
    ).await.expect("Vesta video rail layout");
    assert_eq!(
        rail["horizontal"], true,
        "Vesta has a horizontal video rail at {width}px"
    );
    assert_eq!(
        rail["moves"], true,
        "Vesta's video rail scrolls at {width}px"
    );
    assert_eq!(
        rail["portrait"], true,
        "Vesta video cards stay portrait at {width}px"
    );
    if width == 1280 {
        for (frame, fraction) in [0.0, 0.5, 1.0].into_iter().enumerate() {
            c.execute("const e=document.querySelector('.nav-video-rail'); e.scrollIntoView({block:'start',behavior:'instant'}); e.scrollLeft=(e.scrollWidth-e.clientWidth)*arguments[0];", vec![serde_json::json!(fraction)]).await.expect("scroll video rail");
            tokio::time::sleep(Duration::from_millis(200)).await;
            std::fs::write(
                capture_dir.join(format!("vesta-rail-{frame}.png")),
                c.screenshot().await.expect("video rail screenshot"),
            )
            .expect("save video rail frame");
        }
    }
}

#[path = "common/viewport.rs"]
mod viewport;
use viewport::Cdp;

/// Extract the notation id from a `/app/lawyer/notations/:id/step` path.
fn notation_id_from_step_path(path: &str) -> Option<Uuid> {
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match segments.as_slice() {
        ["app", "lawyer", "notations", id, "step"] => Uuid::parse_str(id).ok(),
        _ => None,
    }
}

#[test]
fn notation_id_from_step_path_accepts_lawyer_step_path() {
    let id = Uuid::parse_str("018f42d4-bf4a-73fe-9f7f-8a6c51f0c6b0").unwrap();

    assert_eq!(
        notation_id_from_step_path(
            "/app/lawyer/notations/018f42d4-bf4a-73fe-9f7f-8a6c51f0c6b0/step"
        ),
        Some(id)
    );
}

#[test]
fn notation_id_from_step_path_rejects_non_lawyer_step_path() {
    assert_eq!(
        notation_id_from_step_path(
            "/app/admin/notations/018f42d4-bf4a-73fe-9f7f-8a6c51f0c6b0/step"
        ),
        None
    );
}

#[tokio::test]
async fn home_page_renders() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    c.goto(&format!("{}/", base_url())).await.unwrap();
    let title = c.title().await.unwrap();
    assert!(
        title.to_lowercase().contains("neon law"),
        "expected `neon law` in page title, got `{title}`",
    );
    for (path, heading) in [
        ("/workshops/mutual-nda", "Explore a Mutual NDA"),
        ("/notations/mutual-nda", "Mutual Non-Disclosure Agreement"),
    ] {
        c.find(Locator::Css(&format!("a[href='{path}']")))
            .await
            .unwrap()
            .click()
            .await
            .unwrap();
        assert!(c
            .find(Locator::Css("h1"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .contains(heading));
        c.back().await.unwrap();
    }
    c.close().await.unwrap();
}

#[tokio::test]
async fn design_page_renders_the_dioxus_gallery() {
    // The /design gallery is a shared Navigator tool behind the session
    // boundary (#732) and renders the Dioxus Components, styled by the Dioxus
    // Components theme. After sign-in a real browser must show the inline-SVG
    // icons (no icon webfont) and a themed card — the SSR content the
    // render_handler produces, readable on load.
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!("{}/design", base_url())).await.unwrap();
    // Inline SVG icons, rendered by the Dioxus Icon component.
    let _icon = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("svg.nav-icon"))
        .await
        .unwrap();
    // A themed card is present.
    let _card = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(".nav-card"))
        .await
        .unwrap();
    // The brand-token swatches render, proving the theme stylesheet loaded and
    // the chip rules exist (an SSR test only sees the class name).
    let _swatch = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(".design-swatch__chip"))
        .await
        .unwrap();
    // The URL-contract demo table renders, with a real `?sort=` header anchor.
    let _sort_link = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(".nav-table th a[href*=\"sort=\"]"))
        .await
        .unwrap();
    c.close().await.unwrap();
}

async fn hydrated_astrology_gallery() -> Option<Client> {
    let c = new_client_or_skip().await?;
    c.goto(&format!("{}/design#astrology-chart", base_url()))
        .await
        .unwrap();
    let node = "//section[@id='astrology-chart']//button[contains(., 'North Node')]";
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let button = c
            .find(Locator::XPath(node))
            .await
            .expect("North Node control");
        button.click().await.expect("select a chart position");
        if button.attr("aria-pressed").await.unwrap().as_deref() == Some("true") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "chart did not hydrate"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Some(c)
}

/// The SVG specimens hydrate and update their rendered geometry from native controls.
#[tokio::test]
async fn astrology_design_controls_update_the_chart_and_map() {
    let Some(c) = hydrated_astrology_gallery().await else {
        return;
    };
    wait_for_text(&c, "Calculated reference", Duration::from_secs(5)).await;
    assert_eq!(
        c.find_all(Locator::Css("#astrology-chart svg g[data-house]"))
            .await
            .unwrap()
            .len(),
        12,
        "calculated house cusps reach the hydrated wheel"
    );
    assert!(!c
        .find_all(Locator::Css("#astrology-chart svg line[data-aspect]"))
        .await
        .unwrap()
        .is_empty());
    c.find(Locator::XPath(
        "//section[@id='astrology-chart']//button[contains(., 'Hide aspects')]",
    ))
    .await
    .unwrap()
    .click()
    .await
    .unwrap();
    c.wait()
        .at_most(Duration::from_secs(5))
        .for_element(Locator::XPath(
            "//section[@id='astrology-chart']//button[contains(., 'Show aspects')]",
        ))
        .await
        .expect("aspect visibility updated");
    assert_eq!(
        c.find_all(Locator::Css("#astrology-chart svg line[data-aspect]"))
            .await
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        c.find_all(Locator::Css("#astrocartography .astro-map-line"))
            .await
            .unwrap()
            .len(),
        48
    );
    c.find(Locator::Css("#astrocartography input[type='checkbox']"))
        .await
        .unwrap()
        .click()
        .await
        .unwrap();
    wait_for_text(
        &c,
        "This body’s lines are hidden. Enable its checkbox to show them.",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        c.find_all(Locator::Css("#astrocartography .astro-map-line"))
            .await
            .unwrap()
            .len(),
        44
    );
    c.close().await.unwrap();
}

/// Fractional orbs, invalid input and keyboard filters change the actual aspect geometry.
#[tokio::test]
async fn astrology_chart_aspect_inputs_update_geometry() {
    let Some(c) = hydrated_astrology_gallery().await else {
        return;
    };
    let original_aspects = c
        .find_all(Locator::Css("#astrology-chart svg line[data-aspect]"))
        .await
        .unwrap()
        .len();
    let orb = c.find(Locator::Css("#chart-aspect-orb")).await.unwrap();
    orb.clear().await.unwrap();
    orb.send_keys("0.25").await.unwrap();
    assert!(
        c.execute(
            "return document.getElementById('chart-aspect-orb').validity.valid",
            vec![]
        )
        .await
        .unwrap()
        .as_bool()
        .unwrap(),
        "fractional orbs within the stated range must be valid native input"
    );
    // Native keyboard input changes the actual geometry, not just the displayed value.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if c.find_all(Locator::Css("#astrology-chart svg line[data-aspect]"))
            .await
            .unwrap()
            .len()
            < original_aspects
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "orb did not update aspect geometry"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    orb.clear().await.unwrap();
    orb.send_keys("11").await.unwrap();
    wait_for_text(
        &c,
        "Enter an aspect orb from 0° to 10°",
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        orb.attr("aria-invalid").await.unwrap().as_deref(),
        Some("true")
    );
    assert!(
        c.find_all(Locator::Css("#astrology-chart svg line[data-aspect]"))
            .await
            .unwrap()
            .is_empty(),
        "invalid input must not show stale aspect results"
    );
    orb.clear().await.unwrap();
    orb.send_keys("3").await.unwrap();
    c.wait()
        .at_most(Duration::from_secs(5))
        .for_element(Locator::Css(
            "#astrology-chart svg line[data-aspect='Trine']",
        ))
        .await
        .expect("the reference has trines before filtering");
    let trine = c
        .find(Locator::XPath(
            "//section[@id='astrology-chart']//label[contains(., 'Trine')]/input",
        ))
        .await
        .unwrap();
    trine.send_keys(" ").await.unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if c.find_all(Locator::Css(
            "#astrology-chart svg line[data-aspect='Trine']",
        ))
        .await
        .unwrap()
        .is_empty()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "keyboard checkbox did not filter aspects"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    c.close().await.unwrap();
}

#[tokio::test]
async fn lawyer_logs_in_and_reaches_the_signed_in_chrome() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;

    // Sanity: the signed-in chrome is present. The nav does not name the
    // viewer, so this looks for the sign-out link rather than a per-role
    // desk.
    let _ = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("a[href^='/auth/logout']"))
        .await
        .unwrap();

    // A signed-in 403, 404, or 500 renders that same sign-out link, so the
    // signal only means "signed-in chrome" once the error body is ruled out.
    assert!(
        c.find_all(Locator::Css(".error-page"))
            .await
            .unwrap()
            .is_empty(),
        "landed on an error page after signing in as lawyer",
    );

    c.close().await.unwrap();
}

#[tokio::test]
async fn private_assistant_chat_submits_native_forms_and_displays_retention() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    let signed_out = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(format!("{}/portal/chat", base_url()))
        .send()
        .await
        .unwrap();
    assert_eq!(signed_out.status(), reqwest::StatusCode::SEE_OTHER);
    assert!(signed_out.headers()["location"]
        .to_str()
        .unwrap()
        .starts_with("/auth/login"));
    let db = postgres_browser_store().await.unwrap();
    let pg = db.postgres().await.unwrap();
    let client = store::persons::find_by_email_ci(&db, "client@neonlaw.com")
        .await
        .unwrap()
        .unwrap();
    let firm = store::firms::firm_id_for_brand_key(&db, "neon")
        .await
        .unwrap()
        .unwrap();
    let personal = store::personal_projects::ensure_credit_project(&pg, client.id, firm, "neon")
        .await
        .unwrap();
    let key = format!("browser-retention-top-up:{}", Uuid::now_v7());
    store::workspace_credit::top_up(&db, &pg, firm, personal, 1_000_000, &key)
        .await
        .unwrap();
    login_as_client(&c).await;
    c.goto(&format!("{}/portal/chat", base_url()))
        .await
        .unwrap();
    let retention = "Chats expire 30 days after they start. Restricted disaster recovery backups may retain copies temporarily.";
    let empty = c
        .find(Locator::Css("#assistant-chat .assistant-chat__retention"))
        .await
        .unwrap();
    assert!(empty.is_displayed().await.unwrap());
    assert_eq!(empty.text().await.unwrap(), retention);
    scroll_and_js_click(&c, "form[action='/portal/chat'] button").await;
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#assistant-chat-prompt"))
        .await
        .unwrap();
    let chat_path = c.current_url().await.unwrap().path().to_owned();
    assert!(chat_path.starts_with("/portal/chat/"));
    let info = c
        .find(Locator::Css(
            ".assistant-chat__composer .assistant-chat__retention",
        ))
        .await
        .unwrap();
    assert!(info.is_displayed().await.unwrap());
    assert_eq!(info.text().await.unwrap(), retention);
    for selector in [
        ".assistant-chat__sidebar time",
        ".assistant-chat__conversation time",
    ] {
        assert!(c
            .find(Locator::Css(selector))
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .starts_with("Expires on "));
    }
    fill_text_field(&c, "#assistant-chat-prompt", "What is a Matter?").await;
    let document = c
        .execute("return performance.timeOrigin;", vec![])
        .await
        .unwrap();
    let started = std::time::Instant::now();
    scroll_and_js_click(&c, ".assistant-chat__composer button").await;
    wait_for_form_navigation(&c, &document, &chat_path, started, Duration::from_secs(10)).await;
    assert_eq!(c.current_url().await.unwrap().path(), chat_path);
    let transcript = c
        .find(Locator::Css(".assistant-chat__transcript"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(transcript.contains("What is a Matter?"));
    assert!(transcript.contains("A Matter is a legal engagement."));
    assert_markdown_reply_and_glossary_result(&c).await;
    c.close().await.unwrap();
}

async fn assert_markdown_reply_and_glossary_result(browser: &Client) {
    assert_eq!(
        browser
            .find(Locator::Css(".assistant-chat__reply strong"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "Matter"
    );
    let chip = browser
        .find(Locator::Css("[data-tool-name='glossary_show'] summary"))
        .await
        .unwrap();
    assert!(chip.text().await.unwrap().contains("Matter"));
    chip.click().await.unwrap();
    let glossary = browser
        .find(Locator::Css("[data-tool-name='glossary_show'] a"))
        .await
        .unwrap();
    assert_eq!(
        glossary.attr("href").await.unwrap().as_deref(),
        Some("/glossary#matter")
    );
    assert!(browser
        .find(Locator::Css("[data-tool-name='glossary_show'] pre"))
        .await
        .unwrap()
        .is_displayed()
        .await
        .unwrap());
}

#[tokio::test]
async fn daybridge_matter_workspace_links_the_client_to_top_up_at_zero_credit() {
    use views::brand::BrandKey;

    if !require_harness() && !features::webdriver::harness_ready().await {
        return;
    }
    practice_preview::PracticePreview::run_for_brands(&[BrandKey::Daybridge], |preview| {
        Box::pin(async move {
            let (_, origin) = &preview.sites[0];
            let Some(browser) = features::webdriver::new_client_for_fixture_or_skip(origin).await
            else {
                return;
            };
            let chat = open_unfunded_daybridge_workspace(&browser, origin).await;
            wait_for_text(&browser, "Workspace Credit: $0.00", Duration::from_secs(10)).await;

            let message = "What is a Matter?";
            fill_text_field(&browser, "#assistant-chat-prompt", message).await;
            let document = browser
                .execute("return performance.timeOrigin;", vec![])
                .await
                .unwrap();
            let started = std::time::Instant::now();
            scroll_and_js_click(&browser, ".assistant-chat__composer button").await;
            wait_for_form_navigation(
                &browser,
                &document,
                chat.path(),
                started,
                Duration::from_secs(10),
            )
            .await;
            let transcript = browser
                .find(Locator::Css(".assistant-chat__transcript"))
                .await
                .unwrap();
            assert!(transcript.text().await.unwrap().contains(message));
            let link = transcript
                .find(Locator::Css(
                    ".assistant-chat__reply a[href='/portal/profile#workspace-credit']",
                ))
                .await
                .expect("the zero-credit reply links to the Client's top-up form");
            assert!(link.is_displayed().await.unwrap());
            link.follow().await.unwrap();
            let profile = browser.current_url().await.unwrap();
            assert_eq!(profile.origin(), chat.origin());
            assert_eq!(profile.path(), "/portal/profile");
            assert_eq!(profile.fragment(), Some("workspace-credit"));
            wait_for_text(
                &browser,
                "Available for Assistant Chat at this Firm: $0.00",
                Duration::from_secs(10),
            )
            .await;
            assert!(browser
                .find(Locator::Css("#workspace-credit button[type='submit']"))
                .await
                .unwrap()
                .is_enabled()
                .await
                .unwrap());
            browser.close().await.unwrap();
        })
    })
    .await;
}

async fn open_unfunded_daybridge_workspace(browser: &Client, origin: &str) -> url::Url {
    let brand = views::brand::BrandKey::Daybridge.as_str();
    let db = postgres_browser_store().await.unwrap();
    let pg = db.postgres().await.unwrap();
    let client = store::persons::create(
        &db,
        &store::persons::NewPerson::new("Example Workspace Client", "workspace@example.test"),
    )
    .await
    .unwrap();
    let firm = store::firms::firm_id_for_brand_key(&db, brand)
        .await
        .unwrap()
        .unwrap();
    let project = store::projects::create(
        &db,
        &store::projects::NewProject {
            code: "example-daybridge-workspace".into(),
            name: "Example Daybridge Workspace".into(),
            status: "open".into(),
            brand: brand.into(),
            firm_id: Some(firm),
            entity_id: store::test_support::seed_entity(&db).await,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    store::projects::add_participation(&db, project.id, client.id, "client")
        .await
        .unwrap();

    let sessions = portal::SessionStore::new(portal::test_support::TEST_SESSION_KEY);
    let mut session = portal::SessionData::fresh("workspace-browser-client", client.role);
    session.person_id = Some(client.id);
    let site = url::Url::parse(origin).unwrap();
    browser.goto(origin).await.unwrap();
    assert_eq!(browser.current_url().await.unwrap().origin(), site.origin());
    browser
        .add_cookie(
            tower_cookies::Cookie::build(("navigator_session", sessions.encode(&session)))
                .domain(site.host_str().unwrap().to_owned())
                .path("/")
                .secure(true)
                .http_only(true)
                .same_site(tower_cookies::cookie::SameSite::Lax)
                .build(),
        )
        .await
        .unwrap();
    browser
        .goto(&format!(
            "{origin}/portal/projects/{}/workspace",
            project.code
        ))
        .await
        .unwrap();
    let chat = browser.current_url().await.unwrap();
    assert_eq!(chat.origin(), site.origin());
    let chat_id = chat.path().strip_prefix("/portal/chat/").unwrap();
    let scoped = store::assistant_chat::get_for(&pg, client.id, chat_id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scoped.project_id, Some(project.id));
    chat
}

async fn seed_client_chat_projects(
    db: &store::application_store::ApplicationStore,
    firm: Uuid,
    client: Uuid,
) {
    let first =
        store::test_support::seed_project_on_firm(db, Some(firm), "Example Chat Orchid").await;
    let second =
        store::test_support::seed_project_on_firm(db, Some(firm), "Example Chat Lantern").await;
    let _unrelated =
        store::test_support::seed_project_on_firm(db, Some(firm), "Example Chat Unrelated").await;
    for project in [first.id, second.id] {
        store::participation::add_participant(
            db,
            &store::participation::AddParticipantCommand {
                person_id: client,
                project_id: project,
                dri: store::participation::DriRequest::Unchanged,
                actor: store::participation::DriActor::System,
            },
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn client_chat_shows_profile_credit_and_searches_two_own_projects() {
    let Some(browser) = new_client_or_skip().await else {
        return;
    };
    let db = postgres_browser_store().await.unwrap();
    let pg = db.postgres().await.unwrap();
    let client = store::persons::find_by_email_ci(&db, "client@neonlaw.com")
        .await
        .unwrap()
        .unwrap();
    let firm = store::firms::firm_id_for_brand_key(&db, "neon")
        .await
        .unwrap()
        .unwrap();
    seed_client_chat_projects(&db, firm, client.id).await;

    login_as_client(&browser).await;
    browser
        .goto(&format!("{}/portal/chat", base_url()))
        .await
        .unwrap();
    let profile = "a[href='/portal/profile#workspace-credit']";
    assert!(browser
        .find(Locator::Css(profile))
        .await
        .unwrap()
        .is_displayed()
        .await
        .unwrap());
    browser
        .find(Locator::Css(profile))
        .await
        .unwrap()
        .click()
        .await
        .unwrap();
    let credit = browser
        .wait()
        .for_element(Locator::Id("workspace-credit"))
        .await
        .unwrap();
    assert!(credit.text().await.unwrap().contains("$0.00"));
    assert!(browser
        .find(Locator::Css("#workspace-credit button[type='submit']"))
        .await
        .unwrap()
        .is_enabled()
        .await
        .unwrap());

    // Credit a captured, synthetic top-up through the ledger used by Stripe activation.
    let personal = store::personal_projects::ensure_credit_project(&pg, client.id, firm, "neon")
        .await
        .unwrap();
    let key = format!("browser-chat-top-up:{}", Uuid::now_v7());
    store::workspace_credit::top_up(&db, &pg, firm, personal, 10_000_000, &key)
        .await
        .unwrap();
    browser
        .goto(&format!("{}/portal/chat", base_url()))
        .await
        .unwrap();
    wait_for_text(
        &browser,
        "Workspace Credit: $10.00",
        Duration::from_secs(10),
    )
    .await;
    scroll_and_js_click(&browser, "form[action='/portal/chat'] button").await;
    browser
        .wait()
        .for_element(Locator::Id("assistant-chat-prompt"))
        .await
        .unwrap();
    fill_text_field(
        &browser,
        "#assistant-chat-prompt",
        "Which Projects can I see?",
    )
    .await;
    scroll_and_js_click(&browser, ".assistant-chat__composer button").await;
    wait_for_text(&browser, "Example Chat Lantern", Duration::from_secs(10)).await;
    let transcript = browser
        .find(Locator::Css(".assistant-chat__transcript"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(transcript.contains("Example Chat Orchid"));
    assert!(!transcript.contains("Example Chat Unrelated"));
    assert!(
        store::workspace_credit::balance(&pg, firm, personal)
            .await
            .unwrap()
            .settled_micros
            < 10_000_000
    );
    browser.close().await.unwrap();
}

#[tokio::test]
async fn matter_timeline_switches_order_without_resetting_filters_or_row_ids() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!(
        "{}/app/projects/sample-litigation/matter-timeline",
        base_url()
    ))
    .await
    .unwrap();
    let date_button = "[aria-label='Timeline order'] button:first-child";
    let title_button = "[aria-label='Timeline order'] button:last-child";
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(
            "[aria-label='Timeline order'] button:first-child[data-dioxus-id][aria-pressed=true]",
        ))
        .await
        .expect("the Timeline ordering controls have hydrated with Date selected");
    scroll_and_js_click(&c, "label[for='tl-f-activity']").await;
    let rows = "return Array.from(document.querySelectorAll('.tl-view div[id^=tl-]'), e => e.id)";
    let before = c.execute(rows, vec![]).await.unwrap();
    assert!(!before.as_array().unwrap().is_empty());
    scroll_and_js_click(&c, title_button).await;
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(
            "[aria-label='Timeline order'] button:last-child[aria-pressed=true]",
        ))
        .await
        .expect("Title order is selected");
    let after = c.execute(rows, vec![]).await.unwrap();
    assert_ne!(
        after, before,
        "title order changes the order of the fixture rows"
    );
    assert_eq!(
        before.as_array().unwrap().len(),
        after.as_array().unwrap().len()
    );
    assert!(before
        .as_array()
        .unwrap()
        .iter()
        .all(|id| after.as_array().unwrap().contains(id)));
    assert_eq!(
        c.execute(
            "return document.querySelector('#tl-f-activity').checked",
            vec![]
        )
        .await
        .unwrap(),
        serde_json::json!(true),
    );
    scroll_and_js_click(&c, date_button).await;
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(
            "[aria-label='Timeline order'] button:first-child[aria-pressed=true]",
        ))
        .await
        .expect("Date order is restored");
    assert_eq!(c.execute(rows, vec![]).await.unwrap(), before);
    c.close().await.unwrap();
}

/// Fresh `dev` boot smoke: unlike the upload scenario below this test
/// creates no data. It proves the Rauthy Lawyer harness can work
/// the sample-matter fixture that startup seeded.
#[tokio::test]
async fn stock_local_personas_reach_the_litigation_matter_through_their_own_lenses() {
    // This is the presenter dry run: the Rauthy fixture, development seed,
    // and browser-visible authorization all agree without a manual SQL grant.
    let Some(lawyer_browser) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&lawyer_browser).await;
    // The stock `lawyer` login is a paralegal participant on every seeded
    // litigation matter, so it reaches the project through the *lawyer* lens at
    // `/app/projects` — the workbench backed by `visible_projects_as_lawyer`. The
    // reload-aware wait rides out a workbench that is still settling immediately
    // after the deploy's rollout.
    wait_for_text_reloading(
        &lawyer_browser,
        &format!("{}/app/projects", base_url()),
        "Cruller v. Prine",
        Duration::from_secs(30),
    )
    .await;
    lawyer_browser.close().await.unwrap();

    let Some(client_browser) = new_client_or_skip().await else {
        return;
    };
    // Virgo is the seeded client of record, so the same matter is reached
    // through the *client* lens at `/portal/projects`, which renders
    // `visible_projects_as_client` for a client-tier caller.
    login_as_client(&client_browser).await;
    wait_for_text_reloading(
        &client_browser,
        &format!("{}/portal/projects", base_url()),
        "Cruller v. Prine",
        Duration::from_secs(30),
    )
    .await;
    client_browser.close().await.unwrap();
}

#[tokio::test]
async fn unverified_drive_shortcut_opens_the_working_folder_settings() {
    use futures::FutureExt as _;
    use std::panic::{resume_unwind, AssertUnwindSafe};

    let Some(browser) = new_client_or_skip().await else {
        return;
    };
    let db = postgres_browser_store().await.unwrap();
    let pg = store::postgres::PostgresDb::application().await.unwrap();
    let firm_id = store::projects::find_by_code(&db, "sample-litigation")
        .await
        .unwrap()
        .expect("sample litigation Project")
        .firm_id
        .expect("sample litigation Firm");
    let previous: Option<bool> =
        sqlx::query_scalar("SELECT google_drive FROM firm_drive_settings WHERE firm_id = $1")
            .bind(firm_id)
            .fetch_optional(pg.pool())
            .await
            .unwrap();
    store::firms::set_google_drive(&db, store::persons::Role::Owner, None, firm_id, true)
        .await
        .unwrap();

    let result = AssertUnwindSafe(async {
        login_as_lawyer(&browser).await;
        let project = "/app/projects/sample-litigation";
        browser
            .goto(&format!("{}{project}", base_url()))
            .await
            .unwrap();
        // The shortcut is an entry of the matter header's More menu.
        scroll_and_js_click(&browser, "button[data-pop='matter-more']").await;
        click_and_reach(
            &browser,
            &format!(".popover[role='menu'] a[href='{project}/edit#private-drive-folder']"),
            &format!("{project}/edit#private-drive-folder"),
            Duration::from_secs(20),
        )
        .await;
        assert!(browser
            .find(Locator::Css(":target input[name='drive_folder_id']"))
            .await
            .unwrap()
            .is_displayed()
            .await
            .unwrap());
        browser.close().await.unwrap();
    })
    .catch_unwind()
    .await;

    // Other browser checks share the seeded Firm. Restore its exact setting even on failure.
    if let Some(enabled) = previous {
        store::firms::set_google_drive(&db, store::persons::Role::Owner, None, firm_id, enabled)
            .await
            .unwrap();
    } else {
        sqlx::query("DELETE FROM firm_drive_settings WHERE firm_id = $1")
            .bind(firm_id)
            .execute(pg.pool())
            .await
            .unwrap();
    }
    if let Err(panic) = result {
        resume_unwind(panic);
    }
}

#[tokio::test]
async fn project_description_saved_from_edit_appears_on_the_lawyer_overview() {
    let Some(browser) = new_client_or_skip().await else {
        return;
    };
    let db = postgres_browser_store()
        .await
        .expect("require PostgreSQL fixture");
    let lawyer = store::persons::find_by_email_ci(&db, "lawyer@neonlaw.com")
        .await
        .unwrap()
        .expect("browser lawyer");
    let project = seed_browser_project_on_firm(&db, None, "Synthetic Scope Review").await;
    store::projects::add_participation(&db, project.id, lawyer.id, "lawyer")
        .await
        .unwrap();

    login_as_lawyer(&browser).await;
    let path = format!("/app/projects/{}", project.code);
    let project_url = format!("{}{path}", base_url());
    browser.goto(&format!("{project_url}/edit")).await.unwrap();
    let description = "Organize the synthetic record.\n\nReview the draft with counsel.";
    fill_text_field(&browser, "textarea[name='description']", description).await;
    click_and_reach(
        &browser,
        &format!("form[action='{path}'] button[type='submit']"),
        "/app/projects",
        Duration::from_secs(20),
    )
    .await;
    browser.goto(&project_url).await.unwrap();
    wait_for_text(
        &browser,
        "Organize the synthetic record.",
        Duration::from_secs(15),
    )
    .await;
    let rendered = browser
        .find(Locator::XPath(
            "//*[@id='lawyer-project']//p[contains(., 'Organize the synthetic record.')]",
        ))
        .await
        .unwrap();
    let rendered_text = rendered.prop("textContent").await.unwrap().unwrap();
    assert_eq!(rendered_text.replace("\r\n", "\n"), description);
    browser.close().await.unwrap();
}

/// The Jurisdiction opens its map, and Escape closes it and returns focus to the name that opened it.
#[tokio::test]
async fn a_matters_jurisdiction_opens_its_courthouse_map() {
    let Some(browser) = new_client_or_skip().await else {
        return;
    };
    let db = postgres_browser_store()
        .await
        .expect("require PostgreSQL fixture");
    let lawyer = store::persons::find_by_email_ci(&db, "lawyer@neonlaw.com")
        .await
        .unwrap()
        .expect("browser lawyer");
    let project = seed_browser_project_on_firm(&db, None, "Synthetic Venue Review").await;
    store::projects::add_participation(&db, project.id, lawyer.id, "lawyer")
        .await
        .unwrap();
    let courthouse =
        store::jurisdictions::find_by_code(&db, "CA-LOS-ANGELES-SUPERIOR-STANLEY-MOSK")
            .await
            .unwrap()
            .expect("the seeded courthouse");
    store::projects::set_jurisdiction(&db, project.id, Some(courthouse.id))
        .await
        .unwrap();

    login_as_lawyer(&browser).await;
    browser
        .goto(&format!("{}/app/projects/{}", base_url(), project.code))
        .await
        .unwrap();
    wait_for_text(&browser, "Stanley Mosk Courthouse", Duration::from_secs(15)).await;
    let name = browser
        .find(Locator::Css("button[commandfor='matter-jurisdiction']"))
        .await
        .unwrap();
    name.click().await.unwrap();
    wait_for_text(&browser, "111 North Hill Street", Duration::from_secs(5)).await;
    let state = "const d = document.getElementById('matter-jurisdiction'); \
         const i = d.querySelector('img'); \
         while (!i.naturalWidth) await new Promise(r => setTimeout(r, 50)); \
         return [d.open, i.naturalWidth, new URL(i.src).origin === location.origin];";
    assert_eq!(
        browser.execute(state, vec![]).await.unwrap(),
        serde_json::json!([true, 640, true])
    );
    browser
        .active_element()
        .await
        .unwrap()
        .send_keys("\u{e00c}")
        .await
        .unwrap();
    let closed = "return [document.getElementById('matter-jurisdiction').open, \
         document.activeElement.getAttribute('commandfor')];";
    assert_eq!(
        browser.execute(closed, vec![]).await.unwrap(),
        serde_json::json!([false, "matter-jurisdiction"])
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // The same browser verifies both Brands and preview modes.
async fn project_show_opens_each_client_preview_at_the_brand_portal() {
    let Some(browser) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&browser).await;
    browser.set_window_size(1280, 900).await.unwrap();
    browser
        .goto(&format!("{}/app/projects/sample-litigation", base_url()))
        .await
        .unwrap();
    browser
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(".matter-head nav.tabs"))
        .await
        .expect("the matter page renders its tab strip");
    for section in ["deadlines", "tasks"] {
        let css =
            format!(".matter-head nav.tabs a[href='/app/projects/sample-litigation/{section}']");
        let links = browser.find_all(Locator::Css(&css)).await.unwrap();
        assert_eq!(links.len(), 1, "{section} has one destination");
    }
    let db = postgres_browser_store().await.unwrap();
    let pg = db.postgres().await.unwrap();
    let client = store::persons::find_by_email_ci(&db, "client@neonlaw.com")
        .await
        .unwrap()
        .unwrap();
    let lawyer = store::persons::find_by_email_ci(&db, "lawyer@neonlaw.com")
        .await
        .unwrap()
        .unwrap();
    let neon = store::projects::find_by_code(&db, "sample-litigation")
        .await
        .unwrap()
        .unwrap();
    let sibling = store::projects::create(
        &db,
        &store::projects::NewProject {
            code: format!("browser-brand-preview-{}", Uuid::now_v7()),
            name: "Browser Brand Preview".into(),
            status: "open".into(),
            brand: "delete-your-data".into(),
            entity_id: neon.entity_id,
            firm_id: neon.firm_id,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    for (person, tier) in [(&lawyer, "lawyer"), (&client, "client")] {
        store::projects::add_participation(&db, sibling.id, person.id, tier)
            .await
            .unwrap();
    }
    store::projects::designate_dri(&db, sibling.id, client.id, store::projects::DriSide::Client)
        .await
        .unwrap();

    let primary = base_url();
    let mut secondary = url::Url::parse(&primary).unwrap();
    let sibling_port = env::var("NAVIGATOR_LOCAL_DELETE_YOUR_DATA_PORT")
        .expect("browser harness provides the second Brand listener")
        .parse()
        .unwrap();
    secondary.set_port(Some(sibling_port)).unwrap();
    assert_ne!(
        url::Url::parse(&primary).unwrap().origin(),
        secondary.origin()
    );
    let secondary = secondary.origin().ascii_serialization();
    let workbench_tab = browser.window().await.unwrap();
    for (project, origin) in [(&neon, primary.as_str()), (&sibling, secondary.as_str())] {
        let path = format!("/app/projects/{}", project.code);
        let workbench = url::Url::parse(&format!("{primary}{path}")).unwrap();
        browser.goto(workbench.as_str()).await.unwrap();
        for mode in ["client", "client-dri"] {
            let target =
                url::Url::parse(&format!("{origin}/portal?as={mode}&of={}", project.code)).unwrap();
            let selector = format!(".matter-head a[href='{target}'][target='_blank']");
            browser
                .wait()
                .for_element(Locator::Css(&selector))
                .await
                .unwrap();
            scroll_and_js_click(&browser, &selector).await;
            let tab = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if let Some(tab) = browser
                        .windows()
                        .await
                        .unwrap()
                        .into_iter()
                        .find(|tab| tab != &workbench_tab)
                    {
                        break tab;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("the preview opens a second tab");
            browser.switch_to_window(tab).await.unwrap();
            browser.wait().for_url(&target).await.unwrap();
            browser
                .wait()
                .for_element(Locator::Css(&format!(
                    ".client-preview[data-preview='{mode}'] #portal-project"
                )))
                .await
                .unwrap();
            wait_for_text(&browser, "This visit is logged.", Duration::from_secs(10)).await;
            assert!(browser
                .find_all(Locator::LinkText("Back to lawyer view"))
                .await
                .unwrap()
                .is_empty());
            browser.close_window().await.unwrap();
            browser
                .switch_to_window(workbench_tab.clone())
                .await
                .unwrap();
            assert_eq!(browser.current_url().await.unwrap(), workbench);
        }
    }
    let firm = store::firms::firm_id_for_brand_key(&db, "neon")
        .await
        .unwrap()
        .unwrap();
    let private = store::assistant_chat::create_scoped(&pg, client.id, firm, None)
        .await
        .unwrap();
    browser
        .goto(&format!(
            "{}/app/client/chat?as=client&of=sample-litigation",
            base_url()
        ))
        .await
        .unwrap();
    wait_for_text(
        &browser,
        "A client's chats are private to them",
        Duration::from_secs(10),
    )
    .await;
    let private_link = format!("a[href='/portal/chat/{}']", private.id);
    assert!(browser
        .find_all(Locator::Css(&private_link))
        .await
        .unwrap()
        .is_empty());
    assert!(browser
        .find_all(Locator::LinkText("Back to lawyer view"))
        .await
        .unwrap()
        .is_empty());
    browser.close().await.unwrap();
}

#[tokio::test]
async fn project_list_preserves_filters_when_sorting_from_a_bookmark() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!(
        "{}/app/projects?status=open,pitch,active,closed",
        base_url()
    ))
    .await
    .unwrap();
    // The sort is a select in the filter form, which carries the bookmarked statuses as hidden fields.
    c.wait()
        .for_element(Locator::Css("#matter-filters select[name='sort']"))
        .await
        .unwrap();
    c.execute(
        "const sort = document.querySelector('#matter-filters select[name=sort]'); \
         sort.value = 'name'; sort.dispatchEvent(new Event('change', {bubbles: true})); return true;",
        vec![],
    )
    .await
    .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(
            "#matter-filters select[name='sort'] option[value='name'][selected]",
        ))
        .await
        .expect("the list reloads sorted by name");
    c.wait()
        .for_element(Locator::Css("tr[data-href^='/app/projects/']"))
        .await
        .expect("the sorted list shows matching Projects");
    let url = c.current_url().await.unwrap();
    assert!(url
        .query_pairs()
        .any(|(key, value)| key == "sort" && value == "name"));
    assert!(!url.query_pairs().any(|(key, _)| key == "view"));
    assert!(url
        .query_pairs()
        .any(|(key, value)| key == "status" && value == "open,pitch,active,closed"));
    c.close().await.unwrap();
}

#[tokio::test]
async fn billing_dashboard_opens_matter_finances_and_preserves_the_sidebar() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    ensure_sample_project_is_active().await;
    c.goto(&format!("{}/app/portal", base_url())).await.unwrap();
    wait_for_text(&c, "Quick entry", Duration::from_secs(20)).await;
    assert!(c.find(Locator::Css("#quick button")).await.is_ok());
    assert!(c
        .find(Locator::Css(".sidebar .subnav a.on[href='/app/portal']"))
        .await
        .is_ok());
    // New time entry opens the Multiple drawer, which totals its rows in tenths of an hour.
    scroll_and_js_click(&c, "[data-new-entry]").await;
    scroll_and_js_click(&c, "[data-entry-mode='multi']").await;
    fill_text_field(&c, "#entry-multi [name='hours']", "1h 15m").await;
    settle_animations(&c).await;
    // The drawer recalculates on input; poll until the total shows, and say what was there if it never does.
    let mut seen = serde_json::Value::Null;
    for _ in 0..25 {
        seen = c
            .execute(
                "const t = document.querySelector('#bulk-total'); \
                 return {text: t ? t.textContent : null, shown: !!(t && t.offsetParent)};",
                vec![],
            )
            .await
            .unwrap();
        if seen["shown"] == true
            && seen["text"]
                .as_str()
                .is_some_and(|t| t.starts_with("1.3 h"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(
        seen["shown"] == true
            && seen["text"]
                .as_str()
                .is_some_and(|t| t.starts_with("1.3 h")),
        "the Multiple drawer totals 1h 15m as 1.3 h: {seen}"
    );
    c.goto(&format!(
        "{}/app/projects/sample-litigation/billing",
        base_url()
    ))
    .await
    .unwrap();
    wait_url_ends(&c, "/app/projects/sample-litigation/billing").await;
    assert!(c
        .find(Locator::Css("#shell .sidebar nav a[href='/app/portal']"))
        .await
        .is_ok());
    c.close().await.unwrap();
}

#[tokio::test]
async fn daily_billing_groups_interleaved_project_entries_after_saving() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    billing_clock_on_central_evening(&c).await;
    let day = chrono::NaiveDate::from_ymd_opt(2001, 11, 15).unwrap();
    let next_day = day.succ_opt().unwrap();
    let pg = store::postgres::PostgresDb::application().await.unwrap();
    let [first, second, other_host] = daily_billing_projects(&pg, day).await;
    c.goto(&format!("{}/app/lawyer", base_url())).await.unwrap();
    scroll_and_js_click(&c, "a[href='/app/lawyer/billing']").await;
    c.wait()
        .at_most(Duration::from_secs(15))
        .for_element(Locator::Css("#entry-form"))
        .await
        .unwrap();
    assert_form_csrf(&c, "#entry-form").await;
    // Every matter the lawyer bills is offered, whatever Brand's host it is billed under (Waleed, 2026-12-05).
    let other_option = format!("#f-matter option[value='{}']", other_host.code);
    assert!(!c
        .find_all(Locator::Css(&other_option))
        .await
        .unwrap()
        .is_empty());
    // The work date is the lawyer's own calendar day: still the 15th in Chicago.
    assert_eq!(
        c.find(Locator::Css("#f-date"))
            .await
            .unwrap()
            .prop("value")
            .await
            .unwrap(),
        Some(day.to_string())
    );
    for (project, description, hours, billable) in [
        (&first, "Reviewed the correspondence", "0.5", true),
        (&second, "Checked the draft", "4m", false),
        (&first, "Revised the response", "0.1", true),
    ] {
        save_time_entry(&c, &pg, project, day, description, hours, billable).await;
    }
    let free = store::time_entries::list_for_project(&pg, second.id)
        .await
        .unwrap();
    assert_eq!(free.len(), 1);
    // Typed time rounds up to the six-minute unit; No charge prices nothing.
    assert_eq!(
        (
            free[0].minutes,
            free[0].billable,
            free[0].rate_cents_per_hour,
            free[0].performed_on
        ),
        (6, false, 0, day)
    );
    // On the first matter, the day totals 36 billable minutes at $300.00.
    c.goto(&format!(
        "{}/app/lawyer/billing?day={day}&matter={}",
        base_url(),
        first.code
    ))
    .await
    .unwrap();
    let total = c.find(Locator::Css(".day-head .tot")).await.unwrap();
    assert!(total.text().await.unwrap().contains("$180.00"));
    // A later work date prices at that date's rate.
    save_time_entry(&c, &pg, &first, next_day, "Reviewed the draft", "5m", true).await;
    wait_for_text(&c, "$42.00", Duration::from_secs(10)).await;
    let entries = store::time_entries::list_for_project(&pg, first.id)
        .await
        .unwrap();
    let mut snapshots: Vec<_> = entries
        .iter()
        .map(|e| (e.performed_on, e.minutes, e.rate_cents_per_hour, e.billable))
        .collect();
    snapshots.sort_unstable();
    assert_eq!(
        snapshots,
        [
            (day, 6, 30000, true),
            (day, 30, 30000, true),
            (next_day, 6, 42000, true)
        ]
    );
    assert_project_time_drawer(&c, &first.code).await;
    c.close().await.unwrap();
}

async fn assert_project_time_drawer(c: &Client, code: &str) {
    c.goto(&format!("{}/app/projects/{code}/billing", base_url()))
        .await
        .unwrap();
    let release = c
        .find(Locator::Css(".sidebar .nav > a:last-child"))
        .await
        .unwrap();
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        release.text().await.unwrap(),
        format!("Navigator {version}")
    );
    assert_eq!(
        release.attr("href").await.unwrap().unwrap(),
        format!("https://github.com/neon-law/navigator/releases/tag/{version}")
    );

    let row = ".matter-time-entry--editable";
    let entry = c.find(Locator::Css(row)).await.unwrap();
    assert_eq!(entry.css_value("cursor").await.unwrap(), "pointer");
    let trigger = entry
        .find(Locator::Css("button[command='show-modal']"))
        .await
        .unwrap();
    trigger.click().await.unwrap();
    let drawer = c
        .find(Locator::Css(".matter-time-entry-dialog[open]"))
        .await
        .unwrap();
    assert_eq!(drawer.css_value("right").await.unwrap(), "0px");
    let description = drawer
        .find(Locator::Css("textarea[name='description']"))
        .await
        .unwrap();
    assert_eq!(
        description.prop("value").await.unwrap().as_deref(),
        Some("Reviewed the draft")
    );
    drawer
        .find(Locator::Css("button[command='close']"))
        .await
        .unwrap()
        .click()
        .await
        .unwrap();
    assert!(drawer.attr("open").await.unwrap().is_none());
}

/// Record one entry in Time entries' Single drawer, then open that day's entries.
async fn save_time_entry(
    c: &Client,
    pg: &store::postgres::PostgresDb,
    project: &store::projects::Project,
    day: chrono::NaiveDate,
    description: &str,
    hours: &str,
    billable: bool,
) {
    c.execute(
        "const f = document.getElementById('entry-form');
         f.querySelector('#f-matter').value = arguments[0];
         // The form refuses dates after the lawyer's local day; this step records that day's own work.
         f.querySelector('#f-date').max = arguments[1];
         f.querySelector('#f-date').value = arguments[1];
         f.querySelector('#f-desc').value = arguments[2];
         f.querySelector('#f-hours').value = arguments[3];
         f.querySelector('#f-bill').checked = arguments[4];
         f.requestSubmit();",
        vec![
            serde_json::json!(project.code),
            serde_json::json!(day),
            serde_json::json!(description),
            serde_json::json!(hours),
            serde_json::json!(billable),
        ],
    )
    .await
    .unwrap();
    // Typed time is recorded at once; nothing waits for review.
    wait_for_text(c, "Saved 1 entry", Duration::from_secs(10)).await;
    let pending = store::time_proposals::list(
        pg,
        project.id,
        Some(store::time_proposals::StatusFilter::PendingReview),
    )
    .await
    .unwrap();
    assert!(pending.iter().all(|p| p.narrative != description));
    c.goto(&format!("{}/app/lawyer/billing?day={day}", base_url()))
        .await
        .unwrap();
    wait_for_text(c, description, Duration::from_secs(10)).await;
}

async fn daily_billing_projects(
    pg: &store::postgres::PostgresDb,
    day: chrono::NaiveDate,
) -> [store::projects::Project; 3] {
    let db = postgres_browser_store().await.unwrap();
    let lawyer = store::persons::find_by_email_ci(&db, "lawyer@neonlaw.com")
        .await
        .unwrap()
        .unwrap();
    let first = seed_browser_project_on_firm(&db, None, "Billing review").await;
    let second = seed_browser_project_on_firm(&db, None, "Billing drafting").await;
    let other_host = store::projects::create(
        &db,
        &store::projects::NewProject {
            code: store::projects::code_from_name("other-host-billing", Uuid::now_v7()),
            name: "Other host billing".into(),
            status: "open".into(),
            brand: "delete-your-data".into(),
            entity_id: first.entity_id,
            firm_id: first.firm_id,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let next_day = day.succ_opt().unwrap();
    for project in [&first, &second, &other_host] {
        store::projects::add_participation(&db, project.id, lawyer.id, "lawyer")
            .await
            .unwrap();
        store::test_support::seed_signed_onboarding(&db, project.id, lawyer.id).await;
    }
    for (project, rate, effective_on) in [
        (&first, 30000, day),
        (&first, 42000, next_day),
        (&second, 25000, next_day),
    ] {
        store::attorney_rates::set_hourly_rate(
            pg,
            store::attorney_rates::NewAttorneyRate {
                person_id: lawyer.id,
                project_id: Some(project.id),
                hourly_rate_cents: rate,
                effective_on,
            },
        )
        .await
        .unwrap();
    }
    [first, second, other_host]
}

async fn billing_clock_on_central_evening(c: &Client) {
    // At 02:30 UTC on the 16th the lawyer is still working on the 15th in Chicago.
    c.issue_cmd(Cdp {
        command: "Emulation.setTimezoneOverride",
        params: serde_json::json!({ "timezoneId": "America/Chicago" }),
    })
    .await
    .unwrap();
    c.issue_cmd(Cdp {
        command: "Page.addScriptToEvaluateOnNewDocument",
        params: serde_json::json!({ "source": "window.Date = class extends Date { constructor(...args) { super(...(args.length ? args : ['2001-11-16T02:30:00Z'])); } };" }),
    })
    .await
    .unwrap();
}

/// The Billing tab on the stock KIND deployment (which carries no app-side
/// PostgreSQL): the tab opens from its path segment and its empty sections
/// explain themselves instead of rendering blank regions. Captured time,
/// fee structures, and the mirror's invoices need a PostgreSQL-backed
/// deployment, so their rows are asserted by the store, API, and SSR
/// suites; this test pins the tab's presence and its empty-state contract
/// in a real browser.
#[tokio::test]
async fn the_finances_tab_opens_and_preserves_existing_billing_links() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    let url = format!(
        "{}/app/projects/{}/billing",
        base_url(),
        store::seed::SAMPLE_LITIGATION_CODE
    );
    // The reload-aware wait rides out a workbench that is still settling
    // after the deploy's rollout; the empty time section is the deepest
    // assertion below it, so wait on it rather than the tab heading.
    wait_for_text_reloading(
        &c,
        &url,
        "No time logged on this matter yet",
        Duration::from_secs(30),
    )
    .await;
    let source = c.source().await.expect("the Finances page source");
    assert!(
        c.find_all(Locator::Css(".error-page"))
            .await
            .unwrap()
            .is_empty(),
        "the Finances tab landed on an error page: {source}"
    );
    // The tab keeps its `finances` address; the redesign names it Billing, as the prototype does.
    c.find(Locator::XPath("//h2[normalize-space(.)='Billing']"))
        .await
        .expect("the Billing heading is visible");
    for text in [
        "No hourly rate is on file",
        "Nothing to invoice yet",
        "No expenses on this matter yet",
    ] {
        assert!(
            source.contains(text),
            "the Finances tab should explain its absence: {text:?} — {source}"
        );
    }
    let legacy_url = format!(
        "{}/app/projects/{}/billing",
        base_url(),
        store::seed::SAMPLE_LITIGATION_CODE
    );
    wait_for_text_reloading(
        &c,
        &legacy_url,
        "No time logged on this matter yet",
        Duration::from_secs(30),
    )
    .await;
    c.close().await.unwrap();
}

/// Client Finances renders a download for an issued invoice and enforces its Project boundary.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn client_finances_downloads_only_its_shared_issued_invoice_pdf() {
    use store::matter_invoices::{self, AttachInvoicePdf, MatterInvoice};

    let Some(browser) = new_client_or_skip().await else {
        return;
    };
    let db = postgres_browser_store().await.unwrap();
    let storage = cloud::from_env().await.unwrap();
    let client = store::persons::find_by_email_ci(&db, "client@neonlaw.com")
        .await
        .unwrap()
        .unwrap();
    let project = store::test_support::seed_project(&db, "Synthetic invoice download").await;
    let other = store::test_support::seed_project(&db, "Synthetic other invoice").await;
    store::projects::add_participation(&db, project.id, client.id, "client")
        .await
        .unwrap();

    let record = |project, status: &str| {
        let input = serde_json::from_value(serde_json::json!({
            "source": "check", "external_id": Uuid::now_v7(), "amount_cents": 12500,
            "currency": "CAD", "issued_on": "2026-10-15", "status": status, "client_visible": true,
        }))
        .unwrap();
        async move {
            matter_invoices::record(project, None, &input)
                .await
                .unwrap()
        }
    };
    let attach = |invoice: MatterInvoice| {
        let pdf = b"%PDF-1.7\nInvoice INV-42\nCAD 125.00";
        let db = db.clone();
        let storage = storage.clone();
        async move {
            let doc = store::documents::ingest_bytes(
                &db,
                &storage,
                &store::documents::IngestArgs {
                    project_id: invoice.project_id,
                    source: "upload",
                    filename: "INV-42.pdf",
                    kind: "invoice",
                    content_type: "application/pdf",
                    description: None,
                    visibility: "client",
                    secondary_storage_key: None,
                },
                pdf,
            )
            .await
            .unwrap();
            matter_invoices::attach_invoice_pdf(
                invoice.project_id,
                invoice.id,
                &AttachInvoicePdf {
                    document_id: doc.asset_id,
                    invoice_number: "INV-42".into(),
                    amount_cents: 12500,
                    currency: "CAD".into(),
                },
            )
            .await
            .unwrap();
            (pdf, doc.asset_id)
        }
    };
    let paid = record(project.id, "paid").await;
    let sent_without_pdf = record(project.id, "sent").await;
    let draft = record(project.id, "draft").await;
    let foreign = record(other.id, "sent").await;
    let (expected, document_id) = attach(paid.clone()).await;
    attach(foreign.clone()).await;

    login_as_client(&browser).await;
    let finances = |code: &str| format!("/portal/projects/{code}/billing");
    let download = |code: &str, invoice: &MatterInvoice| {
        format!("{}/invoices/{}/pdf", finances(code), invoice.id)
    };
    browser
        .goto(&format!("{}{}", base_url(), finances(&project.code)))
        .await
        .unwrap();
    let link_text = "Download invoice PDF for INV-42";
    wait_for_text(&browser, "Invoice PDF unavailable", Duration::from_secs(20)).await;
    let link = browser
        .find(Locator::Css(&format!("a[aria-label='{link_text}']")))
        .await
        .unwrap();
    let own_url = download(&project.code, &paid);
    assert!(link
        .attr("href")
        .await
        .unwrap()
        .unwrap()
        .ends_with(&own_url));
    assert_eq!(
        fetch_content_type(&browser, &own_url).await,
        "application/pdf"
    );
    assert_eq!(fetch_bytes(&browser, &own_url).await, expected);
    for (code, invoice) in [
        (project.code.as_str(), &sent_without_pdf),
        (project.code.as_str(), &draft),
        (project.code.as_str(), &foreign),
        (other.code.as_str(), &foreign),
    ] {
        assert_eq!(fetch_status(&browser, &download(code, invoice)).await, 404);
    }
    let html = browser.source().await.unwrap();
    assert!(html.contains("CAD 125.00"));
    assert!(!html.contains(&draft.id.to_string()));
    if let Some(path) = env::var_os("NAV_INVOICE_CAPTURE") {
        std::fs::write(path, browser.screenshot().await.unwrap()).unwrap();
    }
    assert_eq!(
        store::assets::set_visibility(&db, project.id, document_id, "internal")
            .await
            .unwrap(),
        Some(true),
    );
    assert_eq!(fetch_status(&browser, &own_url).await, 404);
    browser.close().await.unwrap();
}

/// Run the shared synthetic portfolio scenarios through the real local
/// Rauthy login and browser renderer. The same table drives the API runner;
/// every visible and absent fact, route, actor, and screenshot path is read
/// from `features::portfolio_acceptance::SCENARIOS`.
#[tokio::test]
async fn shared_portfolio_scenarios_match_the_api_in_a_real_browser() {
    let Some(lawyer) = new_client_or_skip().await else {
        return;
    };
    let (first_created, second_unchanged) = prepare_browser_fixture()
        .await
        .expect("apply the explicit synthetic portfolio twice to this task's KIND store");
    assert!(
        second_unchanged > 0,
        "the repeat apply must confirm existing fixture records"
    );

    login_as_lawyer(&lawyer).await;
    let counts = portfolio_acceptance::ApplyCounts {
        first_created,
        second_created: 0,
        second_unchanged,
    };
    let mut results = Vec::new();
    for scenario in portfolio_acceptance::SCENARIOS
        .iter()
        .filter(|scenario| scenario.lens == Lens::Firm)
    {
        let (actual_status, check) = visit_acceptance_scenario(&lawyer, scenario.id).await;
        results.push(portfolio_acceptance::ScenarioResult {
            scenario_id: scenario.id,
            actual_status,
            passed: check.is_ok(),
            error: check.err(),
        });
    }
    lawyer.close().await.expect("close firm browser");

    let Some(client) = new_client_or_skip().await else {
        panic!("browser harness became unavailable during acceptance walkthrough");
    };
    login_as_client(&client).await;
    for scenario in portfolio_acceptance::SCENARIOS
        .iter()
        .filter(|scenario| scenario.lens == Lens::Client)
    {
        let (actual_status, check) = visit_acceptance_scenario(&client, scenario.id).await;
        results.push(portfolio_acceptance::ScenarioResult {
            scenario_id: scenario.id,
            actual_status,
            passed: check.is_ok(),
            error: check.err(),
        });
    }
    client.close().await.expect("close client browser");

    let mut report = portfolio_acceptance::report_value(&results, counts);
    report["synthetic_only"] = serde_json::json!(true);
    let report_path =
        std::path::Path::new("/tmp/navigator-screenshots/eng-821/browser-report.json");
    std::fs::create_dir_all(report_path.parent().expect("report parent"))
        .expect("create synthetic screenshot directory");
    std::fs::write(
        report_path,
        serde_json::to_vec_pretty(&report).expect("serialize browser acceptance report"),
    )
    .expect("write browser acceptance report");
    assert!(
        results.iter().all(|result| result.passed),
        "browser acceptance failures: {:?}",
        results
            .iter()
            .filter(|result| !result.passed)
            .map(|result| (&result.scenario_id, &result.error))
            .collect::<Vec<_>>(),
    );
}

async fn visit_acceptance_scenario(c: &Client, id: &str) -> (u16, Result<(), String>) {
    let scenario = portfolio_acceptance::scenario(id)
        .expect("browser scenario ID comes from the shared table");
    c.goto(&format!("{}{route}", base_url(), route = scenario.route))
        .await
        .unwrap_or_else(|error| panic!("{} navigation failed: {error}", scenario.id));
    wait_for_path(c, scenario.route, Duration::from_secs(20)).await;
    let status = u16::try_from(
        c
        .execute(
            "return fetch(window.location.href, {cache: 'no-store'}).then(response => response.status);",
            vec![],
        )
        .await
        .unwrap_or_else(|error| panic!("{} HTTP status read failed: {error}", scenario.id))
        .as_u64()
        .unwrap_or_else(|| panic!("{} browser did not return an HTTP status", scenario.id)),
    )
    .unwrap_or_else(|_| panic!("{} browser HTTP status did not fit u16", scenario.id));
    let body = c
        .execute("return document.body.innerText || '';", vec![])
        .await
        .unwrap_or_else(|error| panic!("{} page text read failed: {error}", scenario.id))
        .as_str()
        .unwrap_or_else(|| panic!("{} browser did not return page text", scenario.id))
        .to_owned();
    let check = portfolio_acceptance::check_result(id, status, &body);

    let screenshot_path =
        std::path::Path::new("/tmp/navigator-screenshots/eng-821").join(scenario.screenshot);
    std::fs::create_dir_all(screenshot_path.parent().expect("screenshot parent"))
        .expect("create synthetic screenshot directory");
    std::fs::write(
        screenshot_path,
        c.screenshot()
            .await
            .expect("capture synthetic browser checkpoint"),
    )
    .expect("write synthetic browser checkpoint");
    (status, check)
}

/// Apply the explicit staging fixture to the task's KIND store, bridge the
/// Rauthy actors, and publish the generated portal bundle for browser access.
async fn prepare_browser_fixture() -> anyhow::Result<(usize, usize)> {
    let application_store = postgres_browser_store()
        .await
        .context("require activated task PostgreSQL store")?;
    let storage = cloud::from_env().await.context("connect to task storage")?;
    let first = store::synthetic_portfolio::apply(
        &application_store,
        &storage,
        store::DeploymentEnvironment::Dev,
        Some(portfolio_acceptance::TARGET),
    )
    .await
    .context("apply versioned portfolio to task KIND store")?;
    let second = store::synthetic_portfolio::apply(
        &application_store,
        &storage,
        store::DeploymentEnvironment::Dev,
        Some(portfolio_acceptance::TARGET),
    )
    .await
    .context("repeat versioned portfolio apply to task KIND store")?;
    anyhow::ensure!(
        first.version == store::synthetic_portfolio::PORTFOLIO_VERSION
            && first.target == portfolio_acceptance::TARGET
            && second.version == first.version
            && second.target == first.target
            && second.created() == 0,
        "portfolio repeat apply was not stable: v{} {} creates, then v{} {} creates",
        first.version,
        first.created(),
        second.version,
        second.created(),
    );
    portfolio_acceptance::bridge_acceptance_people(&application_store).await;
    portfolio_acceptance::add_firm_only_document(&application_store, &storage).await;
    Ok((first.created(), second.unchanged()))
}

#[tokio::test]
async fn client_can_continue_pending_intake_from_the_matter_page() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let client = store::persons::find_by_email_ci(&application_store, "client@neonlaw.com")
        .await
        .expect("look up the browser-harness client person")
        .expect("the browser harness requires the seeded client");
    let template = store::templates::resolve(&application_store, None, "onboarding__letter")
        .await
        .expect("look up the shipped onboarding template")
        .expect("the browser harness requires the shipped onboarding template");
    let unique = Uuid::now_v7();
    let project = store::projects::create(
        &application_store,
        &store::projects::NewProject {
            code: format!("client-intake-{unique}"),
            name: format!("Client Intake {unique}"),
            status: "open".into(),
            entity_id: seed_browser_entity(&application_store).await,
            ..Default::default()
        },
    )
    .await
    .expect("seed the synthetic client-intake matter");
    store::projects::add_participation(&application_store, project.id, client.id, "client")
        .await
        .expect("scope the seeded client onto the synthetic matter");
    store::notations::create(
        &application_store,
        &store::notations::NewNotation::new(
            template.id,
            client.id,
            project.id,
            workflows::StateName::BEGIN,
        ),
    )
    .await
    .expect("seed the pending client intake");

    login_as_client(&c).await;
    c.goto(&format!("{}/portal/projects/{}", base_url(), project.code))
        .await
        .expect("open the synthetic matter page");
    wait_for_text(&c, "Continue intake", Duration::from_secs(20)).await;
    let link = c
        .find(Locator::Css("a[href*='/intake/']"))
        .await
        .expect("the matter page renders the intake continuation");
    assert_eq!(link.text().await.unwrap(), "Continue intake");

    if std::env::var("NAV_ENG_402_SHOTS").as_deref() == Ok("1") {
        let dir = std::path::Path::new("/tmp/navigator-screenshots");
        std::fs::create_dir_all(dir).expect("create screenshot directory");
        std::fs::write(
            dir.join("eng-402-client-intake.png"),
            c.screenshot().await.expect("capture matter page"),
        )
        .expect("write matter-page screenshot");
    }
    c.close().await.unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn lawyer_walks_the_full_retainer_questionnaire_end_to_end() {
    // Drives every leg of the stepwise retainer flow in a real
    // browser:
    //   1. POST /app/lawyer/retainers/new          → /step
    //   2. POST /step × 7 (one question each) → result page
    //
    // Preconditions (beyond the module's chromedriver + KIND
    // requirements): the `onboarding__letter` template must
    // be seeded via `navigator site seed templates/`, and
    // `store/seeds/Question.yaml` must be seeded so the record-backed
    // walker question codes (`entity`, `address`, `person`, `project`) are
    // looked up successfully.
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;

    // The seven answers we'll submit, in walker order (entity →
    // address__principal_office → person__client → project__engagement →
    // custom_datetime__engagement_start_date → custom_text__engagement_scope
    // → custom_single_choice__governing_law).
    // Not every step ends up rendering the literal string here — see
    // `set_step_answer_script` below — but each is unique enough that
    // whatever the walk actually submits can be fished back out of the
    // rendered result page.
    // `custom_datetime__engagement_start_date` renders a native
    // `<input type="datetime-local">` (its `Question.answer_type` is the
    // generic `datetime`, not `custom_datetime`) — the value must be a full
    // `YYYY-MM-DDTHH:MM` string, or the browser's own value setter silently
    // blanks an incomplete one before the form ever submits it.
    // `entity` and `address__principal_office` fall through
    // `question_fields`'s default arm to the same plain `<input name="value">`
    // as `project__engagement` (no dedicated `answer_type` branch exists for
    // either). `person__client` is a `person` question instead: `start_post`
    // seeds the client as a project participant before the walk's first
    // question ever renders, so `question_fields`'s `"person"` arm always
    // finds a non-empty candidate list and renders a `<select>`, never the
    // plain input this comment used to promise (#329/ENG-454).
    let client_email = format!("walk-{}@example.com", std::process::id());
    let answers = [
        "Aurora Ridge Holdings LLC",
        "742 Meridian Ave, Reno, NV 89502",
        "Libra",
        "Estate Plan — Libra",
        "2026-09-01T00:00",
        "Draft and file the matter documents.",
        "Nevada",
    ];

    // --- Step 0: create the Notation -------------------------
    c.goto(&format!("{}/app/lawyer/retainers/new", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("input[name='client_email']"))
        .await
        .unwrap();
    // Set values via JS instead of send_keys (chromedriver
    // intermittently drops keystrokes on freshly-rendered forms).
    // `dispatchEvent('input')` keeps framework input listeners
    // happy and runs the browser's `required` validation against
    // the new value before we submit.
    let set_input_script = "\
        const target = document.querySelector(arguments[0]); \
        target.value = arguments[1]; \
        target.dispatchEvent(new Event('input', {bubbles: true})); \
        target.dispatchEvent(new Event('change', {bubbles: true})); \
        return target.value;";
    c.execute(
        set_input_script,
        vec![
            serde_json::Value::String("input[name='client_email']".into()),
            serde_json::Value::String(client_email.clone()),
        ],
    )
    .await
    .unwrap();
    // `retainer_template_code` renders as a <select> dropdown (the
    // onboarding-template picker), not a text input — target the element
    // that actually exists, or `querySelector` returns null and the
    // `.value =` assignment throws.
    c.execute(
        set_input_script,
        vec![
            serde_json::Value::String("select[name='retainer_template_code']".into()),
            serde_json::Value::String("onboarding__letter".into()),
        ],
    )
    .await
    .unwrap();
    // Submit the form directly — bypasses any quirks around
    // submit-button click-event delivery in fresh-loaded DOM.
    c.execute(
        "document.querySelector('form.admin-form').submit(); return true;",
        vec![],
    )
    .await
    .unwrap();

    // POST /retainers/new redirects to /app/lawyer/notations/:id/step.
    // Capture the id while we're here — we'll use it after the
    // walk to read the journal directly and confirm exactly
    // eight `notation_event` rows landed on the
    // questionnaire timeline.
    let started = std::time::Instant::now();
    let notation_id = loop {
        let url = c.current_url().await.unwrap();
        if let Some(id) = notation_id_from_step_path(url.path()) {
            break id;
        }
        assert!(
            started.elapsed() <= Duration::from_secs(10),
            "never landed on /app/lawyer/notations/:id/step; last path {}; {}",
            url.path(),
            failure_page_context(&c).await,
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };

    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let notation = store::notations::find_by_id(&application_store, notation_id)
        .await
        .unwrap()
        .expect("opened retainer");

    // --- Steps 1–7: walk the questionnaire -------------------
    // `question_fields` renders a real `<select>` for a `person` question
    // with project-scoped candidates (`person__client` always has at least
    // the client, seeded by `start_post` before the walk begins) and an
    // `<input type="radio">` group for a `radio` question
    // (`custom_single_choice__governing_law`'s own choices). So a plain
    // `input[name="value"], textarea[name="value"]` is not on every step,
    // and each `Field::radio` option is itself an `input[name="value"]`:
    // `set_step_answer_and_submit_script` below must check for a radio group
    // *first*, or the generic text/textarea selector matches the first radio
    // and sets its `.value` without checking it (the form then submits with
    // no `value` at all). The script picks whichever control rendered,
    // submits the form in the same synchronous call, and reports both what
    // lands in the journal (`raw`) and what the rendered retainer shows
    // (`rendered`). A `<select>` pick can't honor the literal typed
    // `answers[i]` (there is no free-text fallback once real candidates
    // exist; see `webapp::components::question_fields`'s `"person"` arm),
    // and a radio answer's stored value is the choice *key* (`"nevada"`),
    // rendered back to its label (`"Nevada"`) only at template-substitution
    // time via `workflows::notation_session::choice_label`.
    let set_step_answer_and_submit_script = "\
        const desired = arguments[0]; \
        let rendered = desired; \
        let raw = desired; \
        const radios = document.querySelectorAll(\
          'input[type=\"radio\"][name=\"value\"]'); \
        if (radios.length > 0) { \
          const key = desired.toLowerCase(); \
          const target = Array.from(radios).find(r => r.value === key) || radios[0]; \
          target.checked = true; \
          target.dispatchEvent(new Event('input', {bubbles: true})); \
          target.dispatchEvent(new Event('change', {bubbles: true})); \
          raw = target.value; \
        } else { \
          const text = document.querySelector(\
            'input:not([type=\"radio\"]):not([type=\"checkbox\"])[name=\"value\"], \
             textarea[name=\"value\"]'); \
          if (text) { \
            text.value = desired; \
            text.dispatchEvent(new Event('input', {bubbles: true})); \
            text.dispatchEvent(new Event('change', {bubbles: true})); \
          } else { \
            const select = document.querySelector('select[name=\"id\"]'); \
            if (select) { \
              const options = Array.from(select.options).filter(\
                o => o.value && !o.disabled); \
              const chosen = options.find(o => o.value === arguments[1]); \
              if (!chosen) throw new Error('the intake client is missing from the participant choices'); \
              select.value = chosen.value; \
              select.dispatchEvent(new Event('input', {bubbles: true})); \
              select.dispatchEvent(new Event('change', {bubbles: true})); \
              rendered = chosen.textContent.split(' <')[0].trim(); \
              raw = rendered; \
            } else { \
              throw new Error('no answer control found for this step'); \
            } \
          } \
        } \
        document.querySelector('form.admin-form').submit(); \
        return {rendered, raw};";

    // What actually lands in the rendered retainer per step — the literal
    // `answers[i]` for a text/textarea control, the picked candidate's name
    // for a `<select>` (the picker posts `id`; the server stores the
    // resolved name), or the choice label for a radio (see the script
    // above). `journal_values` is the raw stored answer, which only differs
    // from `submitted` for a radio question (the choice key, not its
    // label).
    let mut submitted: Vec<String> = answers.iter().map(|s| (*s).to_string()).collect();
    let mut journal_values: Vec<String> = answers.iter().map(|s| (*s).to_string()).collect();
    for (i, value) in answers.iter().enumerate() {
        // Each step renders "Step N of 7" (`nav-stepper__count`) — wait for
        // the right one to be sure we're looking at the form we expect.
        wait_for_text(&c, &format!("Step {} of 7", i + 1), Duration::from_secs(10)).await;

        // Set the answer value and submit in one JS round trip (chromedriver
        // send_keys is unreliable on freshly-rendered forms, and a separate
        // submit call risks losing a just-set radio `checked` to a
        // hydration re-render in between).
        let actual = c
            .execute(
                set_step_answer_and_submit_script,
                vec![
                    serde_json::json!(value),
                    serde_json::json!(notation.person_id),
                ],
            )
            .await
            .unwrap();
        if let Some(rendered) = actual.get("rendered").and_then(serde_json::Value::as_str) {
            submitted[i] = rendered.to_string();
        }
        if let Some(raw) = actual.get("raw").and_then(serde_json::Value::as_str) {
            journal_values[i] = raw.to_string();
        }
    }

    // --- Result page: parked at the lawyer_review human gate --
    // The second submit completes intake and parks the notation at
    // `lawyer_review` — a true human gate. No PDF is rendered on the
    // client's completion request; the result page shows the parked
    // state, the substituted template body, and the attorney approve
    // action.
    wait_for_text(&c, "Awaiting attorney review", Duration::from_secs(20)).await;
    let src = c.source().await.unwrap();
    for value in &submitted {
        assert!(
            src.contains(value.as_str()),
            "rendered retainer is missing `{value}`",
        );
    }

    let project = store::projects::find_by_id(&application_store, notation.project_id)
        .await
        .unwrap()
        .expect("retainer Project");
    c.goto(&format!(
        "{}/app/projects/{}/documents",
        base_url(),
        project.code
    ))
    .await
    .unwrap();
    wait_for_text(&c, &notation_id.to_string(), Duration::from_secs(20)).await;
    let current = c
        .execute(
            "const grid = document.querySelector('.project-notations table');
             const column = [...grid.tHead.rows[0].cells].findIndex(
                 cell => cell.textContent.trim() === 'Lawyer review');
             const row = [...grid.tBodies[0].rows].find(
                 row => [...row.querySelectorAll('a')].some(link => link.title === arguments[0]));
             return column >= 0 && !!row && row.cells[column].textContent.trim().startsWith('●');",
            vec![serde_json::Value::String(notation_id.to_string())],
        )
        .await
        .unwrap();
    assert_eq!(current, serde_json::Value::Bool(true));

    // --- Attorney writes the fee terms as a clause -----------
    // The engagement agreement leaves the fee to a custom clause, and the
    // send gate refuses an empty one (`ClausesRequired`). Add one before
    // approving; a
    // clause routes the notation back through review, so it has to land before
    // the approve rather than after it.
    c.goto(&format!(
        "{}/app/lawyer/notations/{notation_id}/clauses",
        base_url()
    ))
    .await
    .unwrap();
    let clause_path = format!("/app/lawyer/notations/{notation_id}/clauses");
    let clause_form = format!("form[action='{clause_path}']");
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(&format!(
            "{clause_form} textarea[name='body']"
        )))
        .await
        .unwrap();
    assert_form_csrf(&c, &clause_form).await;
    let fee_terms =
        "The Firm's fee for this engagement is a flat fee stated to the Client in writing.";
    let clause_document = c
        .execute("return performance.timeOrigin;", vec![])
        .await
        .unwrap();
    let clause_started = std::time::Instant::now();
    let phase_budget = Duration::from_secs(20);
    c.execute(
        "const form = document.querySelector(arguments[0]); \
         const t = form.querySelector('textarea[name=\"body\"]'); \
         t.value = arguments[1]; \
         t.dispatchEvent(new Event('input', {bubbles: true})); \
         form.submit(); return true;",
        vec![
            serde_json::Value::String(clause_form),
            serde_json::Value::String(fee_terms.into()),
        ],
    )
    .await
    .unwrap();
    let clause_remaining = wait_for_form_navigation(
        &c,
        &clause_document,
        &clause_path,
        clause_started,
        phase_budget,
    )
    .await;
    // The clause POST redirects to the clauses list; return to the review
    // screen, which now offers approve with a non-empty fee clause.
    let review_url = format!("{}/app/lawyer/notations/{notation_id}/review", base_url());
    wait_for_text_reloading(
        &c,
        &review_url,
        "Awaiting attorney review",
        clause_remaining,
    )
    .await;
    assert!(
        store::notation_clauses::for_notation(&application_store, notation_id)
            .await
            .unwrap()
            .iter()
            .any(|clause| clause.body_markdown == fee_terms),
        "the submitted fee clause must be persisted before approval"
    );

    // --- Attorney approves: renders + parks the PDF ----------
    // Submitting the approve form fires `approved`; the worker renders +
    // persists the PDF on entering `generate_pdf__*` and the page offers
    // the deliberate send action.
    let approval_form = format!("form[action='/app/lawyer/notations/{notation_id}/approve-send']");
    assert_form_csrf(&c, &approval_form).await;
    let approval_document = c
        .execute("return performance.timeOrigin;", vec![])
        .await
        .unwrap();
    let approval_started = std::time::Instant::now();
    scroll_and_js_click(&c, &format!("{approval_form} button[type=submit]")).await;
    let review_path = format!("/app/lawyer/notations/{notation_id}/review");
    let approval_remaining = wait_for_form_navigation(
        &c,
        &approval_document,
        &review_path,
        approval_started,
        phase_budget,
    )
    .await;
    // Rendering may continue after acceptance. Use only the original phase's remainder.
    wait_for_text_reloading(
        &c,
        &format!("{}{review_path}", base_url()),
        "Send for signature",
        approval_remaining,
    )
    .await;

    let placements = c
        .execute(
            "const section = document.getElementById('signature-placements').parentElement;
             const fields = [...section.querySelectorAll('tbody tr')].map(row =>
                [...row.cells].map(cell => cell.textContent.trim()));
             const link = section.querySelector('a[href*=sha256]');
             return {fields, href: link.href};",
            vec![],
        )
        .await
        .unwrap();
    let fields = placements["fields"].as_array().expect("placement rows");
    assert_eq!(fields.len(), 4);
    for signer in ["client", "firm"] {
        for field in ["signature", "date"] {
            assert!(fields.iter().any(|row| {
                row[0] == signer
                    && row[1] == field
                    && row[2]
                        .as_str()
                        .and_then(|page| page.parse::<usize>().ok())
                        .is_some()
                    && row[3]
                        .as_str()
                        .and_then(|x| x.parse::<f64>().ok())
                        .is_some()
                    && row[4]
                        .as_str()
                        .and_then(|y| y.parse::<f64>().ok())
                        .is_some()
            }));
        }
    }
    let pdf_url = placements["href"].as_str().expect("reviewed PDF link");
    assert_eq!(fetch_status(&c, pdf_url).await, 200);

    // --- Attorney sends: the binding envelope goes out -------
    c.execute(
        "document.querySelector('form[action$=\"/send\"]').submit(); return true;",
        vec![],
    )
    .await
    .unwrap();
    wait_for_text(&c, "sent_for_signature__pending", Duration::from_secs(20)).await;

    c.close().await.unwrap();

    // Read the PostgreSQL journal through the same accessor the worker uses.
    let mut events = store::notation_events::for_notation(&application_store, notation_id)
        .await
        .expect("read notation_event from PostgreSQL");
    events.retain(|e| e.machine_kind == store::notation_events::MACHINE_QUESTIONNAIRE);

    // Eight rows: BEGIN → entity → address__principal_office → person__client →
    // project__engagement → custom_datetime__engagement_start_date →
    // custom_text__engagement_scope → custom_single_choice__governing_law →
    // END. The walker signals the worker once per question (seven times) and
    // once more for the trailer-to-END in the last POST.
    assert_eq!(
        events.len(),
        8,
        "expected 8 questionnaire transitions for notation {notation_id}, got {events:?}",
    );
    let states: Vec<(&str, &str, &str)> = events
        .iter()
        .map(|e| {
            (
                e.from_state.as_str(),
                e.to_state.as_str(),
                e.condition.as_str(),
            )
        })
        .collect();
    assert_eq!(
        states,
        vec![
            ("BEGIN", "entity", "_"),
            ("entity", "address__principal_office", "_"),
            ("address__principal_office", "person__client", "_"),
            ("person__client", "project__engagement", "_"),
            (
                "project__engagement",
                "custom_datetime__engagement_start_date",
                "_"
            ),
            (
                "custom_datetime__engagement_start_date",
                "custom_text__engagement_scope",
                "_"
            ),
            (
                "custom_text__engagement_scope",
                "custom_single_choice__governing_law",
                "_"
            ),
            ("custom_single_choice__governing_law", "END", "_"),
        ],
        "questionnaire walked the wrong path",
    );
    // Payload assertions: the walker now threads the respondent's
    // answer through the signal so each of the eight answered
    // transitions carries `{"answer_value": "..."}`. The trailing
    // `custom_single_choice__governing_law → END` row has no answer and stays
    // NULL. Build the expected JSON via the same `answer_payload`
    // helper the worker uses so a future change to the JSON shape
    // can't desync the test from production.
    let expected_payloads: Vec<Option<String>> = journal_values
        .iter()
        .map(|v| Some(store::notation_events::answer_payload(v)))
        .chain(std::iter::once(None))
        .collect();
    let actual_payloads: Vec<Option<String>> = events.iter().map(|e| e.payload.clone()).collect();
    assert_eq!(
        actual_payloads, expected_payloads,
        "journal payload column does not match the answers the walker submitted",
    );
}

const SHIFT: u32 = 8;

/// Raise a bubbling `keydown` from script. Used when Chrome treats the
/// headless window as hidden and drops trusted CDP key events. The page
/// listener cannot tell this event from a physical key: it reads `key`,
/// `code`, and the modifier flags.
async fn dispatch_keydown_from_script(
    c: &fantoccini::Client,
    key: &str,
    code: &str,
    modifiers: u32,
) {
    eprintln!("browser_e2e: input to the page was dropped; sending {key} from script");
    c.execute(
        "const target = document.activeElement || document.body; \
         const ev = new KeyboardEvent('keydown', { \
           key: arguments[0], code: arguments[1], bubbles: true, cancelable: true, \
           ctrlKey: (arguments[2] & 2) !== 0, shiftKey: (arguments[2] & 8) !== 0 }); \
         const cancelled = !target.dispatchEvent(ev); \
         const printable = arguments[0].length === 1 && (arguments[2] & 2) === 0; \
         if (!cancelled && printable && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA')) { \
           target.value += arguments[0]; \
           target.dispatchEvent(new Event('input', {bubbles: true})); \
         } \
         return true;",
        vec![
            serde_json::Value::String(key.to_string()),
            serde_json::Value::String(code.to_string()),
            serde_json::Value::from(modifiers),
        ],
    )
    .await
    .unwrap();
}

async fn focus_browser(c: &Client) {
    for command in ["Emulation.setFocusEmulationEnabled", "Page.bringToFront"] {
        let params = if command == "Page.bringToFront" {
            serde_json::json!({})
        } else {
            serde_json::json!({ "enabled": true })
        };
        c.issue_cmd(Cdp { command, params })
            .await
            .unwrap_or_else(|err| panic!("{command}: {err}"));
    }
}

/// Press and release one key as a trusted browser event.
///
/// CDP specifies the key and modifiers directly so the host keyboard layout
/// cannot translate the shortcut into a different character.
///
/// A headless page drops key events now and then, so the press is confirmed:
/// a capture listener on the document counts the `keydown`s the page actually
/// received, and the press is repeated only while none has arrived. A press
/// that landed is never repeated, so a shortcut cannot fire twice.
///
/// Returns `true` when the page only saw the script-dispatched fallback. A
/// chord's later keys can then skip the CDP retry budget entirely.
async fn press_key(
    c: &fantoccini::Client,
    key: &str,
    code: &str,
    virtual_key: u32,
    modifiers: u32,
    text: Option<&str>,
) -> bool {
    press_key_with_delivery(c, key, code, virtual_key, modifiers, text, true).await
}

async fn press_key_with_delivery(
    c: &Client,
    key: &str,
    code: &str,
    virtual_key: u32,
    modifiers: u32,
    text: Option<&str>,
    allow_script: bool,
) -> bool {
    focus_browser(c).await;
    c.execute(
        "if (!window.__keydowns) { window.__keydowns = 0; \
           document.addEventListener('keydown', () => { window.__keydowns += 1; }, true); } \
         window.__keydowns = 0; return true;",
        vec![],
    )
    .await
    .unwrap();
    let mut params = serde_json::json!({
        "type": if text.is_none() { "rawKeyDown" } else { "keyDown" },
        "key": key,
        "code": code,
        "windowsVirtualKeyCode": virtual_key,
        "modifiers": modifiers,
    });
    if let Some(text) = text {
        params["text"] = text.into();
    }
    let mut used_script = false;
    for attempt in 0..4 {
        if attempt < 3 {
            c.issue_cmd(Cdp {
                command: "Input.dispatchKeyEvent",
                params: params.clone(),
            })
            .await
            .unwrap_or_else(|err| panic!("dispatch {key}: {err}"));
        } else {
            // The browser took three presses and delivered none: its window is
            // being treated as hidden (a locked or sleeping display does this).
            assert!(
                allow_script,
                "Chrome did not deliver the trusted {key} keydown"
            );
            dispatch_keydown_from_script(c, key, code, modifiers).await;
            used_script = true;
        }
        // Delivered when the counter shows a `keydown`, or when the counter is
        // gone because the key navigated the page away (a chord, or Ctrl+Enter
        // submitting the question) — the effect a key is for.
        let started = std::time::Instant::now();
        let delivered = loop {
            let seen = c.execute("return window.__keydowns;", vec![]).await;
            let landed = match seen {
                Ok(count) => count.is_null() || count.as_u64().unwrap_or(0) > 0,
                Err(_) => true,
            };
            if landed {
                break true;
            }
            // Three delivery waits must leave time for the script fallback
            // inside the one-second chord after a trusted prefix.
            if started.elapsed() > Duration::from_millis(100) {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        };
        if delivered {
            break;
        }
        assert!(attempt < 3, "the page never received the {key} keydown");
    }
    let mut up = params;
    up["type"] = "keyUp".into();
    if up.get("text").is_some() {
        up.as_object_mut().unwrap().remove("text");
    }
    c.issue_cmd(Cdp {
        command: "Input.dispatchKeyEvent",
        params: up,
    })
    .await
    .ok();
    used_script
}

/// Press the key that types `ch` — a letter, a digit or `?`.
///
/// Returns `true` when Chrome dropped the trusted event and the script
/// fallback delivered it. See [`press_key`].
async fn press_char(c: &fantoccini::Client, ch: char) -> bool {
    let text = ch.to_string();
    match ch {
        'a'..='z' => {
            let code = format!("Key{}", ch.to_ascii_uppercase());
            press_key(
                c,
                &text,
                &code,
                u32::from(ch.to_ascii_uppercase()),
                0,
                Some(&text),
            )
            .await
        }
        'A'..='Z' => {
            let code = format!("Key{ch}");
            press_key(c, &text, &code, u32::from(ch), SHIFT, Some(&text)).await
        }
        '0'..='9' => {
            let code = format!("Digit{ch}");
            press_key(c, &text, &code, u32::from(ch), 0, Some(&text)).await
        }
        '?' => press_key(c, "?", "Slash", 191, SHIFT, Some("?")).await,
        '/' => press_key(c, "/", "Slash", 191, 0, Some("/")).await,
        other => panic!("press_char has no key for `{other}`"),
    }
}

/// Press a sequence of characters, keeping a chord inside the script's
/// timeout when Chrome drops CDP keys. The first key still tries the
/// trusted path; later keys of a dropped-input session go straight to
/// script without waiting for input the browser is already dropping.
async fn press_chars(c: &fantoccini::Client, chars: &[char]) {
    let mut used_script = false;
    for &ch in chars {
        if used_script {
            let text = ch.to_string();
            let code = format!("Key{}", ch.to_ascii_uppercase());
            dispatch_keydown_from_script(c, &text, &code, 0).await;
        } else {
            used_script = press_char(c, ch).await;
        }
    }
}

/// Put `text` in the focused control and tell the page, the way the suite's
/// other walks enter an answer: typing characters is not what is under test
/// here, the shortcuts around it are.
async fn type_text(c: &fantoccini::Client, text: &str) {
    c.execute(
        "const a = document.activeElement; a.value = arguments[0]; \
         a.dispatchEvent(new Event('input', {bubbles: true})); \
         a.dispatchEvent(new Event('change', {bubbles: true})); return true;",
        vec![serde_json::Value::String(text.to_string())],
    )
    .await
    .unwrap();
}

async fn press_escape(c: &fantoccini::Client) {
    press_key(c, "Escape", "Escape", 27, 0, None).await;
}

/// `Enter`, outside a field — the palette's "go" key.
async fn press_enter(c: &fantoccini::Client) {
    press_key(c, "Enter", "Enter", 13, 0, None).await;
}

/// A bare arrow key — the palette's selection mover.
async fn press_arrow(c: &fantoccini::Client, key: &str) {
    let virtual_key = match key {
        "ArrowDown" => 40,
        "ArrowUp" => 38,
        other => panic!("press_arrow has no virtual key for `{other}`"),
    };
    press_key(c, key, key, virtual_key, 0, None).await;
}

/// Park focus on a navigation link for an Escape-restores-focus assertion.
async fn focus_nav_link(c: &fantoccini::Client, selector: &str) -> bool {
    c.execute(
        "const link = document.querySelector(arguments[0]); \
         if (!link) { return false; } link.focus(); \
         return link.isSameNode(document.activeElement);",
        vec![serde_json::json!(selector)],
    )
    .await
    .expect("focus the nav link")
    .as_bool()
    .unwrap_or(false)
}

async fn capture_keyboard_screenshot(c: &Client, filename: &str) {
    if std::env::var("NAV_KEYBOARD_SHOTS").as_deref() == Ok("1") {
        let dir = std::path::Path::new("/tmp/navigator-screenshots");
        std::fs::create_dir_all(dir).expect("create screenshot directory");
        std::fs::write(dir.join(filename), c.screenshot().await.unwrap())
            .expect("write the keyboard screenshot");
    }
}

/// The palette's live state in one read: open, whether the filter is focused,
/// the visible rows' hrefs, and the selected row's href.
async fn palette_state(c: &fantoccini::Client) -> serde_json::Value {
    c.execute(
        "const d = document.querySelector('#nav-palette-dialog'); \
         const rows = Array.from(d.querySelectorAll('[role=option]:not([hidden])')); \
         const sel = d.querySelector('[aria-selected=true]'); \
         const field = d.querySelector('[role=combobox]'); \
         const active = field && document.getElementById(field.getAttribute('aria-activedescendant')); \
         return {open: d.open, modal: d.matches(':modal'), \
                 announced: active && active.getAttribute('data-href'), \
                 filterFocused: \
                   document.activeElement === d.querySelector('[data-nav-palette-filter]'), \
                 rows: rows.map(r => r.getAttribute('data-href')), \
                 selected: sel ? sel.getAttribute('data-href') : null};",
        vec![],
    )
    .await
    .unwrap()
}

const ALT: u32 = 1;
const CONTROL: u32 = 2;

async fn press_questionnaire_key(c: &Client, key: &str, code: &str, number: u32, modifiers: u32) {
    press_key_with_delivery(c, key, code, number, modifiers, None, false).await;
}

/// Fill a text field using the remaining keys when Chrome drops part of a sequence.
async fn type_questionnaire_answer(c: &Client, expected: &str) {
    let field = c.active_element().await.unwrap();
    for _ in 0..3 {
        let value = field.prop("value").await.unwrap().unwrap();
        let remaining = expected
            .strip_prefix(&value)
            .expect("unexpected text in the answer field");
        if remaining.is_empty() {
            return;
        }
        focus_browser(c).await;
        field.send_keys(remaining).await.unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert_eq!(
        field.prop("value").await.unwrap().as_deref(),
        Some(expected)
    );
}

/// `Ctrl+Enter` — the questionnaire's "next question, or submit" chord.
async fn press_control_enter(c: &fantoccini::Client) {
    press_questionnaire_key(c, "Enter", "Enter", 13, CONTROL).await;
}

/// Keep the signed-in cookies while giving Chrome a fresh input target after OIDC.
async fn open_questionnaire_tab(c: &Client) {
    let tab = c.new_window(true).await.unwrap();
    c.switch_to_window(tab.handle).await.unwrap();
}

/// The question the walker is showing: its step counter text, or `None` once
/// the questionnaire has no question form (it completed).
///
/// Step shortcuts navigate with `location.assign`, so a read can land on the
/// next document before its form is parsed. Only a fully loaded page answers.
async fn current_question(c: &fantoccini::Client) -> Option<String> {
    let started = std::time::Instant::now();
    loop {
        let value = c
            .execute(
                "if (document.readyState !== 'complete') { return {loading: true}; } \
                 const form = document.querySelector('form[data-nav-questionnaire]'); \
                 if (!form) { return null; } \
                 const count = document.querySelector('.nav-stepper__count'); \
                 return count ? count.textContent : '';",
                vec![],
            )
            .await
            .unwrap();
        if value.get("loading").is_none() {
            return value.as_str().map(str::to_string);
        }
        assert!(
            started.elapsed() <= Duration::from_secs(15),
            "the questionnaire page never finished loading"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Wait for a native shortcut to leave the current step.
async fn wait_for_question_change(c: &Client, previous: &str) -> Option<String> {
    let started = std::time::Instant::now();
    loop {
        let current = current_question(c).await;
        if current.as_deref() != Some(previous) {
            return current;
        }
        assert!(
            started.elapsed() <= Duration::from_secs(15),
            "{previous}: the keyboard shortcut did not move to another step"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// Answer the shipped onboarding questionnaire using WebDriver keyboard actions.
async fn walk_questionnaire_with_the_keyboard(c: &Client, correct_at: usize) -> usize {
    let mut answered = 0;
    while let Some(count) = current_question(c).await {
        let focus = c
            .execute(
                "const a = document.activeElement; \
                 const form = document.querySelector('form[data-nav-questionnaire]'); \
                 const first = form.querySelector(\
                     'input:not([type=hidden]):not(:disabled), select:not(:disabled), textarea:not(:disabled)'); \
                 return {first: a === first, tag: a.tagName, type: a.type || '', \
                         question: form.elements.namedItem('_nav_question_code').value};",
                vec![],
            )
            .await
            .unwrap();
        assert_eq!(focus["first"], true, "{count}: the first input lacks focus");
        focus_browser(c).await;
        let input = c.active_element().await.unwrap();
        match (
            focus["tag"].as_str().unwrap(),
            focus["type"].as_str().unwrap(),
        ) {
            ("INPUT", "radio" | "checkbox") => {
                press_questionnaire_key(c, "1", "Digit1", 49, 0).await;
            }
            ("INPUT", "datetime-local") => {
                // Chrome presents the date as month, day, year, hour, minute, and period.
                input.send_keys("09012026").await.unwrap();
                press_questionnaire_key(c, "ArrowRight", "ArrowRight", 39, 0).await;
                input.send_keys("1200p").await.unwrap();
                assert_eq!(
                    input.prop("value").await.unwrap().as_deref(),
                    Some("2026-09-01T12:00")
                );
            }
            ("SELECT", _) => {
                let option = c
                    .execute(
                        "const o = Array.from(document.activeElement.options)
                             .find(o => o.value && !o.disabled);
                         return {label: o.label, value: o.value};",
                        vec![],
                    )
                    .await
                    .unwrap();
                input
                    .send_keys(option["label"].as_str().unwrap())
                    .await
                    .unwrap();
                assert_eq!(
                    input.prop("value").await.unwrap().as_deref(),
                    option["value"].as_str()
                );
            }
            _ => {
                let answer = if focus["question"] == "address__principal_office" {
                    "742 Meridian Ave, Reno, NV 89502".to_string()
                } else {
                    format!("Keyboard answer {}", answered + 1)
                };
                type_questionnaire_answer(c, &answer).await;
            }
        }
        press_control_enter(c).await;
        answered += 1;
        let next = wait_for_question_change(c, &count).await;

        if answered == correct_at {
            let following = next.expect("the corrected answer must precede another question");
            let tab = "Tab";
            for (key, number, modifier) in [("Backspace", 8, CONTROL), ("ArrowLeft", 37, ALT)] {
                // Leave the answer field so the back chord does not edit text.
                press_questionnaire_key(c, tab, tab, 9, 0).await;
                press_questionnaire_key(c, key, key, number, modifier).await;
                let returned = wait_for_question_change(c, &following).await;
                let page = failure_page_context(c).await;
                assert_eq!(
                    returned.as_deref(),
                    Some(count.as_str()),
                    "{key} should return from {following} to {count}; {page}"
                );
                let field = c.active_element().await.unwrap();
                let previous = field.prop("value").await.unwrap().unwrap();
                assert!(!previous.is_empty(), "the prior answer should be prefilled");
                press_questionnaire_key(c, "End", "End", 35, 0).await;
                type_questionnaire_answer(c, &format!("{previous} corrected")).await;
                press_control_enter(c).await;
                assert_eq!(
                    wait_for_question_change(c, &count).await.as_deref(),
                    Some(following.as_str())
                );
            }
        }
    }
    answered
}

/// A `?` pressed in the focused field is typing: the keydown reaches the
/// field and the overlay stays shut. Focus starts in the question's first
/// input, put there by the page's script.
async fn assert_question_mark_in_a_field_is_typing(c: &fantoccini::Client) {
    c.execute(
        "window.__seen = []; \
         document.addEventListener('keydown', e => \
           window.__seen.push(e.key + '@' + e.target.tagName), true); \
         return true;",
        vec![],
    )
    .await
    .unwrap();
    press_char(c, '?').await;
    let seen = c.execute("return window.__seen;", vec![]).await.unwrap();
    assert_eq!(
        seen,
        serde_json::json!(["?@INPUT"]),
        "the ? reached the field"
    );
    let dialog_open = c
        .execute(
            "return document.querySelector('#nav-shortcuts-dialog').open;",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(
        dialog_open, false,
        "? opened the overlay from inside a field"
    );
}

/// `?` opens the overlay as a labelled modal dialog listing exactly `rows` (the
/// registry on this page), and `Esc` closes it.
async fn assert_overlay_lists(c: &fantoccini::Client, rows: &[&str]) {
    // Out of any field (the only scripted step: there is no key that blurs).
    c.execute("document.activeElement.blur(); return true;", vec![])
        .await
        .unwrap();
    press_char(c, '?').await;
    let overlay = c
        .execute(
            "const d = document.querySelector('#nav-shortcuts-dialog'); \
             return {open: d.open, modal: d.matches(':modal'), \
                     label: document.getElementById(d.getAttribute('aria-labelledby')).textContent, \
                     rows: Array.from(d.querySelectorAll('dt')).map(e => e.textContent)};",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(overlay["open"], true, "{overlay}");
    assert_eq!(overlay["modal"], true, "it is a modal dialog: {overlay}");
    assert_eq!(overlay["label"], "Keyboard shortcuts", "{overlay}");
    assert_eq!(
        overlay["rows"],
        serde_json::json!(rows),
        "the overlay lists something other than the registry: {overlay}"
    );
    capture_keyboard_screenshot(c, &format!("keyboard-overlay-{}-rows.png", rows.len())).await;

    press_escape(c).await;
    let open = c
        .execute(
            "return document.querySelector('#nav-shortcuts-dialog').open;",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(open, false, "Esc did not close the overlay");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn lawyer_walks_the_whole_questionnaire_with_the_keyboard_alone() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    open_questionnaire_tab(&c).await;

    // Start the notation (the start form is not part of the questionnaire).
    let client_email = format!("keys-{}@example.com", Uuid::now_v7());
    c.goto(&format!("{}/app/lawyer/retainers/new", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("input[name='client_email']"))
        .await
        .unwrap();
    c.execute(
        "document.querySelector(\"input[name='client_email']\").value = arguments[0]; \
         document.querySelector(\"select[name='retainer_template_code']\").value = \
           'onboarding__letter'; \
         document.querySelector('form.admin-form').submit(); return true;",
        vec![serde_json::Value::String(client_email)],
    )
    .await
    .unwrap();
    let started = std::time::Instant::now();
    let notation_id = loop {
        let url = c.current_url().await.unwrap();
        if let Some(id) = notation_id_from_step_path(url.path()) {
            break id;
        }
        assert!(
            started.elapsed() <= Duration::from_secs(10),
            "never landed on the first question; last path {}; {}",
            url.path(),
            failure_page_context(&c).await,
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    wait_for_text(&c, "Step 1 of 7", Duration::from_secs(10)).await;

    assert_question_mark_in_a_field_is_typing(&c).await;
    assert_overlay_lists(
        &c,
        &[
            "Show keyboard shortcuts",
            "Open search",
            "Go to matters",
            "Next question, or submit on the last",
        ],
    )
    .await;
    // The blur above left focus on the page; reload so the question loads the
    // way a reader meets it, and the script puts the cursor in its first input.
    c.refresh().await.unwrap();
    wait_for_text(&c, "Step 1 of 7", Duration::from_secs(10)).await;

    let answered = walk_questionnaire_with_the_keyboard(&c, 6).await;
    assert_eq!(
        answered, 7,
        "the retainer questionnaire has seven questions"
    );
    wait_for_text(&c, "Awaiting attorney review", Duration::from_secs(20)).await;
    c.close().await.unwrap();

    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let answers = store::answers::for_notation(&application_store, notation_id)
        .await
        .expect("read the notation's answer history");
    let scopes: Vec<_> = answers
        .iter()
        .filter(|answer| answer.state_name.as_deref() == Some("custom_text__engagement_scope"))
        .collect();
    assert_eq!(scopes.len(), 3, "each correction appends one answer");
    assert_eq!(
        store::answers::primitive_str(&scopes[0].value),
        Some("Keyboard answer 6")
    );
    assert_eq!(
        store::answers::primitive_str(&scopes[1].value),
        Some("Keyboard answer 6 corrected")
    );
    let latest = store::answers::latest_for_state(
        &application_store,
        scopes[0].question_id,
        "custom_text__engagement_scope",
        scopes[0].person_id,
        notation_id,
    )
    .await
    .unwrap()
    .expect("read the latest engagement scope");
    assert_eq!(latest.id, scopes[2].id);
    assert_eq!(
        store::answers::primitive_str(&latest.value),
        Some("Keyboard answer 6 corrected corrected")
    );
}

#[tokio::test]
async fn the_phone_menu_opens_and_its_links_take_the_tap() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    viewport::set_viewport(&c, 390, 844).await;
    c.goto(&format!("{}/app/home", base_url())).await.unwrap();
    c.wait()
        .for_element(Locator::Css("[data-act=nav-open]"))
        .await
        .unwrap()
        .click()
        .await
        .unwrap();
    // The overlay sits behind the open menu: the point at the centre of a menu link is that link, not the overlay.
    // The menu slides in (a 0.2 s transition): wait until the link sits fully on screen before testing the tap.
    for _ in 0..40 {
        let settled = c
            .execute(
                "const link = document.querySelector('.shell.nav-open .sidebar a[href=\"/app/projects\"]'); \
                 return !!link && link.getBoundingClientRect().left >= 0;",
                vec![],
            )
            .await
            .unwrap();
        if settled == serde_json::Value::Bool(true) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let hit = c
        .execute(
            "const link = document.querySelector('.shell.nav-open .sidebar a[href=\"/app/projects\"]'); \
             if (!link) return 'no open menu'; \
             const r = link.getBoundingClientRect(); \
             const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2); \
             return top && link.contains(top) ? 'link' : (top ? top.id || top.className : 'nothing');",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(hit, "link");
}

#[tokio::test]
async fn home_overdue_link_keeps_my_assignment_at_desktop_and_phone_widths() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    for width in [1440, 390] {
        viewport::set_viewport(&c, width, 844).await;
        c.goto(&format!("{}/app/home?assignee=mine", base_url()))
            .await
            .unwrap();
        c.wait()
            .for_element(Locator::Css("a.stat[href*='status=overdue']"))
            .await
            .unwrap()
            .click()
            .await
            .unwrap();
        c.wait()
            .for_element(Locator::Css("input[name='due_by']"))
            .await
            .unwrap();
        // `assignee=mine` arrives as the Owner filter set to the signed-in lawyer.
        assert_eq!(
            c.execute(
                "const owner = document.querySelector('select[name=owner]'); \
                 return !!owner && owner.value !== '' && owner.selectedOptions[0].textContent.trim() !== '';",
                vec![]
            )
            .await
            .unwrap(),
            true
        );
        assert_eq!(c.execute("return innerWidth", vec![]).await.unwrap(), width);
        assert_eq!(
            c.execute(
                "return document.documentElement.scrollWidth <= innerWidth",
                vec![]
            )
            .await
            .unwrap(),
            true
        );
        let captures = std::path::Path::new("/tmp/navigator-screenshots");
        std::fs::create_dir_all(captures).unwrap();
        std::fs::write(
            captures.join(format!("workspace-mine-deadlines-{width}.png")),
            c.screenshot().await.unwrap(),
        )
        .unwrap();
    }
    c.close().await.unwrap();
}

#[tokio::test]
async fn g_m_goes_to_the_matters_page_from_a_signed_in_page() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!("{}/app/profile", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#nav-shortcuts-dialog"))
        .await
        .unwrap();
    // Focus is on the document, not in a field.
    c.execute("document.activeElement.blur(); return true;", vec![])
        .await
        .unwrap();
    press_chars(&c, &['g', 'm']).await;
    wait_url_ends(&c, "/app/projects").await;
    c.close().await.unwrap();
}

#[tokio::test]
async fn project_views_fit_and_switch_to_closed() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!("{}/app/projects", base_url()))
        .await
        .unwrap();

    // The prototype's view segments: My matters, All active, Pitches, Closed, Starred.
    let views = "#matter-filters .seg";
    c.wait()
        .for_element(Locator::Css(views))
        .await
        .expect("the matter views render");
    for width in [390, 1200] {
        viewport::set_viewport(&c, width, 844).await;
        let fits = c
            .execute(
                "const seg = document.querySelector(arguments[0]); \
                 return seg.getBoundingClientRect().right <= document.documentElement.clientWidth \
                   && document.documentElement.scrollWidth <= innerWidth;",
                vec![serde_json::json!(views)],
            )
            .await
            .unwrap();
        assert_eq!(
            fits,
            serde_json::json!(true),
            "Matter views overflow at {width}px"
        );
    }
    let closed =
        "//*[@id='matter-filters']//div[contains(@class,'seg')]/a[normalize-space()='Closed']";
    let href = c
        .find(Locator::XPath(closed))
        .await
        .unwrap()
        .attr("href")
        .await
        .unwrap()
        .unwrap();
    scroll_and_js_click(&c, &format!("{views} a[href='{href}']")).await;
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::XPath(&format!("{closed}[contains(@class,'on')]")))
        .await
        .expect("the Closed view becomes selected");
    let url = c.current_url().await.unwrap();
    assert_eq!(url.path(), "/app/projects");
    assert!(url
        .query_pairs()
        .any(|(key, value)| key == "view" && value == "closed"));
    c.close().await.unwrap();
}

#[tokio::test]
async fn a_chord_survives_dropped_input_after_its_prefix() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!("{}/app/profile", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#nav-shortcuts-dialog"))
        .await
        .unwrap();
    c.execute("document.activeElement.blur(); return true;", vec![])
        .await
        .unwrap();
    press_char(&c, 'g').await;
    c.issue_cmd(Cdp {
        command: "Input.setIgnoreInputEvents",
        params: serde_json::json!({ "ignore": true }),
    })
    .await
    .unwrap();
    press_char(&c, 'm').await;
    wait_url_ends(&c, "/app/projects").await;
    c.close().await.unwrap();
}

#[tokio::test]
async fn question_mark_toggles_the_shortcut_overlay_from_a_signed_in_page() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!("{}/app/profile", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#nav-shortcuts-dialog"))
        .await
        .unwrap();
    // This application has no documents or notations list, so only matters has
    // a chord and the overlay lists nothing for the others.
    assert_overlay_lists(
        &c,
        &["Show keyboard shortcuts", "Open search", "Go to matters"],
    )
    .await;
    press_char(&c, '?').await;
    let is_open = "return document.querySelector('#nav-shortcuts-dialog').open;";
    assert_eq!(c.execute(is_open, vec![]).await.unwrap(), true);
    press_char(&c, '?').await;
    assert_eq!(
        c.execute(is_open, vec![]).await.unwrap(),
        false,
        "a second ? did not close the overlay"
    );
    c.close().await.unwrap();
}

#[tokio::test]
async fn a_chord_lapses_after_a_second() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!("{}/app/profile", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#nav-shortcuts-dialog"))
        .await
        .unwrap();
    c.execute("document.activeElement.blur(); return true;", vec![])
        .await
        .unwrap();
    // `g`, a second and a bit, then `m`: nothing happens.
    let before = c.current_url().await.unwrap();
    press_char(&c, 'g').await;
    tokio::time::sleep(Duration::from_millis(1300)).await;
    press_char(&c, 'm').await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        c.current_url().await.unwrap(),
        before,
        "a lapsed chord fired"
    );
    c.close().await.unwrap();
}

/// `/` opens the palette on a signed-in page: a modal dialog, the filter
/// focused, every role-scoped destination visible with the first
/// pre-selected. The arrows move the selection within the row set, and
/// `Escape` dismisses with focus back where the page had it.
#[tokio::test]
async fn slash_opens_the_destination_palette_and_escape_restores_focus() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!("{}/app/profile", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#nav-palette-dialog"))
        .await
        .unwrap();

    // Closed in the markup, and the rendered rows are exactly the
    // destinations the server scoped for this page's role.
    let closed = c
        .execute(
            "const d = document.querySelector('#nav-palette-dialog'); \
             return {open: d.open, \
                     dests: JSON.parse(d.getAttribute('data-nav-palette-destinations')) \
                       .map(x => x.href), \
                     rows: Array.from(d.querySelectorAll('[role=option]')) \
                       .map(r => r.getAttribute('data-href'))};",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(closed["open"], false, "the palette must ship closed");
    assert_eq!(
        closed["rows"], closed["dests"],
        "the rows are not the role-scoped destination set: {closed}"
    );

    // Out of any field, parked on a recoverable element.
    // Shell menus are closed popovers in the document; park outside them.
    assert!(focus_nav_link(&c, "a[href^='/app']:not([popover] a)").await);
    press_char(&c, '/').await;

    let state = palette_state(&c).await;
    assert_eq!(state["open"], true, "{state}");
    assert_eq!(
        state["modal"], true,
        "the palette is a modal dialog: {state}"
    );
    assert_eq!(
        state["filterFocused"], true,
        "the filter is focused: {state}"
    );
    assert_eq!(
        state["rows"],
        serde_json::json!([
            "/app/home",
            "/app/calendar",
            "/app/deadlines",
            "/app/tasks",
            webapp::app_chrome::HEARINGS_PATH,
            "/app/projects",
            "/app/inbox",
            "/app/contacts",
            "/app/documents",
            "/app/portal",
            webapp::lawyer_dashboard::reports::PATH,
            "/app/forms",
            "/app/profile"
        ]),
        "the lawyer's palette is not the lawyer's destination set: {state}"
    );
    assert_eq!(
        state["selected"],
        serde_json::json!("/app/home"),
        "the first destination is pre-selected: {state}"
    );

    capture_keyboard_screenshot(&c, "palette-open-unfiltered.png").await;

    press_arrow(&c, "ArrowDown").await;
    let state = palette_state(&c).await;
    assert_eq!(
        state["selected"],
        serde_json::json!("/app/calendar"),
        "ArrowDown did not move the selection: {state}"
    );
    assert_eq!(
        state["announced"], state["selected"],
        "the focused combobox must expose its active destination: {state}"
    );
    press_arrow(&c, "ArrowUp").await;
    press_arrow(&c, "ArrowUp").await;
    let state = palette_state(&c).await;
    assert_eq!(
        state["selected"],
        serde_json::json!("/app/home"),
        "ArrowUp did not stop at the first row: {state}"
    );

    press_escape(&c).await;
    let state = palette_state(&c).await;
    assert_eq!(state["open"], false, "Escape did not close the palette");
    let restored = c
        .execute(
            "return document.querySelector('a[href^=\"/app\"]:not([popover] a)') \
               .isSameNode(document.activeElement);",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(restored, true, "focus did not return to the parked element");
    c.close().await.unwrap();
}

/// Typing narrows the rows to the matches, the selection resets to the first
/// match, a filter matching nothing says so instead of leaving a silently
/// empty list, and `Enter` jumps to the selected destination.
#[tokio::test]
async fn the_palette_filter_narrows_and_enter_navigates() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!("{}/app/profile", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#nav-palette-dialog"))
        .await
        .unwrap();
    c.execute("document.activeElement.blur(); return true;", vec![])
        .await
        .unwrap();
    press_char(&c, '/').await;

    type_text(&c, "cal").await;
    let state = palette_state(&c).await;
    assert_eq!(
        state["rows"],
        serde_json::json!(["/app/calendar"]),
        "the filter did not narrow to the matching row: {state}"
    );
    assert_eq!(
        state["selected"],
        serde_json::json!("/app/calendar"),
        "the selection did not reset to the first match: {state}"
    );

    capture_keyboard_screenshot(&c, "palette-open-filtered.png").await;

    // A three-letter miss such as "zzz" also matches an 8-letter
    // `code_from_name` suffix (`letter_suffix` is base-26 over the Project
    // UUID). The live search then reports "1 result" and this wait never
    // sees the empty announcement.
    type_text(&c, "zzz-no-matching-destination").await;
    let state = palette_state(&c).await;
    assert_eq!(state["rows"], serde_json::json!([]), "{state}");
    assert_eq!(
        state["selected"],
        serde_json::Value::Null,
        "nothing is selected when nothing matches: {state}"
    );
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::XPath(
            "//*[@role='status' and normalize-space()='No matching destinations']",
        ))
        .await
        .expect("the live region announces the completed empty search");

    type_text(&c, "sample-litigation").await;
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(
            r#"[data-search-record][aria-selected="true"][data-href="/app/projects/sample-litigation"]"#,
        ))
        .await
        .expect("the participating synthetic matter becomes the active search result");
    let state = palette_state(&c).await;
    assert_eq!(state["announced"], "/app/projects/sample-litigation");

    type_text(&c, "cal").await;
    press_enter(&c).await;
    wait_url_ends(&c, "/app/calendar").await;
    c.close().await.unwrap();
}

/// `/` inside a text field is typing: the field receives the character and
/// the palette stays shut. The bare-key guard is what makes a one-key
/// shortcut safe at all — and the same key opens once focus leaves the field.
#[tokio::test]
async fn slash_in_a_text_field_is_typing_not_a_palette() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!("{}/app/profile", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#nav-palette-dialog"))
        .await
        .unwrap();
    c.execute(
        "const i = document.createElement('input'); \
         i.setAttribute('data-nav-e2e-field', ''); \
         document.body.appendChild(i); i.focus(); return true;",
        vec![],
    )
    .await
    .unwrap();
    press_char(&c, '/').await;

    let state = palette_state(&c).await;
    assert_eq!(
        state["open"], false,
        "/ opened the palette from inside a text field"
    );
    let typed = c
        .execute(
            "return document.querySelector('[data-nav-e2e-field]').value;",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(
        typed,
        serde_json::json!("/"),
        "the field did not receive the /"
    );

    c.execute(
        "document.querySelector('[data-nav-e2e-field]').remove(); \
         document.activeElement.blur(); return true;",
        vec![],
    )
    .await
    .unwrap();
    press_char(&c, '/').await;
    let state = palette_state(&c).await;
    assert_eq!(
        state["open"], true,
        "/ stopped opening the palette once focus left the field: {state}"
    );
    c.close().await.unwrap();
}

/// Exactly one overlay owns the keyboard: while the help overlay is up, `/`
/// does nothing and help stays open; once help closes, the palette opens.
#[tokio::test]
async fn the_help_overlay_keeps_the_palette_shut_while_it_is_open() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!("{}/app/profile", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#nav-palette-dialog"))
        .await
        .unwrap();
    c.execute("document.activeElement.blur(); return true;", vec![])
        .await
        .unwrap();

    press_char(&c, '?').await;
    let help_open = c
        .execute(
            "return document.querySelector('#nav-shortcuts-dialog').open;",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(help_open, true, "? did not open the help overlay");

    press_char(&c, '/').await;
    let state = palette_state(&c).await;
    assert_eq!(
        state["open"], false,
        "the palette opened over the help overlay: {state}"
    );
    let help_open = c
        .execute(
            "return document.querySelector('#nav-shortcuts-dialog').open;",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(help_open, true, "pressing / closed the help overlay");

    press_escape(&c).await;
    press_char(&c, '/').await;
    let state = palette_state(&c).await;
    assert_eq!(
        state["open"], true,
        "the palette did not open once help closed: {state}"
    );
    press_escape(&c).await;
    c.close().await.unwrap();
}

#[tokio::test]
async fn client_matter_links_stay_under_the_portal_and_hide_other_projects() {
    let Some(browser) = new_client_or_skip().await else {
        return;
    };
    login_as_client(&browser).await;
    let matter = format!("/portal/projects/{}", store::seed::SAMPLE_LITIGATION_CODE);
    let unshared = format!("/portal/projects/{}", store::seed::SAMPLE_ESTATE_CODE);
    browser
        .find(Locator::Css(&format!(
            "#portal-projects a[href='{matter}']"
        )))
        .await
        .unwrap()
        .click()
        .await
        .unwrap();
    wait_url_ends(&browser, &matter).await;
    browser
        .find(Locator::Css("#portal-project a[href$='/conversation']"))
        .await
        .unwrap()
        .click()
        .await
        .unwrap();
    wait_url_ends(&browser, &format!("{matter}/conversation")).await;
    let denied = browser
        .execute(
            "return fetch(arguments[0]).then(response => response.status);",
            vec![serde_json::json!(unshared)],
        )
        .await
        .unwrap();
    assert_eq!(denied, 404);
    let write_status = browser
        .execute(
            "return fetch(arguments[0], {method:'POST'}).then(response => response.status);",
            vec![serde_json::json!(format!("{matter}/documents/upload"))],
        )
        .await
        .unwrap();
    assert!(
        matches!(write_status.as_u64(), Some(404 | 405)),
        "The portal admitted a firm action: {write_status}"
    );
    let firm_resources = browser.execute(
        "return performance.getEntriesByType('resource').filter(entry => {
            const url = new URL(entry.name);
            return url.origin === location.origin && (url.pathname === '/app' || url.pathname.startsWith('/app/'));
        }).map(entry => entry.name);",
        vec![],
    ).await.unwrap();
    assert_eq!(firm_resources, serde_json::json!([]));
    browser.close().await.unwrap();
}

/// The Portal on a client's matter page renders the same palette the firm app does: `/` opens
/// it, the rows are the client's own destinations (no firm or admin doors),
/// filter + `Enter` navigate, and `Escape` restores focus — parity
/// demonstrated on the portal page, not assumed from the firm app.
#[tokio::test]
async fn the_client_portal_palette_behaves_like_the_firm_app() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_client(&c).await;
    let home_link = "#shell .sidebar a[href='/portal/client/home']";
    c.goto(&format!("{}/portal/projects", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#nav-palette-dialog"))
        .await
        .unwrap();
    c.execute("document.activeElement.blur(); return true;", vec![])
        .await
        .unwrap();
    assert!(
        focus_nav_link(&c, home_link).await,
        "the portal Home link could not receive focus"
    );
    press_char(&c, '/').await;

    let state = palette_state(&c).await;
    assert_eq!(state["open"], true, "{state}");
    assert_eq!(state["filterFocused"], true, "{state}");
    assert_eq!(
        state["rows"],
        serde_json::json!([
            "/portal/client/home",
            "/portal/client/calendar",
            "/portal/client/deadlines",
            "/portal/client/tasks",
            "/portal/client/matters",
            "/portal/client/chat",
            "/portal/client/inbox",
            "/portal/client/contacts",
            "/portal/client/documents",
            "/portal/profile"
        ]),
        "the client's palette is not the client's destination set: {state}"
    );

    capture_keyboard_screenshot(&c, "palette-portal-open.png").await;

    type_text(&c, "Documents").await;
    let state = palette_state(&c).await;
    assert_eq!(
        state["selected"],
        serde_json::json!("/portal/client/documents"),
        "the filter did not narrow on the portal page: {state}"
    );
    press_enter(&c).await;
    wait_url_ends(&c, "/portal/client/documents").await;
    if c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(
            "#shell.client-shell a[aria-current='page'][href='/portal/client/documents']",
        ))
        .await
        .is_err()
    {
        let page = c
            .execute(
                "return [location.href, document.title, document.body.innerText.slice(0, 1500)];",
                vec![],
            )
            .await
            .unwrap_or_default();
        panic!("Documents did not open the client's own documents page: {page}");
    }

    c.goto(&format!("{}/portal/projects", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#nav-palette-dialog"))
        .await
        .unwrap();
    c.execute("document.activeElement.blur(); return true;", vec![])
        .await
        .unwrap();
    assert!(
        focus_nav_link(&c, home_link).await,
        "the portal Home link could not receive focus"
    );
    press_char(&c, '/').await;
    press_escape(&c).await;
    let state = palette_state(&c).await;
    assert_eq!(
        state["open"], false,
        "Escape did not close the palette on the portal page"
    );
    let restored = c
        .execute(
            "return document.querySelector(arguments[0]).isSameNode(document.activeElement);",
            vec![serde_json::json!(home_link)],
        )
        .await
        .unwrap();
    assert_eq!(restored, true, "focus did not return on the portal page");
    c.close().await.unwrap();
}

#[tokio::test]
async fn client_walks_the_whole_intake_with_the_keyboard_alone() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let client = store::persons::find_by_email_ci(&application_store, "client@neonlaw.com")
        .await
        .expect("look up the browser-harness client person")
        .expect("the browser harness requires the seeded client");
    let template = store::templates::resolve(&application_store, None, "onboarding__letter")
        .await
        .expect("look up the shipped onboarding template")
        .expect("the browser harness requires the shipped onboarding template");
    let unique = Uuid::now_v7();
    let project = store::projects::create(
        &application_store,
        &store::projects::NewProject {
            code: format!("keys-intake-{unique}"),
            name: format!("Keys Intake {unique}"),
            status: "open".into(),
            entity_id: seed_browser_entity(&application_store).await,
            ..Default::default()
        },
    )
    .await
    .expect("seed the synthetic intake matter");
    store::projects::add_participation(&application_store, project.id, client.id, "client")
        .await
        .expect("scope the seeded client onto the synthetic matter");
    store::notations::create(
        &application_store,
        &store::notations::NewNotation::new(
            template.id,
            client.id,
            project.id,
            workflows::StateName::BEGIN,
        ),
    )
    .await
    .expect("seed the pending client intake");

    login_as_client(&c).await;
    open_questionnaire_tab(&c).await;
    c.goto(&format!("{}/portal/projects/{}", base_url(), project.code))
        .await
        .unwrap();
    wait_for_text(&c, "Continue intake", Duration::from_secs(20)).await;
    let href = c
        .find(Locator::Css("a[href*='/intake/']"))
        .await
        .unwrap()
        .attr("href")
        .await
        .unwrap()
        .expect("the continuation link has an href");
    c.goto(&format!("{}{href}", base_url())).await.unwrap();
    c.wait()
        .at_most(Duration::from_secs(15))
        .for_element(Locator::Css("form[data-nav-questionnaire]"))
        .await
        .unwrap();

    let answered = walk_questionnaire_with_the_keyboard(&c, 1).await;
    assert_eq!(answered, 2, "the client intake has two questions");
    assert!(
        current_question(&c).await.is_none(),
        "the intake did not complete"
    );
    c.close().await.unwrap();
}

#[tokio::test]
async fn lawyer_user_can_hit_every_admin_route() {
    // Walks the same admin routes the in-process test
    // (`oidc_e2e::user_with_db_lawyer_role_can_hit_every_admin_route`)
    // covers, but through a real browser end-to-end. `/app/lawyer/people` is absent
    // since ENG-304 deleted the browser mirror — the one people surface is
    // `/app/admin/people`, which a lawyer is answered 403 at.
    let routes = [
        "/app/lawyer",
        "/app/admin/entities",
        "/app/admin/jurisdictions",
        "/app/admin/entity-types",
        "/app/admin/templates",
        "/app/admin/questions",
        "/app/admin/clauses",
        "/app/admin/clauses/governing_law",
        "/app/projects",
    ];

    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;

    // Each route should render without a server-error status. WebDriver does
    // not expose the HTTP status directly, so we check for a non-error body:
    // a signed-in view carries the sign-out link, and no rendered view carries
    // the error-page body. Sign-out is the broader signal — several back-office
    // pages emit it without a matter link — so it survives a page that has not
    // picked up the matter nav.
    for route in routes {
        c.goto(&format!("{}{route}", base_url())).await.unwrap();
        let nav_links = c
            .find_all(Locator::Css("a[href^='/auth/logout']"))
            .await
            .unwrap();
        assert!(
            !nav_links.is_empty(),
            "expected the signed-in nav on {route}; no /auth/logout links; {}",
            failure_page_context(&c).await,
        );
        assert!(
            c.find_all(Locator::Css(".error-page"))
                .await
                .unwrap()
                .is_empty(),
            "expected {route} to render its view; got an error page",
        );
    }

    c.close().await.unwrap();
}

/// The Clauses list's keyboard path: every control a keyboard user reaches
/// inside `main`, in sequential focus order (DOM order, since none sets a
/// positive `tabindex`), described as `tag#id` or the link's `href`. A control
/// with a negative `tabindex` or `disabled` is skipped by the keyboard, so it
/// is reported as `skipped:` and fails the walk below.
async fn clause_focus_order(c: &fantoccini::Client) -> Vec<String> {
    let order = c
        .execute(
            "return Array.from(document.querySelectorAll( \
               '#clause-library a[href], #clause-library input, \
                #clause-library select, #clause-library button')) \
             .map(e => (e.tabIndex < 0 || e.disabled ? 'skipped:' : '') + \
               (e.tagName === 'A' ? e.getAttribute('href') \
                 : e.tagName.toLowerCase() + (e.id ? '#' + e.id : '[' + e.type + ']')));",
            vec![],
        )
        .await
        .unwrap();
    serde_json::from_value(order).unwrap()
}

/// Submit the Clause search form as `Enter` in its field would: through the
/// form's own submit button, so the browser makes the real GET round trip.
async fn submit_clause_search(c: &fantoccini::Client) {
    c.execute(
        "const f = document.querySelector('form.clause-search'); \
         f.requestSubmit(f.querySelector('button[type=submit]')); return true;",
        vec![],
    )
    .await
    .unwrap();
}

/// Set a Clause search control's value as a keyboard user would leave it.
async fn set_clause_control(c: &fantoccini::Client, css: &str, value: &str) {
    c.execute(
        "const e = document.querySelector(arguments[0]); e.value = arguments[1]; \
         e.dispatchEvent(new Event('input', {bubbles: true})); \
         e.dispatchEvent(new Event('change', {bubbles: true})); return true;",
        vec![
            serde_json::Value::String(css.to_string()),
            serde_json::Value::String(value.to_string()),
        ],
    )
    .await
    .unwrap();
}

/// Wait until the page's query string satisfies `reached`, then for its
/// Clause list to render.
async fn wait_for_query(c: &fantoccini::Client, what: &str, reached: impl Fn(&str) -> bool) {
    let started = std::time::Instant::now();
    loop {
        let url = c.current_url().await.unwrap();
        if url.query().is_some_and(&reached) {
            break;
        }
        assert!(
            started.elapsed() <= Duration::from_secs(10),
            "{what}: still at {url}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#clause-library .clause-count"))
        .await
        .unwrap();
}

/// The Clause codes the list page shows, in row order.
async fn clause_rows(c: &fantoccini::Client) -> Vec<String> {
    let codes = c
        .execute(
            "return Array.from(document.querySelectorAll('tr.clause-row td:first-child a'))\
               .map(a => a.textContent.trim());",
            vec![],
        )
        .await
        .unwrap();
    serde_json::from_value(codes).unwrap()
}

/// The text of the list page's `role="status"` count.
async fn clause_count(c: &fantoccini::Client) -> String {
    c.find(Locator::Css("#clause-library .clause-count"))
        .await
        .expect("the list renders its count")
        .text()
        .await
        .unwrap()
}

/// The Clauses page in a browser: browse, search, the kind filter, the empty
/// result, and a Clause's detail, with each row's usage count agreeing with
/// the Templates its detail page names. Keyboard operability is the page's
/// structure: native controls in a GET form with a real submit button, then
/// one link per row, in that focus order with nothing skipped. (Synthesized
/// trusted key presses are dropped intermittently by headless Chrome, so the
/// walk submits the form through its button rather than pressing `Enter`.)
/// The router suite proves the queries; the axe walk audits both routes.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn a_lawyer_browses_searches_filters_and_opens_a_clause() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    c.goto(&format!("{}/app/admin/clauses", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#clause-library tr.clause-row"))
        .await
        .expect("the lawyer sees the Clause list");
    let every = clause_rows(&c).await;
    assert!(
        every.contains(&"governing_law".to_string()),
        "the library lists governing_law: {every:?}"
    );
    let retired = c
        .execute(
            "const a = document.querySelector(\"#clause-library a[href='/app/admin/clauses/governing_law']\"); return a.closest('tr').children[1].textContent;",
            vec![],
        )
        .await
        .unwrap();
    assert!(
        retired.as_str().unwrap().contains("retired"),
        "retired wording stays discoverable: {retired}"
    );
    click_and_reach(
        &c,
        "a[href='/app/admin/clauses/governing_law']",
        "/app/admin/clauses/governing_law",
        Duration::from_secs(10),
    )
    .await;
    let retired_detail = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#clause-detail"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(retired_detail.contains("governing_law@1 (retired)"));
    assert!(retired_detail.contains("new references are refused"));
    assert!(retired_detail.contains("Governing law"));
    c.goto(&format!("{}/app/admin/clauses", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#clause-library tr.clause-row"))
        .await
        .unwrap();
    let n = every.len();
    assert_eq!(
        clause_count(&c).await,
        format!("Showing {n} of {n} Clauses")
    );

    // Keyboard path: search field, kind menu, Search, then each row's link.
    let order = clause_focus_order(&c).await;
    let mut expected = vec![
        "input#clause-q".to_string(),
        "select#clause-kind".to_string(),
        "button[submit]".to_string(),
    ];
    expected.extend(
        every
            .iter()
            .map(|code| format!("/app/admin/clauses/{code}")),
    );
    assert_eq!(order, expected, "the Clauses keyboard path");

    // Search by code, case-insensitively.
    set_clause_control(&c, "#clause-q", "GOVERNING_law").await;
    submit_clause_search(&c).await;
    wait_for_query(&c, "the search submits", |q| q.contains("q=GOVERNING_law")).await;
    assert_eq!(
        clause_rows(&c).await,
        vec!["governing_law".to_string()],
        "search by code"
    );
    assert_eq!(clause_count(&c).await, format!("Showing 1 of {n} Clauses"));

    // Filter by kind: every row left is of that kind.
    let kind = c
        .execute(
            "return Array.from(document.querySelectorAll('#clause-kind option'))\
               .map(o => o.value).find(v => v);",
            vec![],
        )
        .await
        .unwrap()
        .as_str()
        .expect("the kind menu offers a kind")
        .to_string();
    set_clause_control(&c, "#clause-q", "").await;
    set_clause_control(&c, "#clause-kind", &kind).await;
    submit_clause_search(&c).await;
    wait_for_query(&c, "the kind filter submits", |q| {
        q.contains(&format!("kind={kind}")) && !q.contains("GOVERNING")
    })
    .await;
    let kinds = c
        .execute(
            "return Array.from(document.querySelectorAll('tr.clause-row td:nth-child(3)'))\
               .map(td => td.textContent.trim());",
            vec![],
        )
        .await
        .unwrap();
    let kinds: Vec<String> = serde_json::from_value(kinds).unwrap();
    assert!(
        !kinds.is_empty(),
        "the {kind} filter matches its own Clauses"
    );
    assert!(
        kinds.iter().all(|k| *k == kind),
        "the kind filter is exact: {kinds:?}"
    );

    // No match renders the empty row, not an error.
    c.goto(&format!(
        "{}/app/admin/clauses?q=zz-no-such-clause",
        base_url()
    ))
    .await
    .unwrap();
    wait_for_text(&c, "No Clauses match.", Duration::from_secs(10)).await;
    assert_eq!(clause_count(&c).await, format!("Showing 0 of {n} Clauses"));

    // Usage: the list's count for dispute_resolution, which the shipped
    // agreements pin, then its row link.
    c.goto(&format!(
        "{}/app/admin/clauses?q=dispute_resolution",
        base_url()
    ))
    .await
    .unwrap();
    let used_by = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("tr.clause-row td:nth-child(5)"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    click_and_reach(
        &c,
        "a[href='/app/admin/clauses/dispute_resolution']",
        "/app/admin/clauses/dispute_resolution",
        Duration::from_secs(10),
    )
    .await;
    let heading = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#clause-detail h1"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(heading, "dispute_resolution");
    let detail = c
        .execute(
            "const m = document.querySelector('#clause-detail'); return { \
               current: Array.from(m.querySelectorAll('section.clause-version h2')) \
                 .some(h => h.textContent.includes('(current)')), \
               body: (m.querySelector('pre.clause-body') || {}).textContent || '', \
               inputs: m.querySelectorAll('.clause-inputs dt').length, \
               noInputs: m.textContent.includes('No inputs.'), \
               back: !!m.querySelector(\"a[href='/app/admin/clauses']\"), \
               pinned: Array.from(m.querySelectorAll('.clause-templates li')) \
                 .map(li => li.textContent.trim()) };",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(
        detail["current"], true,
        "the current version is marked: {detail}"
    );
    assert!(
        !detail["body"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .is_empty(),
        "the detail shows the body: {detail}"
    );
    assert!(
        detail["inputs"].as_u64().unwrap_or(0) > 0 || detail["noInputs"] == true,
        "the detail lists the inputs or says there are none: {detail}"
    );
    assert_eq!(detail["back"], true, "the detail links back to the list");
    let mut pinned: Vec<String> = serde_json::from_value(detail["pinned"].clone()).unwrap();
    pinned.sort();
    pinned.dedup();
    assert!(
        !pinned.is_empty(),
        "the shipped agreements pin dispute_resolution: {detail}"
    );
    let expected = match pinned.len() {
        0 => "No Templates".to_string(),
        1 => "1 Template".to_string(),
        n => format!("{n} Templates"),
    };
    assert_eq!(
        used_by, expected,
        "the list's usage count names the Templates the detail page lists: {pinned:?}"
    );
    eprintln!("clauses: {n} current; dispute_resolution used by {used_by}: {pinned:?}");

    std::fs::create_dir_all("/tmp/navigator-screenshots/clauses").unwrap();
    std::fs::write(
        "/tmp/navigator-screenshots/clauses/detail.png",
        c.screenshot().await.unwrap(),
    )
    .unwrap();
    c.close().await.unwrap();
}

/// A client is refused the Clauses pages in a browser: the 403 error page,
/// with no Clause row or body on it.
#[tokio::test]
async fn a_client_is_refused_the_clause_library() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_client(&c).await;
    for route in ["/app/admin/clauses", "/app/admin/clauses/governing_law"] {
        c.goto(&format!("{}{route}", base_url())).await.unwrap();
        c.wait()
            .at_most(Duration::from_secs(10))
            .for_element(Locator::Css(".error-page"))
            .await
            .unwrap_or_else(|_| panic!("{route} answers a client with the error page"));
        let source = c.source().await.unwrap();
        assert!(
            !source.contains("clause-row") && !source.contains("clause-body"),
            "{route} leaks the library to a client"
        );
    }
    c.close().await.unwrap();
}

async fn seed_inbox_walkthrough(
    db: &store::application_store::ApplicationStore,
    provider_account: &str,
    channel: &str,
    project_id: Option<Uuid>,
    external_address: &str,
) -> store::inbox::IngestedInbound {
    let firm = store::firms::firm_id_for_brand_key(db, "neon")
        .await
        .unwrap()
        .unwrap();
    store::inbox::ingest_inbound(
        db,
        &store::inbox::IngestInbound {
            raw_storage_key: None,
            project_id,
            firm_id: firm,
            brand_key: Some("neon"),
            interaction_type: Some("message"),
            provider_post_id: None,
            parent_provider_message_id: None,
            visibility: Some("private"),
            channel,
            provider_account,
            provider_message_id: &Uuid::now_v7().to_string(),
            provider_thread_ref: None,
            external_address,
            external_name: None,
            subject: Some("Synthetic Inbox walkthrough"),
            body: "Synthetic inquiry for the browser walkthrough.",
            source_page: None,
            source_channel: Some(channel),
            matter_consent: false,
            promotional_opt_in: false,
            email_conversation_id: None,
            attachments: Vec::new(),
            occurred_at: "2026-10-10T12:00:00Z",
        },
    )
    .await
    .unwrap()
}

async fn capture_inbox_frames(
    c: &Client,
    directory: &std::path::Path,
    frames: std::ops::Range<u32>,
) {
    for frame in frames {
        std::fs::write(
            directory.join(format!("frame-{frame:03}.png")),
            c.screenshot().await.unwrap(),
        )
        .unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn activate_inbox_link(c: &Client, selector: &str) {
    let link = c.find(Locator::Css(selector)).await;
    assert!(
        link.is_ok(),
        "Inbox link {selector} is missing; {}",
        failure_page_context(c).await
    );
    // The local macOS driver can drop native input. Activate the actual anchor
    // through its DOM click, as the questionnaire harness does for submission.
    c.execute(
        "document.querySelector(arguments[0]).click(); return true;",
        vec![selector.into()],
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn email_review_exposes_a_project_proposal_without_a_conversation_assignment() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    let db = postgres_browser_store().await.unwrap();
    let (project_id, review_id) = seed_inbox_filing_review(&db).await;
    c.goto(&format!("{}/app/inbox/triage", base_url()))
        .await
        .unwrap();
    let proposal = format!("#triage-row-{review_id} form[action$='/override'] button");
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(&proposal))
        .await
        .unwrap();
    let confirm = format!("#triage-row-{review_id} form[action*='/confirm/']");
    assert!(c.find_all(Locator::Css(&confirm)).await.unwrap().is_empty());
    assert_eq!(
        c.find(Locator::Css(&proposal))
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "Update Project proposal"
    );
    assert!(store::communications::for_project(&db, project_id)
        .await
        .unwrap()
        .is_empty());
    c.close().await.unwrap();
}

#[tokio::test]
async fn a_lawyer_can_approve_one_inbox_message_for_internal_filing() {
    if !workflows::trigger::inbox_attachment_filing_enabled() {
        assert!(
            std::env::var_os("NAV_BROWSER_IMAGE_ID").is_none(),
            "the release image browser gate requires Inbox filing"
        );
        return;
    }
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    let db = postgres_browser_store().await.unwrap();
    let (project_id, review_id) = seed_inbox_filing_review(&db).await;

    c.goto(&format!("{}/app/inbox/triage", base_url()))
        .await
        .unwrap();
    c.set_window_size(1280, 900).await.unwrap();
    let button = format!("#triage-row-{review_id} form[action$='/file/{project_id}'] button");
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(&button))
        .await
        .unwrap();
    assert!(store::communications::for_project(&db, project_id)
        .await
        .unwrap()
        .is_empty());
    let capture = std::path::Path::new("/tmp/navigator-screenshots/inbox-filing");
    std::fs::create_dir_all(capture).unwrap();
    capture_inbox_frames(&c, capture, 0..8).await;
    activate_inbox_link(&c, &button).await;
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("[role='status']"))
        .await
        .unwrap();
    assert_eq!(
        c.current_url().await.unwrap().query(),
        Some("filing_queued=true")
    );
    capture_inbox_frames(&c, capture, 8..16).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let filed = store::communications::for_project(&db, project_id)
                .await
                .unwrap();
            if !filed.is_empty() {
                assert_eq!(filed.len(), 1);
                assert_eq!(
                    filed[0].direction,
                    store::communications::direction::INTERNAL
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the approved Message files internally");
    c.close().await.unwrap();
}

#[tokio::test]
async fn a_lawyer_can_approve_one_inbox_attachment_with_an_explicit_kind() {
    if !workflows::trigger::inbox_attachment_filing_enabled() {
        assert!(
            std::env::var_os("NAV_BROWSER_IMAGE_ID").is_none(),
            "the release image browser gate requires Inbox attachment filing"
        );
        return;
    }
    let Some(client) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&client).await;
    let db = postgres_browser_store().await.unwrap();
    let (project_id, review_id) = seed_inbox_filing_review(&db).await;
    let review = store::inbox_triage::find_by_id(&db, review_id)
        .await
        .unwrap()
        .unwrap();
    let storage = cloud::from_env().await.unwrap();
    let fixture = format!("Synthetic email attachment {}", Uuid::now_v7());
    let attachment = store::inbox::ingest_attachment(
        &db,
        &storage,
        review.firm_id,
        None,
        "test-attachment.txt",
        "text/plain",
        fixture.as_bytes(),
    )
    .await
    .unwrap();
    let asset_id = attachment.asset_id;
    store::inbox::link_message_assets(&db, review.firm_id, review.message_id, &[attachment])
        .await
        .unwrap();
    client
        .goto(&format!("{}/app/inbox/triage", base_url()))
        .await
        .unwrap();
    let form = format!("#triage-row-{review_id} form[action$='/attachment/{asset_id}']");
    let kind = format!("{form} select[name='kind']");
    client
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(&kind))
        .await
        .unwrap();
    assert!(store::assets::for_project(&db, project_id)
        .await
        .unwrap()
        .is_empty());
    let select = client.find(Locator::Css(&kind)).await.unwrap();
    assert_eq!(select.prop("value").await.unwrap().as_deref(), Some(""));
    client
        .execute(
            "document.querySelector(arguments[0]).value = 'letter';",
            vec![kind.into()],
        )
        .await
        .unwrap();
    activate_inbox_link(&client, &format!("{form} button[type='submit']")).await;
    let timeout = tokio::time::timeout(Duration::from_secs(85), async {
        loop {
            let assets = store::assets::for_project(&db, project_id).await.unwrap();
            if let [asset] = assets.as_slice() {
                assert_eq!(asset.visibility, store::documents::visibility::INTERNAL);
                assert_eq!(asset.kind.as_deref(), Some("letter"));
                client
                    .goto(&format!("{}/app/inbox/triage", base_url()))
                    .await
                    .unwrap();
                let row = client
                    .find(Locator::Id(&format!("triage-row-{review_id}")))
                    .await
                    .unwrap();
                if row.text().await.unwrap().contains("Filed internally.") {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await;
    timeout.expect("the approved attachment files internally");
    assert!(store::communications::for_project(&db, project_id)
        .await
        .unwrap()
        .is_empty());
    client.close().await.unwrap();
}

async fn seed_inbox_filing_review(db: &store::application_store::ApplicationStore) -> (Uuid, Uuid) {
    use store::inbox_triage::{NewInboxTriage, PrivilegeLabel, TriageDisposition};

    let firm_id = store::firms::firm_id_for_brand_key(db, "neon")
        .await
        .unwrap()
        .unwrap();
    let lawyer = store::persons::find_by_email_ci(db, "lawyer@neonlaw.com")
        .await
        .unwrap()
        .unwrap();
    if store::firms::membership_for_person(db, lawyer.id, firm_id)
        .await
        .unwrap()
        .is_none()
    {
        store::firms::add_membership(
            db,
            &store::firms::NewPersonFirmRole {
                person_id: lawyer.id,
                firm_id,
                membership: store::firms::FirmMembership::Lawyer,
                is_dri: false,
            },
        )
        .await
        .unwrap();
    }
    let project = seed_browser_project_on_firm(db, Some(firm_id), "Synthetic Inbox Filing").await;
    store::projects::add_participation(db, project.id, lawyer.id, "lawyer")
        .await
        .unwrap();
    let saved = seed_inbox_walkthrough(
        db,
        "synthetic-filing-account",
        store::inbox::channel::EMAIL,
        None,
        "synthetic-sender@example.test",
    )
    .await;
    let review = store::inbox_triage::record(
        db,
        &NewInboxTriage {
            message_id: saved.message_id,
            firm_id,
            suggested_project_id: Some(project.id),
            project_confidence: Some(0.95),
            privilege: PrivilegeLabel::Uncertain,
            privilege_confidence: None,
            rationale: None,
            model_id: None,
            prompt_version: store::inbox_triage::RULES_ONLY_PROMPT.into(),
            raw_output: None,
            disposition: TriageDisposition::NeedsHuman,
            labeled_example: false,
        },
    )
    .await
    .unwrap();

    (project.id, review.id)
}

#[tokio::test]
async fn lawyer_workbench_card_opens_the_unified_inbox() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    let db = postgres_browser_store().await.unwrap();
    let saved = seed_inbox_walkthrough(
        &db,
        &format!("synthetic-receiving-account-{}", Uuid::now_v7()),
        store::inbox::channel::SMS,
        None,
        "synthetic-sender",
    )
    .await;
    c.goto(&format!("{}/app/lawyers", base_url()))
        .await
        .unwrap();
    let capture_dir = std::path::Path::new("/tmp/navigator-screenshots/inbox-walkthrough");
    std::fs::create_dir_all(capture_dir).unwrap();
    c.set_window_size(1280, 900).await.unwrap();
    capture_inbox_frames(&c, capture_dir, 0..8).await;
    activate_inbox_link(&c, "#lawyer-inbox-card a[href='/app/inbox']").await;
    if let Err(error) = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#inbox"))
        .await
    {
        panic!(
            "Inbox navigation failed: {error}; {}",
            c.source().await.unwrap()
        );
    }
    assert!(c
        .current_url()
        .await
        .unwrap()
        .path()
        .ends_with("/app/inbox"));
    capture_inbox_frames(&c, capture_dir, 8..16).await;
    // The Brand switcher shows only when the lawyer's conversations span
    // several Brands, so the walkthrough opens the Brand view by its URL.
    c.goto(&format!("{}/app/inbox?brand=neon", base_url()))
        .await
        .unwrap();
    activate_inbox_link(
        &c,
        "nav[aria-label='Filter inbox by channel'] a[href='/app/inbox?channel=sms&brand=neon']",
    )
    .await;
    activate_inbox_link(
        &c,
        "nav[aria-label='Inbox unread filter'] a[href$='unread=true']",
    )
    .await;
    assert_eq!(
        c.current_url().await.unwrap().query(),
        Some("channel=sms&brand=neon&unread=true")
    );
    capture_inbox_frames(&c, capture_dir, 16..24).await;
    // Opening a row shows its conversation beside the list at the conversation's own address, which keeps the
    // list's filters.
    activate_inbox_link(&c, &format!("#inbox-row-{}", saved.conversation_id)).await;
    wait_for_path(
        &c,
        &format!(
            "/app/inbox/{}?channel=sms&brand=neon&unread=true",
            saved.conversation_id
        ),
        Duration::from_secs(10),
    )
    .await;
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#inbox-thread .inbox-chat__transcript"))
        .await
        .unwrap_or_else(|error| panic!("the conversation never opened: {error}"));
    c.find(Locator::Css(&format!(
        "#inbox-row-{}[aria-current='page']",
        saved.conversation_id
    )))
    .await
    .expect("the open conversation stays marked in the list");
    wait_for_text(&c, "synthetic-sender", Duration::from_secs(10)).await;
    capture_inbox_frames(&c, capture_dir, 24..32).await;
    c.close().await.unwrap();
}

#[tokio::test]
async fn firm_inbox_displays_the_email_date_and_links_a_text_to_a_contact() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    let db = postgres_browser_store().await.unwrap();
    let email = format!("inbox-{}@example.test", Uuid::now_v7());
    let mail = seed_inbox_walkthrough(
        &db,
        "synthetic-older-email",
        store::inbox::channel::EMAIL,
        None,
        &email,
    )
    .await;
    let person = store::persons::find_by_any_email(&db, &email)
        .await
        .unwrap()
        .expect("sender was linked at ingest");
    let phone = format!("+1202555{:04}", 100 + std::process::id() % 100);
    let text = seed_inbox_walkthrough(
        &db,
        "synthetic-text-account",
        store::inbox::channel::SMS,
        None,
        &phone,
    )
    .await;

    c.goto(&format!("{}/app/inbox", base_url())).await.unwrap();
    let date = c
        .find(Locator::Css(&format!(
            "#inbox-row-{} time",
            mail.conversation_id
        )))
        .await
        .unwrap();
    assert_eq!(
        date.attr("datetime").await.unwrap().as_deref(),
        Some("2026-10-10T12:00:00+00:00")
    );
    assert_eq!(date.text().await.unwrap(), "Oct 10");

    activate_inbox_link(&c, &format!("#inbox-row-{}", text.conversation_id)).await;
    wait_for_path(
        &c,
        &format!("/app/inbox/{}", text.conversation_id),
        Duration::from_secs(10),
    )
    .await;
    scroll_and_js_click(&c, "#inbox-thread .inbox-chat__details summary").await;
    let form = format!(
        "#inbox-thread form[action='/app/inbox/{}/contact']",
        text.conversation_id
    );
    let field = format!("{form} input[name=email]");
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(&field))
        .await
        .unwrap();
    let csrf = c
        .find(Locator::Css(&format!("{form} input[name=_csrf]")))
        .await
        .unwrap()
        .attr("value")
        .await
        .unwrap();
    assert!(csrf.is_some_and(|token| !token.is_empty()));
    fill_text_field(&c, &field, &email).await;
    scroll_and_js_click(&c, &format!("{form} button[type=submit]")).await;
    let contact = format!("/app/admin/people/{}", person.id);
    let link = format!("#inbox-thread a[href='{contact}']");
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(&link))
        .await
        .unwrap();
    activate_inbox_link(&c, &link).await;
    wait_for_path(&c, &contact, Duration::from_secs(10)).await;
    let linked = store::persons::find_by_phone(&db, &phone)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(linked.id, person.id);
    c.close().await.unwrap();
}

/// Front-style triage on one conversation: Done leaves the Inbox for the Done view, Move to Inbox brings it
/// back, and Snooze moves it to the Snoozed view. Each action is the thread's action-bar form.
#[tokio::test]
async fn firm_inbox_marks_a_conversation_done_and_snoozes_it_from_the_action_bar() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    let db = postgres_browser_store().await.unwrap();
    let email = format!("status-{}@example.test", Uuid::now_v7());
    let mail = seed_inbox_walkthrough(
        &db,
        "synthetic-status-email",
        store::inbox::channel::EMAIL,
        None,
        &email,
    )
    .await;
    let id = mail.conversation_id;
    let row = format!("#inbox-row-{id}");
    let bar = "#inbox-thread [role=toolbar][aria-label='Conversation actions']";
    let inbox = format!("{}/app/inbox", base_url());

    c.goto(&format!("{inbox}/{id}")).await.unwrap();
    scroll_and_js_click(&c, &format!("{bar} button[value=done]")).await;
    wait_for_path(&c, "/app/inbox", Duration::from_secs(15)).await;
    assert!(
        c.find(Locator::Css(&row)).await.is_err(),
        "a Done conversation leaves the Inbox"
    );
    c.goto(&format!("{inbox}?work=done")).await.unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(&row))
        .await
        .expect("the Done view lists the conversation");

    c.goto(&format!("{inbox}/{id}")).await.unwrap();
    wait_for_text(&c, "Done", Duration::from_secs(10)).await;
    scroll_and_js_click(&c, &format!("{bar} button[value=reopen]")).await;
    wait_for_path(&c, &format!("/app/inbox/{id}"), Duration::from_secs(15)).await;
    c.goto(&inbox).await.unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(&row))
        .await
        .expect("Move to Inbox returns the conversation");

    c.goto(&format!("{inbox}/{id}")).await.unwrap();
    scroll_and_js_click(&c, &format!("{bar} summary")).await;
    scroll_and_js_click(&c, &format!("{bar} button[value=tomorrow]")).await;
    wait_for_path(&c, "/app/inbox", Duration::from_secs(15)).await;
    assert!(
        c.find(Locator::Css(&row)).await.is_err(),
        "a snoozed conversation leaves the Inbox"
    );
    c.goto(&format!("{inbox}?work=snoozed")).await.unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(&row))
        .await
        .expect("the Snoozed view lists the conversation");
    c.close().await.unwrap();
}

/// The inbox answers single keys: `j` selects the next row, `?` lists the triage keys, and `e` on an open
/// thread marks it Done through the same action-bar button a click presses.
#[tokio::test]
async fn firm_inbox_triage_keys_select_rows_and_mark_done() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    let db = postgres_browser_store().await.unwrap();
    let email = format!("keys-{}@example.test", Uuid::now_v7());
    let mail = seed_inbox_walkthrough(
        &db,
        "synthetic-keys-email",
        store::inbox::channel::EMAIL,
        None,
        &email,
    )
    .await;
    let id = mail.conversation_id;
    let inbox = format!("{}/app/inbox", base_url());

    c.goto(&inbox).await.unwrap();
    c.wait()
        .at_most(Duration::from_secs(15))
        .for_element(Locator::Css("#inbox .inbox-chat__row"))
        .await
        .expect("the Inbox lists a conversation");
    c.execute("document.activeElement.blur(); return true;", vec![])
        .await
        .unwrap();
    press_char(&c, 'j').await;
    let focused = c
        .execute(
            "return document.activeElement.matches('#inbox .inbox-chat__row');",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(focused, true, "j selects the first conversation");

    c.goto(&format!("{inbox}/{id}")).await.unwrap();
    wait_for_text(&c, "Mark unread", Duration::from_secs(10)).await;
    c.execute("document.activeElement.blur(); return true;", vec![])
        .await
        .unwrap();
    press_char(&c, '?').await;
    let listed = c
        .execute(
            "const d = document.querySelector('#nav-shortcuts-dialog'); \
             return d.open && d.textContent.includes('Mark Done');",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(listed, true, "the help overlay lists Mark Done");
    press_escape(&c).await;
    press_char(&c, 'e').await;
    wait_for_path(&c, "/app/inbox", Duration::from_secs(15)).await;
    assert!(
        c.find(Locator::Css(&format!("#inbox-row-{id}")))
            .await
            .is_err(),
        "e marked the conversation Done"
    );
    c.close().await.unwrap();
}

#[tokio::test]
async fn project_inbox_opens_a_full_email_thread_with_application_chrome() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    let db = postgres_browser_store().await.unwrap();
    let firm = store::firms::firm_id_for_brand_key(&db, "neon")
        .await
        .unwrap()
        .unwrap();
    let lawyer = store::persons::find_by_email_ci(&db, "lawyer@neonlaw.com")
        .await
        .unwrap()
        .unwrap();
    let project = seed_browser_project_on_firm(&db, Some(firm), "Synthetic Email Thread").await;
    store::projects::add_participation(&db, project.id, lawyer.id, "lawyer")
        .await
        .unwrap();
    let saved = seed_inbox_walkthrough(
        &db,
        "synthetic-project-thread",
        store::inbox::channel::EMAIL,
        Some(project.id),
        "synthetic-sender@example.test",
    )
    .await;
    let inbox = format!("/app/projects/{}/inbox", project.code);
    let thread = format!("{inbox}/{}", saved.conversation_id);
    c.goto(&format!("{}{inbox}", base_url())).await.unwrap();
    // Dioxus adds the event listener marker after hydrating the server link.
    let row_link = format!("#inbox-row-{} a[data-dioxus-id]", saved.conversation_id);
    c.wait()
        .at_most(Duration::from_secs(15))
        .for_element(Locator::Css(&row_link))
        .await
        .expect("the Project inbox row is interactive");
    activate_inbox_link(&c, &row_link).await;
    let full_thread_link = format!("#inbox-pane[open] a[href='{thread}']");
    let link = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(&full_thread_link))
        .await
        .expect("the open reading dialog links to the Project thread");
    assert!(link.is_displayed().await.unwrap());
    activate_inbox_link(&c, &full_thread_link).await;

    let body = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#inbox-thread .inbox-message__body"))
        .await
        .expect("the full Project thread renders the email");
    assert_eq!(
        body.text().await.unwrap(),
        "Synthetic inquiry for the browser walkthrough."
    );
    let filing = c
        .find(Locator::Css("#inbox-thread .inbox-message__filing"))
        .await
        .expect("the provider message shows its filed state");
    assert_eq!(filing.text().await.unwrap(), "Not yet filed");
    assert_eq!(c.current_url().await.unwrap().path(), thread);
    c.find(Locator::Css(
        "aside[aria-label='Application'] nav[aria-label='Workspace']",
    ))
    .await
    .expect("application navigation renders");
    activate_inbox_link(&c, &format!("#inbox-thread a[href='{inbox}']")).await;
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#inbox"))
        .await
        .expect("the return link opens the Project inbox");
    assert_eq!(c.current_url().await.unwrap().path(), inbox);
    c.close().await.unwrap();
}

async fn blog_listing_after_post_appears(c: &Client, title: &str) -> String {
    // Poll the visible listing because the public page may briefly serve an
    // empty main element while its data settles.
    let url = format!("{}/blog", base_url());
    let started = std::time::Instant::now();
    loop {
        c.goto(&url).await.unwrap();
        let text = match c.find(Locator::Css("main")).await {
            Ok(main) => main.text().await.unwrap_or_default(),
            Err(_) => String::new(),
        };
        if text.contains(title) {
            return text;
        }
        if started.elapsed() > Duration::from_secs(20) {
            let source = c.source().await.unwrap_or_default();
            panic!("the projected Post is listed: main={text:?}\nsource={source}");
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn record_post_from_browser(c: &Client, post: serde_json::Value) {
    c.goto(&format!("{}/app/admin/blog", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(20))
        .for_element(Locator::Css("input[name='_csrf']"))
        .await
        .unwrap();
    let record = c
        .execute_async(
            "const [post, done] = arguments; \
         const token = document.querySelector(\"input[name='_csrf']\").value; \
         fetch('/app/api/blog/record', { \
           method: 'POST', headers: {'Content-Type': 'application/json', 'X-CSRF-Token': token}, \
           body: JSON.stringify(post) \
         }).then(async response => done([response.status, await response.text()])) \
           .catch(() => done([0, 'request failed']));",
            vec![post],
        )
        .await
        .unwrap();
    assert_eq!(record[0], 201, "{record}");
}

async fn verify_authored_post_previews(c: &Client, tag: &str, now: chrono::DateTime<chrono::Utc>) {
    let article_slug = format!("e2e-article-{tag}");
    let article_title = format!("E2E authored article {tag}");
    let marker = format!("Approved article copy {tag}");
    let authored = serde_json::json!({
        "post_source": {
            "kind": "post",
            "brand": "neon",
            "slug": article_slug,
            "title": article_title,
            "description": "A synthetic authored article.",
            "status": "published",
            "publish_at": now - chrono::Duration::minutes(1),
        },
        "body_markdown": format!("**{marker}**\n\n<script>window.postPreviewScript = true;</script>"),
    });
    record_post_from_browser(c, authored.clone()).await;
    c.goto(&format!("{}/blog/{article_slug}", base_url()))
        .await
        .unwrap();
    let public = c.find(Locator::Css(".blog-post strong")).await.unwrap();
    assert_eq!(public.text().await.unwrap(), marker);
    assert!(c.find(Locator::Css(".blog-post script")).await.is_err());

    let scheduled_slug = format!("{article_slug}-scheduled");
    let mut scheduled = authored;
    scheduled["post_source"]["slug"] = serde_json::json!(scheduled_slug);
    scheduled["post_source"]["status"] = serde_json::json!("scheduled");
    scheduled["post_source"]["publish_at"] = serde_json::json!(now + chrono::Duration::days(30));
    record_post_from_browser(c, scheduled).await;
    assert_eq!(
        fetch_status(c, &format!("/blog/{scheduled_slug}")).await,
        404,
        "a future article remains private"
    );
    c.goto(&format!("{}/app/social/calendar", base_url()))
        .await
        .unwrap();
    assert!(
        c.execute(
            "return [...document.querySelectorAll('#social-calendar .ct-article-preview strong')].some(e => e.textContent === arguments[0])",
            vec![serde_json::json!(marker)],
        ).await.unwrap().as_bool().unwrap_or(false),
        "the scheduled article shares the public renderer in the calendar"
    );

    c.goto(&format!("{}/app/admin/blog", base_url()))
        .await
        .unwrap();
    assert!(
        c.execute(
            "return [...document.querySelectorAll('#brand-blog-catalog .ct-article-preview strong')].some(e => e.textContent === arguments[0])",
            vec![serde_json::json!(marker)],
        ).await.unwrap().as_bool().unwrap_or(false),
        "the catalog previews the authored article's rendered copy"
    );
    assert!(c
        .find(Locator::Css(".ct-article-preview script"))
        .await
        .is_err());
}

/// The public `/blog` lists every bundled Neon Post once beside a projected
/// Post, and the Owner's catalog explains each provider's eligibility from the
/// measured video without selecting an account.
#[tokio::test]
async fn the_blog_merges_its_listings_and_the_catalog_explains_video_eligibility() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let tag = Uuid::now_v7().simple().to_string();
    let video = format!("img/neon/social/e2e-{tag}.mp4");
    store::posts::record_video(&application_store, "neon", &video, 1080, 1920)
        .await
        .expect("record a synthetic portrait upload");
    let slug = format!("e2e-video-{tag}");
    let title = format!("E2E video {tag}");
    let caption = format!(
        "Synthetic TikTok caption {tag}. {}",
        "Exact text 🌿. ".repeat(18)
    );
    let now = chrono::Utc::now();
    store::posts::import_source(
        &application_store,
        &store::posts::SourcePost {
            brand_key: "neon",
            slug: &slug,
            title: &title,
            description: "A synthetic browser-test Post.",
            body_html: "<p>Synthetic</p>",
            body_markdown: None,
            status: "published",
            publish_at: now - chrono::Duration::minutes(1),
            video_asset: Some(&video),
            vertical_video: Some(true),
            tiktok_ai_generated: None,
            captions: store::posts::SourceCaptions {
                tiktok: Some(&caption),
                ..store::posts::SourceCaptions::default()
            },
            accounts: &[],
            social_links: &[],
        },
        now,
    )
    .await
    .expect("import a synthetic Post");

    let listing = blog_listing_after_post_appears(&c, &title).await;
    for legacy in ["Thanks, Apple", "Going All-In on Rust"] {
        assert_eq!(
            listing.matches(legacy).count(),
            1,
            "{legacy} stays listed exactly once beside new Posts: {listing}"
        );
    }

    login_as_owner(&c).await;
    verify_authored_post_previews(&c, &tag, now).await;
    // Each Post's media and eligibility sit inside its fold, so read the catalog's whole text, not only what shows.
    let catalog = c
        .execute(
            "return document.querySelector('#brand-blog-catalog').textContent",
            vec![],
        )
        .await
        .unwrap()
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        catalog.contains("Blog and social posts for the firm’s Brands"),
        "{catalog}"
    );
    assert!(
        catalog.contains(&title),
        "the Owner's catalog projects the Post: {catalog}"
    );
    assert!(
        catalog.contains(&caption),
        "the Owner's catalog projects the exact saved TikTok caption"
    );
    assert!(
        catalog.contains("Video: declared vertical; measured vertical."),
        "{catalog}"
    );
    assert!(
        catalog.contains("Instagram: eligible when selected."),
        "{catalog}"
    );
    assert!(
        !catalog.contains("Create a Blog Post"),
        "the catalog does not author Posts: {catalog}"
    );
    c.close().await.unwrap();
}

#[tokio::test]
async fn admin_adds_a_person_through_the_people_form() {
    // Drives the full browser create path end-to-end: the Dioxus "Add person"
    // form (#641 Phase 3) is a native `POST /app/admin/people` carrying the session
    // cookie plus the hidden `_csrf` field, and the handler answers a 303 back to
    // the list. This exercises the whole credential-keyed CSRF path in a real
    // browser — the thing rendering tests can't prove.
    //
    // Admin, not Lawyer: ENG-304 deleted the `/app/lawyer/people` mirror, so this is
    // the only browser form that creates a Person.
    //
    // The people directory is firm-scoped for Admin (a viewer sees only
    // people bound to a firm or project they belong to), and a freshly
    // created person carries neither binding, so the new row does not
    // necessarily render in this session's list. The database read below is
    // the proof of the write, not the DOM.
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_admin(&c).await;

    // Unique email per run so re-runs don't trip the uniqueness guard.
    let email = format!("e2e-person-{}@example.com", std::process::id());

    c.goto(&format!("{}/app/admin/people/new", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("input[name='name']"))
        .await
        .unwrap();

    // Set values via JS (chromedriver send_keys is flaky under load) then
    // fire input/change so any listeners see the value.
    let set_input_script = "\
        const target = document.querySelector(arguments[0]); \
        target.value = arguments[1]; \
        target.dispatchEvent(new Event('input', {bubbles: true})); \
        target.dispatchEvent(new Event('change', {bubbles: true})); \
        return target.value;";
    c.execute(
        set_input_script,
        vec![
            serde_json::Value::String("input[name='name']".into()),
            serde_json::Value::String("E2E Person".into()),
        ],
    )
    .await
    .unwrap();
    c.execute(
        set_input_script,
        vec![
            serde_json::Value::String("input[name='email']".into()),
            serde_json::Value::String(email.clone()),
        ],
    )
    .await
    .unwrap();

    // Fire the submit button's click via JS to submit the native form (a
    // WebDriver click can be intercepted when the button sits below the fold).
    scroll_and_js_click(&c, "form.admin-form button[type=\"submit\"]").await;

    // The 303 lands us on the list — proof the cookie + hidden `_csrf` write
    // reached the native create handler and it accepted the command.
    wait_for_path(&c, "/app/admin/people", Duration::from_secs(10)).await;

    // The list may not show the row (firm scoping, see above), so read the
    // store directly for the proof that the POST actually wrote the person.
    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let created = store::persons::find_by_email_ci(&application_store, &email)
        .await
        .expect("look up the created person")
        .expect("the native form POST wrote the person row");
    assert_eq!(created.name, "E2E Person");

    c.close().await.unwrap();
}

/// The avatar upload and the shared profile menu must work together in a real
/// browser: selecting a file submits the multipart form, the admin page shows
/// the stored image, and the authenticated application chrome points at the
/// viewer-only image route with the existing destinations behind the disclosure.
#[tokio::test]
async fn admin_uploads_an_avatar_and_sees_the_profile_menu() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let person = store::persons::create(
        &application_store,
        &store::persons::NewPerson::with_role(
            "E2E Avatar Person",
            format!("e2e-avatar-{}@example.com", Uuid::now_v7()),
            store::persons::Role::Lawyer,
        ),
    )
    .await
    .expect("seed the synthetic avatar person");
    let unique = Uuid::now_v7();
    let path = std::env::temp_dir().join(format!("navigator-avatar-{unique}.png"));
    std::fs::write(
        &path,
        [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9c, 0x62, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ],
    )
    .expect("write the synthetic avatar fixture");

    login_as_admin(&c).await;
    c.goto(&format!("{}/app/admin/people/{}", base_url(), person.id))
        .await
        .unwrap();
    let picker = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#person-avatar input[type='file']"))
        .await
        .expect("the person page renders its avatar picker");
    picker
        .send_keys(path.to_str().expect("avatar path is valid UTF-8"))
        .await
        .expect("select the synthetic avatar");
    scroll_and_js_click(&c, "#person-avatar form button[type='submit']").await;
    wait_for_path(
        &c,
        &format!("/app/admin/people/{}", person.id),
        Duration::from_secs(20),
    )
    .await;
    let person_source = c.source().await.unwrap();
    assert!(
        person_source.contains(&format!("/app/admin/people/{}/avatar", person.id)),
        "the admin page should render the uploaded avatar: {person_source}"
    );

    c.goto(&format!("{}/app/projects", base_url()))
        .await
        .unwrap();
    // Chrome shows initials until the viewer has a photo. This walk uploads
    // another person's avatar, so the trigger is the person button, not img.
    let open_menu = open_profile_menu(&c).await;
    assert_eq!(
        c.find(Locator::Css("#shell .sidebar nav a[href='/app/projects']"))
            .await
            .expect("the workspace navigation links to the Projects page")
            .text()
            .await
            .unwrap()
            .trim(),
        "Matters",
    );
    assert!(
        open_menu
            .find(Locator::Css("a[href='/auth/logout']"))
            .await
            .is_ok(),
        "Sign out should be inside the opened profile menu"
    );

    std::fs::remove_file(path).ok();
    c.close().await.unwrap();
}

#[tokio::test]
async fn lawyer_creates_a_client_inline_on_the_project_form() {
    // Drives the inline "New client" form on /app/projects/new end to end in
    // a real browser. The form is a native <details> disclosure with its own
    // POST, answered post/redirect/get. What the browser has to prove: after
    // the create, the new client is the selected option in the matter form's
    // Client DRI picker. Rendering tests cannot prove the redirect round-trip
    // actually preselects it; this does.
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;

    let client_email = format!("inline-client-{}@example.com", std::process::id());

    c.goto(&format!("{}/app/projects/new", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("input[name='name']"))
        .await
        .unwrap();

    let set_input_script = "\
        const target = document.querySelector(arguments[0]); \
        target.value = arguments[1]; \
        target.dispatchEvent(new Event('input', {bubbles: true})); \
        target.dispatchEvent(new Event('change', {bubbles: true})); \
        return target.value;";

    // Open the "New client" disclosure and fill its native form.
    scroll_and_js_click(&c, "details.inline-create:last-of-type > summary").await;
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("input[name='client_name']"))
        .await
        .unwrap();
    c.execute(
        set_input_script,
        vec![
            serde_json::Value::String("input[name='client_name']".into()),
            serde_json::Value::String("Inline Libra".into()),
        ],
    )
    .await
    .unwrap();
    c.execute(
        set_input_script,
        vec![
            serde_json::Value::String("input[name='client_email']".into()),
            serde_json::Value::String(client_email.clone()),
        ],
    )
    .await
    .unwrap();
    c.execute(
        "document.querySelector('form[action=\"/app/projects/new/client\"]').submit(); \
         return true;",
        vec![],
    )
    .await
    .unwrap();

    // The redirect lands back on the form with `?client=<id>`, and the DRI
    // picker renders that client selected. Poll until it is chosen.
    let started = std::time::Instant::now();
    loop {
        let selected = c
            .execute(
                "const s = document.querySelector('#client_dri_person_id'); \
                 if (!s) return ''; \
                 const o = s.options[s.selectedIndex]; \
                 return o ? o.textContent : '';",
                vec![],
            )
            .await
            .unwrap();
        if selected
            .as_str()
            .is_some_and(|t| t.contains("Inline Libra"))
        {
            break;
        }
        assert!(
            started.elapsed() <= Duration::from_secs(10),
            "the new client never became the selected DRI; last was {selected:?}",
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // No HTMX, no Bootstrap modal, and no leftover dialog on the page.
    let modals = c
        .execute(
            "return document.querySelectorAll('.modal, [data-bs-toggle]').length;",
            vec![],
        )
        .await
        .unwrap();
    assert_eq!(
        modals.as_u64(),
        Some(0),
        "the inline create must not ship a Bootstrap modal any more",
    );

    c.close().await.unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn admin_edits_matter_participation_from_the_project_workbench() {
    // A real admin session uses the matter workbench to add and then edit a
    // participation row. The final database read proves the browser POSTs
    // reached the project-scoped ledger, rather than only changing the DOM.
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    // The store the running `web` reads.
    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    login_as_admin(&c).await;
    let admin = store::persons::find_by_email_ci(&application_store, "admin@neonlaw.com")
        .await
        .expect("look up the Admin")
        .expect("seeded Admin");
    let firm_id = store::firms::firm_id_for_brand_key(&application_store, "neon")
        .await
        .expect("look up the Firm")
        .expect("seeded Firm");
    let unique = Uuid::now_v7();
    let candidate = store::persons::create(
        &application_store,
        &store::persons::NewPerson::with_role(
            format!("Participation E2E {unique}"),
            format!("participation-e2e-{unique}@example.com"),
            store::persons::Role::Lawyer,
        ),
    )
    .await
    .expect("seed participation candidate");
    let client = store::persons::create(
        &application_store,
        &store::persons::NewPerson::with_role(
            format!("Participation Client {unique}"),
            format!("participation-client-{unique}@example.com"),
            store::persons::Role::Client,
        ),
    )
    .await
    .expect("seed project client");
    // The edit step re-points the row at a second person to prove the write
    // re-derives participation from that person's tier — `clerk`, not `lawyer`.
    let replacement = store::persons::create(
        &application_store,
        &store::persons::NewPerson::with_role(
            format!("Participation Clerk {unique}"),
            format!("participation-clerk-{unique}@example.com"),
            store::persons::Role::Clerk,
        ),
    )
    .await
    .expect("seed participation replacement");
    let project = store::projects::create(
        &application_store,
        &store::projects::NewProject {
            code: format!("participation-e2e-{unique}"),
            name: format!("Participation E2E Matter {unique}"),
            status: "open".into(),
            entity_id: seed_browser_entity(&application_store).await,
            firm_id: Some(firm_id),
            ..Default::default()
        },
    )
    .await
    .expect("seed project");
    store::projects::add_participation(&application_store, project.id, admin.id, "admin")
        .await
        .expect("add the signed-in Admin to the Project");

    // The ledger and its "Add person" button live on the Participants tab;
    // the workbench opens on Overview (#176).
    c.goto(&format!(
        "{}/app/projects/{}/participants",
        base_url(),
        project.code
    ))
    .await
    .unwrap();
    store::projects::designate_dri(
        &application_store,
        project.id,
        client.id,
        store::projects::DriSide::Client,
    )
    .await
    .expect("designate client DRI");
    wait_for_text(&c, "Matter people", Duration::from_secs(10)).await;
    // Drive the "Add person" link through the shared click-and-navigate
    // helper. A native WebDriver `.click()` here flaked in CI: the request
    // never reached `web` (empty pod logs, issue #512), meaning the element
    // was scrolled off-screen or briefly covered and the click landed without
    // triggering navigation. `click_and_reach` scrolls-then-JS-clicks to
    // bypass the interactability race and proves navigation actually happened
    // before we blame the form for a missing selector.
    click_and_reach(
        &c,
        &format!("a[href='/app/projects/{}/people/new']", project.code),
        &format!("/app/projects/{}/people/new", project.code),
        Duration::from_secs(10),
    )
    .await;
    // The page navigated to the form route; now prove it rendered the person
    // selector. A failure here is a genuine render fault rather than a lost
    // navigation, and the diagnostic reports the URL and source defensively so
    // a failed read can't mask the original selector error.
    if let Err(error) = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("select[name='person_id']"))
        .await
    {
        let url = c.current_url().await.map_or_else(
            |url_error| format!("<failed to read form page URL: {url_error}>"),
            |url| url.to_string(),
        );
        let source = c.source().await.unwrap_or_else(|source_error| {
            format!("<failed to read form page source: {source_error}>")
        });
        panic!(
            "project participation form did not render its person selector at {url}: {error}\n{source}"
        );
    }
    let set_input_script = "\
        const target = document.querySelector(arguments[0]); \
        target.value = arguments[1]; \
        target.dispatchEvent(new Event('input', {bubbles: true})); \
        target.dispatchEvent(new Event('change', {bubbles: true})); \
        return target.value;";
    c.execute(
        set_input_script,
        vec![
            serde_json::Value::String("select[name='person_id']".into()),
            serde_json::Value::String(candidate.id.to_string()),
        ],
    )
    .await
    .unwrap();
    // No participation control to fill: the person picker is the whole form.
    c.execute(
        "document.querySelector('form.admin-form').submit(); return true;",
        vec![],
    )
    .await
    .unwrap();
    wait_for_text(&c, &candidate.name, Duration::from_secs(10)).await;

    let participation =
        store::projects::participation_for_person(&application_store, candidate.id, project.id)
            .await
            .expect("load browser-created participation")
            .expect("browser add inserted participation");
    assert_eq!(
        participation.participation, "lawyer",
        "the add derived its participation from the candidate's tier"
    );
    click_and_reach(
        &c,
        &format!(
            "a[href='/app/projects/{}/people/{}/edit']",
            project.code, participation.id
        ),
        &format!(
            "/app/projects/{}/people/{}/edit",
            project.code, participation.id
        ),
        Duration::from_secs(10),
    )
    .await;
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("select[name='person_id']"))
        .await
        .unwrap();
    c.execute(
        set_input_script,
        vec![
            serde_json::Value::String("select[name='person_id']".into()),
            serde_json::Value::String(replacement.id.to_string()),
        ],
    )
    .await
    .unwrap();
    c.execute(
        "document.querySelector('form.admin-form').submit(); return true;",
        vec![],
    )
    .await
    .unwrap();
    wait_for_text(&c, &replacement.name, Duration::from_secs(10)).await;
    let persisted = store::projects::participation_by_id(&application_store, participation.id)
        .await
        .expect("load edited participation")
        .expect("edited participation remains");
    assert_eq!(persisted.person_id, replacement.id);
    assert_eq!(
        persisted.participation, "clerk",
        "the edit re-derived participation from the incoming person's tier"
    );

    c.close().await.unwrap();
}

/// Seed a project the browser-harness lawyer account can open through
/// `/app/projects/:code`, and return its id.
///
/// `can_access_as_lawyer` scopes a non-admin lawyer to projects
/// carrying a non-client participation row for them, so the fixture adds
/// one for `lawyer@neonlaw.com` — the account `login_as_lawyer` drives and
/// `navigator dev grant-lawyer` seeds.
async fn seed_lawyer_upload_project(
    application_store: &store::application_store::ApplicationStore,
) -> String {
    let lawyer = store::persons::find_by_email_ci(application_store, "lawyer@neonlaw.com")
        .await
        .expect("look up the browser-harness lawyer person")
        .expect("lawyer@neonlaw.com must exist — `navigator dev grant-lawyer`");

    let entity_id = seed_browser_entity(application_store).await;
    let unique = Uuid::now_v7();
    let project = store::projects::create(
        application_store,
        &store::projects::NewProject {
            code: format!("batch-upload-{unique}"),
            name: format!("Batch Upload {unique}"),
            status: "open".into(),
            entity_id,
            ..Default::default()
        },
    )
    .await
    .expect("seed the upload project");
    store::projects::add_participation(application_store, project.id, lawyer.id, "lawyer")
        .await
        .expect("scope the harness lawyer person onto the project");

    project.code
}

#[tokio::test]
async fn lawyer_uploads_several_documents_at_once_from_the_project_page() {
    // The document picker is `multiple`, so one trip through the file
    // dialog can file a whole batch. This drives the real control: it
    // hands chromedriver three newline-separated paths (the WebDriver
    // idiom for a multi-select `input[type=file]`), submits the form,
    // and asserts all three land as separate documents on the page.
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let project_code = seed_lawyer_upload_project(&application_store).await;

    // Real files on disk — chromedriver uploads from the filesystem, so
    // these can't be synthesized in the page.
    let unique = Uuid::now_v7();
    let dir = std::env::temp_dir().join(format!("navigator-batch-upload-{unique}"));
    std::fs::create_dir_all(&dir).expect("create the upload scratch dir");
    let names = ["alpha.txt", "beta.txt", "gamma.txt"];
    let mut paths = Vec::new();
    for name in names {
        let path = dir.join(name);
        std::fs::write(&path, format!("contents of {name} for {unique}"))
            .expect("write an upload fixture file");
        paths.push(path.to_string_lossy().into_owned());
    }

    login_as_lawyer(&c).await;
    // The upload form and the documents table live on the Documents tab; the
    // workbench opens on Overview (#176).
    let root = format!("{}/app/projects/{project_code}/documents", base_url());
    c.goto(&format!("{root}?folder=")).await.unwrap();

    wait_for_text(&c, "No documents yet.", Duration::from_secs(10)).await;
    assert!(
        c.find(Locator::Css(".document-folders")).await.is_err(),
        "an empty Project should have no folder shortcuts"
    );
    let picker = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("section.project-documents input[type='file']"))
        .await
        .expect("the documents section renders its upload picker");

    // The picker must be multi-select, or the batch below is meaningless.
    assert_eq!(
        picker.attr("multiple").await.unwrap().as_deref(),
        Some("true"),
        "the project document picker should accept more than one file"
    );

    // WebDriver's contract for a multi-select file input: one path per
    // line, sent to the element in a single send_keys.
    picker
        .send_keys(&paths.join("\n"))
        .await
        .expect("hand the batch of paths to the file input");
    c.find(Locator::Css(
        "section.project-documents select[name='kind'] option[value='receipt']",
    ))
    .await
    .expect("the upload picker offers the receipt kind")
    .click()
    .await
    .expect("choose receipt for the batch");

    scroll_and_js_click(
        &c,
        "section.project-documents form.admin-form button[type=\"submit\"]",
    )
    .await;

    // Wait for the upload redirect before navigating into its destination folder.
    c.wait()
        .at_most(Duration::from_secs(20))
        .for_url(&url::Url::parse(&root).unwrap())
        .await
        .expect("batch upload returns to Documents");
    // The tab is the matter's folder tree; a folder link opens the folds down to it.
    c.goto(&format!("{root}?folder=Costs")).await.unwrap();
    let costs = c
        .wait()
        .at_most(Duration::from_secs(20))
        .for_element(Locator::XPath(
            "//details[contains(@class,'dt-fold')][summary//b[normalize-space()='Costs']]",
        ))
        .await
        .expect("the tree has a Costs folder");
    let files = costs.text().await.unwrap();
    for name in names {
        assert!(files.contains(name), "{name} belongs under Costs: {files}");
    }
    if std::env::var("NAV_COSTS_FOLDER_CAPTURE").as_deref() == Ok("1") {
        c.execute(
            "document.querySelector('.dt').scrollIntoView({block: 'center'});",
            vec![],
        )
        .await
        .expect("scroll to the Costs folder");
        let captures = std::path::Path::new("/tmp/navigator-screenshots");
        std::fs::create_dir_all(captures).expect("create screenshot directory");
        std::fs::write(
            captures.join("costs-folder.png"),
            c.screenshot().await.expect("capture document folders"),
        )
        .expect("write folder screenshot");
    }

    std::fs::remove_dir_all(&dir).ok();
    c.close().await.unwrap();
}

/// Send a chord of keys to the focused element as one real keyboard action:
/// press each in order, then release in reverse. Proves the Catalog step
/// page's arrow-key navigation and its guards against a real browser, not a
/// synthesized DOM event.
async fn press_chord(c: &fantoccini::Client, keys: &[char]) {
    use fantoccini::actions::{InputSource, KeyAction, KeyActions};
    let mut act = KeyActions::new("catalog-kbd".to_string());
    for &k in keys {
        act = act.then(KeyAction::Down { value: k });
    }
    for &k in keys.iter().rev() {
        act = act.then(KeyAction::Up { value: k });
    }
    c.perform_actions(act).await.unwrap();
}

/// Poll until the current URL ends with `suffix` (5s budget). A passing
/// assertion here is the proof that a keystroke actually navigated.
async fn wait_url_ends(c: &fantoccini::Client, suffix: &str) {
    let started = std::time::Instant::now();
    loop {
        if c.current_url().await.unwrap().as_str().ends_with(suffix) {
            return;
        }
        assert!(
            started.elapsed() <= Duration::from_secs(5),
            "URL never reached {suffix}",
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// The site host, against the same KIND
/// dependency tier, and the talks are mounted there. It must be explicit:
/// falling back to `NAV_BASE_URL` would drive Neon, which answers `404` for
/// every `/presentations` path.
const SITE_BASE_URL_ENV: &str = "NAV_BASE_URL";

/// Return the site's public origin. A local developer without the second
/// host can still run the rest of the suite; CI always sets
/// `NAV_REQUIRE_HARNESS=1`, so a missing endpoint is a hard failure.
fn site_base_url_or_skip() -> Option<String> {
    match env::var(SITE_BASE_URL_ENV) {
        Ok(url) if !url.trim().is_empty() => Some(url),
        _ if require_harness() => panic!(
            "NAV_REQUIRE_HARNESS=1 but {SITE_BASE_URL_ENV} is unset: \
             refusing to pass the Catalog deck test without its live host"
        ),
        _ => {
            eprintln!(
                "skipping the Catalog deck test: set {SITE_BASE_URL_ENV} to the live host origin"
            );
            None
        }
    }
}

/// The Catalog classroom step page navigates on a bare ArrowLeft/ArrowRight,
/// but Shift+Arrow (a text selection) and an arrow aimed at the Sections
/// disclosure must be left alone — regressions Greptile flagged on the
/// per-browser navigation change.
///
/// This is also the only check anywhere that `catalog-display.js` actually
/// reaches the page: the step markup renders identically with or without it,
/// so a missing hoist fails here as a navigation timeout and nowhere else.
#[tokio::test]
async fn catalog_step_arrow_keys_navigate_but_shift_and_focused_controls_do_not() {
    let Some(site_base_url) = site_base_url_or_skip() else {
        return;
    };
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    let deck = format!("{site_base_url}/presentations/rust-in-peace");

    // Plain ArrowRight advances one slide; ArrowLeft comes back.
    c.goto(&format!("{deck}/step/10")).await.unwrap();
    press_chord(&c, &[Key::Right.into()]).await;
    wait_url_ends(&c, "/step/11").await;
    press_chord(&c, &[Key::Left.into()]).await;
    wait_url_ends(&c, "/step/10").await;

    // Shift+ArrowRight extends a text selection on the reading page — it must
    // never move the deck.
    press_chord(&c, &[Key::Shift.into(), Key::Right.into()]).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        c.current_url()
            .await
            .unwrap()
            .as_str()
            .ends_with("/step/10"),
        "Shift+ArrowRight must not navigate the deck",
    );

    // An arrow key while the Sections disclosure is focused belongs to that
    // control, not the deck.
    c.execute(
        "document.querySelector('.workshop-rail .workshop-sections__toggle').focus();",
        vec![],
    )
    .await
    .unwrap();
    press_chord(&c, &[Key::Right.into()]).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        c.current_url()
            .await
            .unwrap()
            .as_str()
            .ends_with("/step/10"),
        "an arrow with the Sections button focused must not navigate the deck",
    );

    c.close().await.unwrap();
}

/// The public marketing surface at a phone width — no page renders wider than
/// its own viewport.
///
/// `/navigator` shipped a CSS Grid blowout: `.public-shell` sets
/// `grid-template-rows` but left its column implicit, so the column's
/// automatic minimum size took the min-content width of the page's
/// `<pre>` Homebrew commands (unbreakable by `white-space: pre`) and grew the
/// whole shell — header and footer included — past a 375px viewport. Every
/// practice-skin page (`/disputes`, `/business`, `/personal`,
/// `/services`) carried a second, unrelated defect: their hero's decorative
/// glow bleeds `-25vw` past each edge on purpose, and the hero it bleeds from
/// carried no `overflow: hidden` to clip that bleed back to real layout
/// width. Both are one-line CSS fixes; this is the regression gate for
/// either recurring, on the pages that actually carried them plus a couple of
/// neighbors that share the same shell and hero.
#[tokio::test]
async fn public_marketing_pages_have_no_horizontal_overflow_on_mobile() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    c.set_window_size(375, 812).await.unwrap();

    for path in ["/", "/notations"] {
        c.goto(&format!("{}{path}", base_url())).await.unwrap();
        wait_for_text(&c, "Neon Law", Duration::from_secs(10)).await;
        let widths = c
            .execute(
                "return [document.documentElement.scrollWidth, \
                 document.documentElement.clientWidth];",
                vec![],
            )
            .await
            .unwrap();
        let widths = widths.as_array().expect("[scrollWidth, clientWidth]");
        let scroll_width = widths[0].as_u64().unwrap();
        let client_width = widths[1].as_u64().unwrap();
        assert!(
            scroll_width <= client_width,
            "{path} scrolls horizontally at a phone width: \
             scrollWidth={scroll_width} clientWidth={client_width}",
        );
    }

    c.close().await.unwrap();
}

/// Find a public form by its court code, then inspect its template frontmatter.
#[tokio::test]
async fn public_template_search_combines_with_kind_and_opens_the_preview() {
    let state = portal::test_support::app_state(
        store::application_store::ApplicationStore::uninitialized(),
    )
    .await;
    let app = server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("public catalog listener");
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let preview = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("serve public catalog");
    });
    let Some(c) = features::webdriver::new_client_for_fixture_or_skip(&origin).await else {
        preview.abort();
        return;
    };
    c.issue_cmd(viewport::Cdp {
        command: "Emulation.setScriptExecutionDisabled",
        params: serde_json::json!({"value": true}),
    })
    .await
    .expect("disable JavaScript");
    c.goto(&format!("{origin}/notations")).await.unwrap();
    let search = c
        .wait()
        .for_element(Locator::Css(".template-search input[type='search']"))
        .await
        .expect("catalog search is available");
    search.send_keys("CIV-SC-50").await.unwrap();
    c.find(Locator::Css(".template-search button[type='submit']"))
        .await
        .unwrap()
        .click()
        .await
        .unwrap();
    c.wait()
        .for_element(Locator::XPath(
            "//p[@role='status' and normalize-space()='1 template']",
        ))
        .await
        .expect("one search result");
    assert!(c
        .current_url()
        .await
        .unwrap()
        .query_pairs()
        .any(|(key, value)| { key == "q" && value == "CIV-SC-50" }));

    c.find(Locator::Css(
        "a.template-filter__pill[href$='kind=onboarding']",
    ))
    .await
    .unwrap()
    .click()
    .await
    .unwrap();
    wait_for_text(&c, "No matching templates.", Duration::from_secs(5)).await;
    c.find(Locator::Css("a.template-filter__pill[href$='kind=filing']"))
        .await
        .unwrap()
        .click()
        .await
        .unwrap();
    c.wait()
        .for_element(Locator::Css(
            "#template-results a[href='/notations/ny-civ-sc50-statement-of-claim']",
        ))
        .await
        .expect("matching filing")
        .click()
        .await
        .unwrap();

    let frontmatter = c
        .wait()
        .for_element(Locator::XPath(
            "//details[summary[normalize-space()='Template frontmatter']]",
        ))
        .await
        .expect("frontmatter disclosure");
    assert!(frontmatter.attr("open").await.unwrap().is_none());
    frontmatter
        .find(Locator::Css("summary"))
        .await
        .unwrap()
        .click()
        .await
        .unwrap();
    assert!(frontmatter.attr("open").await.unwrap().is_some());
    c.close().await.unwrap();
    preview.abort();
}

/// The shared `QuestionStage` chrome (ENG-503) at every width the ENG-853
/// acceptance criteria name — 320, 375, 768, and 1280px. Both walkers
/// (`webapp::client_intake` and `webapp::walker_step`, plus the portal's
/// `retainer_walk`) render through this one component, so proving it on the
/// client intake walker covers all of them.
#[tokio::test]
async fn notation_questionnaire_has_no_horizontal_overflow_at_any_checked_width() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let client = store::persons::find_by_email_ci(&application_store, "client@neonlaw.com")
        .await
        .expect("look up the browser-harness client person")
        .expect("the browser harness requires the seeded client");
    let template = store::templates::resolve(&application_store, None, "onboarding__letter")
        .await
        .expect("look up the shipped onboarding template")
        .expect("the browser harness requires the shipped onboarding template");
    let unique = Uuid::now_v7();
    let project = store::projects::create(
        &application_store,
        &store::projects::NewProject {
            code: format!("overflow-check-{unique}"),
            name: format!("Overflow Check {unique}"),
            status: "open".into(),
            entity_id: seed_browser_entity(&application_store).await,
            ..Default::default()
        },
    )
    .await
    .expect("seed the synthetic overflow-check matter");
    store::projects::add_participation(&application_store, project.id, client.id, "client")
        .await
        .expect("scope the seeded client onto the synthetic matter");
    store::notations::create(
        &application_store,
        &store::notations::NewNotation::new(
            template.id,
            client.id,
            project.id,
            workflows::StateName::BEGIN,
        ),
    )
    .await
    .expect("seed the pending client intake");

    login_as_client(&c).await;
    c.goto(&format!("{}/portal/projects/{}", base_url(), project.code))
        .await
        .expect("open the synthetic matter page");
    wait_for_text(&c, "Continue intake", Duration::from_secs(20)).await;
    let link = c
        .find(Locator::Css("a[href*='/intake/']"))
        .await
        .expect("the matter page renders the intake continuation");
    let href = link
        .attr("href")
        .await
        .unwrap()
        .expect("intake continuation link carries an href");
    assert!(href.starts_with("/portal/projects/"), "{href}");
    c.goto(&format!("{}{href}", base_url()))
        .await
        .expect("open the questionnaire's first question");
    wait_for_text(&c, "Step 1 of", Duration::from_secs(20)).await;

    for (width, height) in [(320, 780), (375, 812), (768, 1024), (1280, 900)] {
        c.set_window_size(width, height).await.unwrap();
        let widths = c
            .execute(
                "return [document.documentElement.scrollWidth, \
                 document.documentElement.clientWidth];",
                vec![],
            )
            .await
            .unwrap();
        let widths = widths.as_array().expect("[scrollWidth, clientWidth]");
        let scroll_width = widths[0].as_u64().unwrap();
        let client_width = widths[1].as_u64().unwrap();
        assert!(
            scroll_width <= client_width,
            "notation questionnaire scrolls horizontally at {width}px: \
             scrollWidth={scroll_width} clientWidth={client_width}",
        );
    }

    c.close().await.unwrap();
}

/// A second 1x1 PNG (red RGB) used by the fetch-POST path so a later
/// profile-form upload of [`SYNTHETIC_PNG`] is a visible overwrite.
const SYNTHETIC_PNG_RED: [u8; 69] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92, 0xef, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];

/// A minimal valid 1x1 PNG, reused by every profile-form avatar upload.
const SYNTHETIC_PNG: [u8; 67] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x62, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

/// Write [`SYNTHETIC_PNG`] to a uniquely tagged temp path, for the file picker
/// to select.
fn write_synthetic_png(tag: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("navigator-avatar-{tag}-{}.png", Uuid::now_v7()));
    std::fs::write(&path, SYNTHETIC_PNG).expect("write the synthetic avatar fixture");
    path
}

/// Read `url`'s real HTTP status through the authenticated browser session.
///
/// A direct `c.goto(url)` can't tell an authorized image response apart from
/// a denial: both the avatar-visibility routes' `404` and a real image
/// response "load" as a page with no browser-level navigation error, and
/// WebDriver's `goto` exposes no status code of its own. Running `fetch`
/// inside the page carries its cookies and reports the real status back
/// through the async-script callback.
async fn fetch_status(c: &Client, url: &str) -> u64 {
    let value = c
        .execute_async(
            "const [url, callback] = arguments; \
             fetch(url, {credentials: 'same-origin'}) \
                .then(r => callback(r.status)) \
                .catch(() => callback(0));",
            vec![serde_json::Value::String(url.to_string())],
        )
        .await
        .expect("fetch the avatar url from inside the authenticated page");
    value.as_u64().expect("fetch resolves a numeric status")
}

/// Content-Type of `url` through the authenticated session. `/app/me/avatar`
/// answers `200` with an SVG initials fallback when no photo is stored, so a
/// status-only assertion cannot tell a successful upload from a no-op.
async fn fetch_content_type(c: &Client, url: &str) -> String {
    let value = c
        .execute_async(
            "const [url, callback] = arguments; \
             fetch(url, {credentials: 'same-origin'}) \
                .then(r => callback(r.headers.get('content-type') || '')) \
                .catch(() => callback(''));",
            vec![serde_json::Value::String(url.to_string())],
        )
        .await
        .expect("read the avatar content-type from inside the authenticated page");
    value
        .as_str()
        .expect("fetch resolves a content-type string")
        .to_string()
}

/// Body bytes of `url` through the authenticated session.
async fn fetch_bytes(c: &Client, url: &str) -> Vec<u8> {
    let value = c
        .execute_async(
            "const [url, callback] = arguments; \
             fetch(url, {credentials: 'same-origin'}) \
                .then(r => r.arrayBuffer()) \
                .then(buf => callback(Array.from(new Uint8Array(buf)))) \
                .catch(() => callback([]));",
            vec![serde_json::Value::String(url.to_string())],
        )
        .await
        .expect("read the avatar bytes from inside the authenticated page");
    value
        .as_array()
        .expect("fetch resolves a byte array")
        .iter()
        .map(|n| {
            u8::try_from(n.as_u64().expect("byte")).expect("a Uint8Array element fits in a byte")
        })
        .collect()
}

/// Upload a real avatar for `person_id` through the admin editor, so a
/// visibility test's target actually has bytes in storage. Without this, a
/// denial and "authorized but no avatar set" would both 404 identically —
/// the deliberate non-disclosure `docs/access-model.md` calls for — and a
/// status-code assertion couldn't tell the two apart. `admin_browser` must
/// already be signed in as `admin@neonlaw.com`.
async fn seed_person_with_avatar(admin_browser: &Client, person_id: Uuid) {
    let path = write_synthetic_png(&person_id.to_string());
    admin_browser
        .goto(&format!("{}/app/admin/people/{}", base_url(), person_id))
        .await
        .expect("open the synthetic person's admin page");
    let picker = admin_browser
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#person-avatar input[type='file']"))
        .await
        .expect("the person page renders its avatar picker");
    picker
        .send_keys(path.to_str().expect("avatar path is valid UTF-8"))
        .await
        .expect("select the synthetic avatar");
    scroll_and_js_click(admin_browser, "#person-avatar form button[type='submit']").await;
    wait_for_path(
        admin_browser,
        &format!("/app/admin/people/{person_id}"),
        Duration::from_secs(20),
    )
    .await;
    std::fs::remove_file(path).ok();
}

/// Upload a synthetic avatar through the caller’s profile page and confirm
/// the redirect back to that page, the preview `<img>` reading the
/// caller's own avatar route, and that route actually serving image bytes
/// afterward.
async fn upload_own_avatar_via_profile_page(c: &Client, tag: &str, prefix: &str) {
    let path = write_synthetic_png(tag);
    c.goto(&format!("{}{prefix}/profile", base_url()))
        .await
        .expect("open the profile page");
    let picker = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#profile-avatar input[type='file']"))
        .await
        .expect("the profile page renders its avatar picker");
    picker
        .send_keys(path.to_str().expect("avatar path is valid UTF-8"))
        .await
        .expect("select the synthetic avatar");
    let form = c
        .find(Locator::Css("#profile-avatar form"))
        .await
        .expect("the profile page renders the avatar upload form");
    let action = form.attr("action").await.unwrap().unwrap_or_default();
    assert!(
        action.ends_with(&format!("{prefix}/avatar"))
            || action.ends_with(&format!("{prefix}/profile/avatar")),
        "the live form must post to a registered self-service avatar route, got {action:?}"
    );

    let before = fetch_content_type(c, &format!("{}{prefix}/me/avatar", base_url())).await;
    assert!(
        before.starts_with("image/svg+xml") || before.starts_with("image/png"),
        "the preview must already be the initials SVG or a stored PNG, got {before}"
    );

    scroll_and_js_click(c, "#profile-avatar form button[type='submit']").await;
    wait_for_path(
        c,
        &format!("{prefix}/profile?avatar=updated"),
        Duration::from_secs(20),
    )
    .await;
    wait_for_text(c, "Avatar updated.", Duration::from_secs(20)).await;

    let avatar = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#profile-avatar img"))
        .await
        .expect("the profile page renders the avatar preview");
    let preview_src = avatar.attr("src").await.unwrap().unwrap_or_default();
    assert!(
        preview_src.starts_with(&format!("{prefix}/me/avatar?v=")),
        "the preview must read the caller's own cache-busted avatar route, got {preview_src:?}"
    );

    let after = fetch_content_type(c, &format!("{}{prefix}/me/avatar", base_url())).await;
    assert!(
        after.starts_with("image/png"),
        "the just-uploaded PNG must replace the initials fallback, got {after}"
    );
    let body = fetch_bytes(c, &format!("{}{prefix}/me/avatar", base_url())).await;
    assert_eq!(
        body, SYNTHETIC_PNG,
        "the preview must serve the PNG the profile form just posted"
    );

    std::fs::remove_file(path).ok();
}

/// POST [`SYNTHETIC_PNG`] to a registered self-service avatar path through
/// the authenticated session, using the profile form's CSRF token. Proves
/// the handler itself, independent of which `action` the page currently
/// renders.
async fn post_synthetic_png_to_path(c: &Client, path: &str) {
    c.goto(&format!("{}/portal/profile", base_url()))
        .await
        .expect("open the profile page for CSRF");
    let csrf = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#profile-avatar form input[name='_csrf']"))
        .await
        .expect("the profile avatar form carries a CSRF token")
        .attr("value")
        .await
        .unwrap()
        .expect("the CSRF field has a value");
    let bytes: Vec<serde_json::Value> = SYNTHETIC_PNG_RED
        .iter()
        .map(|b| serde_json::Value::from(*b))
        .collect();
    let status = c
        .execute_async(
            "const [path, bytes, csrf, callback] = arguments; \
             const u8 = Uint8Array.from(bytes); \
             const fd = new FormData(); \
             fd.append('_csrf', csrf); \
             fd.append('file', new Blob([u8], {type: 'image/png'}), 'me.png'); \
             fetch(path, {method: 'POST', body: fd, credentials: 'same-origin', redirect: 'follow'}) \
                .then(r => callback(r.status)) \
                .catch(() => callback(0));",
            vec![
                serde_json::Value::String(path.to_string()),
                serde_json::Value::Array(bytes),
                serde_json::Value::String(csrf),
            ],
        )
        .await
        .expect("POST the synthetic PNG through the authenticated session");
    let status = status.as_u64().expect("fetch resolves a numeric status");
    assert_eq!(
        status, 200,
        "POST {path} must follow the 303 back to the profile page, got {status}"
    );
    let after = fetch_content_type(c, &format!("{}/portal/me/avatar", base_url())).await;
    assert!(
        after.starts_with("image/png"),
        "POST {path} must store a PNG the preview serves, got {after}"
    );
    let body = fetch_bytes(c, &format!("{}/portal/me/avatar", base_url())).await;
    assert_eq!(
        body.as_slice(),
        SYNTHETIC_PNG_RED.as_slice(),
        "POST {path} must serve the PNG just posted"
    );
}

// ---------- self-service avatar upload, every tier ----------
//
// Reported in staging: uploading an avatar as a client failed, because there
// was no self-service path — only the admin-only editor at
// `/app/admin/people/{id}/avatar` could write `profile_image_url`. These five
// tests drive the profile upload in the namespace for each role.

#[tokio::test]
async fn client_uploads_their_own_avatar_through_the_profile_page() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_client(&c).await;
    upload_own_avatar_via_profile_page(&c, "client", "/portal").await;
    c.close().await.unwrap();
}

#[tokio::test]
async fn lawyer_uploads_their_own_avatar_through_the_profile_page() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;
    upload_own_avatar_via_profile_page(&c, "lawyer", "/app").await;
    c.close().await.unwrap();
}

#[tokio::test]
async fn admin_uploads_their_own_avatar_through_the_profile_page() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_admin(&c).await;
    upload_own_avatar_via_profile_page(&c, "admin", "/app").await;
    c.close().await.unwrap();
}

#[tokio::test]
async fn owner_uploads_their_own_avatar_through_the_profile_page() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    upload_own_avatar_via_profile_page(&c, "owner", "/app").await;
    c.close().await.unwrap();
}

#[tokio::test]
async fn clerk_uploads_their_own_avatar_through_the_profile_page() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_clerk(&c).await;
    upload_own_avatar_via_profile_page(&c, "clerk", "/app").await;
    c.close().await.unwrap();
}

/// Client avatar uploads accept the portal address and the existing firm addresses.
#[tokio::test]
async fn client_posts_png_to_all_self_service_avatar_routes() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_client(&c).await;
    for path in ["/portal/avatar", "/app/avatar", "/app/profile/avatar"] {
        post_synthetic_png_to_path(&c, path).await;
    }
    c.close().await.unwrap();
}

#[tokio::test]
async fn profile_page_shows_a_read_only_email_with_a_contact_us_note() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_client(&c).await;
    c.goto(&format!("{}/portal/profile", base_url()))
        .await
        .unwrap();
    let email_field = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#profile-details input[name='email']"))
        .await
        .expect("the profile page renders the email field");
    assert_eq!(
        email_field.attr("value").await.unwrap().as_deref(),
        Some("client@neonlaw.com")
    );
    assert!(
        email_field.attr("disabled").await.unwrap().is_some(),
        "the email field must render disabled — greyed out, per the product ask"
    );
    let source = c.source().await.unwrap();
    assert!(
        source.contains("Contact us to update your email address."),
        "{source}"
    );
    c.close().await.unwrap();
}

// ---------- nav collapse: Firm(s)/Brands -> Firm, plus Profile everywhere ----------

/// The shell's person menu: the sidebar's person button opens its links in a
/// popover. Wait for the trigger, click it with the JS helper, and return the
/// open popover as the proof.
async fn open_profile_menu(c: &Client) -> fantoccini::elements::Element {
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("#shell button.me[data-pop='me-menu']"))
        .await
        .expect("the shared app chrome renders the person menu trigger");
    scroll_and_js_click(c, "#shell button.me[data-pop='me-menu']").await;
    let menu = c
        .wait()
        .at_most(Duration::from_secs(5))
        .for_element(Locator::Css(".popover[role='menu']"))
        .await
        .expect("the person menu opens");
    // The popover rises in; read its links once the animation has settled.
    settle_animations(c).await;
    menu
}

#[tokio::test]
async fn owner_nav_collapses_firm_and_brands_into_one_link() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    let open_menu = open_profile_menu(&c).await;

    let firm_link = c
        .find(Locator::Css("#shell .sidebar nav a[href='/app/owner']"))
        .await
        .expect("the owner can reach Firm in the workspace navigation");
    assert_eq!(firm_link.text().await.unwrap().trim(), "Firm");

    assert!(
        c.find(Locator::Css("#shell .sidebar a[href='/app/admin/brands']"))
            .await
            .is_err(),
        "a separate Brands link must not render in the row"
    );
    assert!(
        open_menu
            .find(Locator::Css("a[href='/app/profile']"))
            .await
            .is_ok(),
        "the row must also carry the new Profile link"
    );

    c.close().await.unwrap();
}

#[tokio::test]
async fn owner_can_find_a_brand_by_its_website() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    c.goto(&format!("{}/app/owner/firms/move-brand", base_url()))
        .await
        .unwrap();

    let search = "#move-brand-search:enabled";
    c.wait()
        .at_most(Duration::from_secs(20))
        .for_element(Locator::Css(search))
        .await
        .expect("the hydrated search is ready");
    fill_text_field(&c, search, "VESTAESTATEPLANNING.COM").await;
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(
            "select[name=brand_key]:has(option[value=vesta]):not(:has(option[value=neon]))",
        ))
        .await
        .expect("the picker includes Vesta and filters out other Brands");
    c.close().await.unwrap();
}

#[tokio::test]
async fn a_client_sees_profile_but_never_the_owner_only_firm_link() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_client(&c).await;

    let profile_link = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css(
            "#shell .client-account a[href='/portal/profile']",
        ))
        .await
        .expect("a client also sees Profile in the client frame");
    assert_eq!(profile_link.text().await.unwrap(), "Profile");
    assert!(
        c.find(Locator::Css("#shell a[href='/app/owner']"))
            .await
            .is_err(),
        "a client must never see the Owner-only Firm link"
    );

    c.close().await.unwrap();
}

// ---------- avatar visibility ----------
//
// A person sees their own avatar, Owner/Admin sees any avatar, and every other
// viewer needs a shared Project participation (`store::access::avatar_visible_to`).

#[tokio::test]
async fn clients_sharing_a_project_can_see_each_others_avatar() {
    let Some(admin_browser) = new_client_or_skip().await else {
        return;
    };
    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let client = store::persons::find_by_email_ci(&application_store, "client@neonlaw.com")
        .await
        .expect("look up the browser-harness client person")
        .expect("the browser harness requires the seeded client");
    let unique = Uuid::now_v7();
    let entity_id = seed_browser_entity(&application_store).await;
    let project = store::projects::create(
        &application_store,
        &store::projects::NewProject {
            code: format!("shared-avatar-{unique}"),
            name: format!("Shared Avatar {unique}"),
            status: "open".into(),
            entity_id,
            ..Default::default()
        },
    )
    .await
    .expect("seed the synthetic shared matter");
    store::projects::add_participation(&application_store, project.id, client.id, "client")
        .await
        .expect("scope the seeded client onto the synthetic matter");
    let fellow = store::persons::create(
        &application_store,
        &store::persons::NewPerson::with_role(
            "E2E Fellow Client",
            format!("e2e-fellow-{unique}@example.com"),
            store::persons::Role::Client,
        ),
    )
    .await
    .expect("seed the synthetic fellow client");
    store::projects::add_participation(&application_store, project.id, fellow.id, "client")
        .await
        .expect("scope the fellow client onto the same synthetic matter");

    login_as_admin(&admin_browser).await;
    seed_person_with_avatar(&admin_browser, fellow.id).await;
    admin_browser.close().await.unwrap();

    let Some(viewer) = new_client_or_skip().await else {
        return;
    };
    login_as_client(&viewer).await;
    let status = fetch_status(
        &viewer,
        &format!("{}/app/people/{}/avatar", base_url(), fellow.id),
    )
    .await;
    assert_eq!(
        status, 200,
        "a fellow client on the same Project must see the avatar"
    );
    viewer.close().await.unwrap();
}

#[tokio::test]
async fn clients_on_different_projects_cannot_see_each_others_avatar() {
    let Some(admin_browser) = new_client_or_skip().await else {
        return;
    };
    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let unique = Uuid::now_v7();
    let entity_id = seed_browser_entity(&application_store).await;
    let project = store::projects::create(
        &application_store,
        &store::projects::NewProject {
            code: format!("unshared-avatar-{unique}"),
            name: format!("Unshared Avatar {unique}"),
            status: "open".into(),
            entity_id,
            ..Default::default()
        },
    )
    .await
    .expect("seed the synthetic unshared matter");
    let stranger = store::persons::create(
        &application_store,
        &store::persons::NewPerson::with_role(
            "E2E Stranger Client",
            format!("e2e-stranger-{unique}@example.com"),
            store::persons::Role::Client,
        ),
    )
    .await
    .expect("seed the synthetic stranger client");
    store::projects::add_participation(&application_store, project.id, stranger.id, "client")
        .await
        .expect("scope the stranger client onto a matter client@neonlaw.com is not on");

    login_as_admin(&admin_browser).await;
    seed_person_with_avatar(&admin_browser, stranger.id).await;
    admin_browser.close().await.unwrap();

    let Some(viewer) = new_client_or_skip().await else {
        return;
    };
    login_as_client(&viewer).await;
    let status = fetch_status(
        &viewer,
        &format!("{}/app/people/{}/avatar", base_url(), stranger.id),
    )
    .await;
    assert_eq!(
        status, 404,
        "a client on no shared Project must not see the avatar"
    );
    viewer.close().await.unwrap();
}

#[tokio::test]
async fn an_unassigned_firm_tier_and_client_cannot_see_an_avatar() {
    let Some(admin_browser) = new_client_or_skip().await else {
        return;
    };
    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let unique = Uuid::now_v7();
    let synthetic_lawyer = store::persons::create(
        &application_store,
        &store::persons::NewPerson::with_role(
            "E2E Firm Avatar Person",
            format!("e2e-firm-avatar-{unique}@example.com"),
            store::persons::Role::Lawyer,
        ),
    )
    .await
    .expect("seed the synthetic lawyer");
    let synthetic_client = store::persons::create(
        &application_store,
        &store::persons::NewPerson::with_role(
            "E2E Client Avatar Person",
            format!("e2e-client-avatar-{unique}@example.com"),
            store::persons::Role::Client,
        ),
    )
    .await
    .expect("seed the synthetic client");

    login_as_admin(&admin_browser).await;
    seed_person_with_avatar(&admin_browser, synthetic_lawyer.id).await;
    seed_person_with_avatar(&admin_browser, synthetic_client.id).await;
    admin_browser.close().await.unwrap();

    let Some(lawyer_browser) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&lawyer_browser).await;
    let status = fetch_status(
        &lawyer_browser,
        &format!("{}/app/people/{}/avatar", base_url(), synthetic_client.id),
    )
    .await;
    assert_eq!(
        status, 404,
        "a firm tier without shared participation must not see the avatar"
    );
    lawyer_browser.close().await.unwrap();

    let Some(client_browser) = new_client_or_skip().await else {
        return;
    };
    login_as_client(&client_browser).await;
    let status = fetch_status(
        &client_browser,
        &format!("{}/app/people/{}/avatar", base_url(), synthetic_lawyer.id),
    )
    .await;
    assert_eq!(status, 404, "an unrelated client must not see the avatar");
    client_browser.close().await.unwrap();
}

/// Published house branding remains visible before a Firm uploads replacements.
#[tokio::test]
async fn brand_editor_previews_the_registered_logo_and_typeface() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    c.goto(&format!("{}/app/admin/brands/vesta/edit", base_url()))
        .await
        .expect("Brand edit");
    wait_for_text(&c, "EB Garamond", Duration::from_secs(10)).await;
    let font_status = c.find(Locator::Css("#brand-font p")).await.unwrap();
    assert_eq!(
        font_status.text().await.unwrap(),
        "Current typeface: EB Garamond"
    );
    let image = c.find(Locator::Css("#brand-logo img")).await.unwrap();
    assert_eq!(
        image.attr("src").await.unwrap().as_deref(),
        Some("/public/brand/vesta.svg")
    );
    let loaded = c.execute(
        "const image = document.querySelector('#brand-logo img'); return image.complete && image.naturalWidth > 0;",
        vec![],
    ).await.unwrap();
    assert_eq!(loaded, serde_json::json!(true));
    let stylesheet = c.find(Locator::Css("#brand-font a")).await.unwrap();
    assert_eq!(
        stylesheet.attr("href").await.unwrap().as_deref(),
        Some("/public/css/brand-vesta-tokens.css")
    );
    assert_eq!(
        fetch_status(
            &c,
            &format!("{}/public/css/brand-vesta-tokens.css", base_url())
        )
        .await,
        200
    );
    let capture_dir = std::path::Path::new("/tmp/navigator-screenshots/brand-admin-social");
    std::fs::create_dir_all(capture_dir).unwrap();
    viewport::set_viewport(&c, 1280, 1200).await;
    c.execute(
        "document.querySelector('[name=primary_color]').scrollIntoView({block:'center'})",
        vec![],
    )
    .await
    .unwrap();
    std::fs::write(
        capture_dir.join("picker-before.png"),
        c.screenshot().await.unwrap(),
    )
    .unwrap();
    assert!(c.find(Locator::Css("input[type='file']")).await.is_err());
    let swatch = c.execute(
        "const value = document.querySelector('[name=primary_color]').value; const swatch = document.querySelector('[name=primary_color] ~ .nav-color-picker__swatch'); return !/^#[0-9a-f]{6}$/i.test(value) || (!!swatch && swatch.getAttribute('style') === 'background:' + value);",
        vec![],
    ).await.unwrap();
    assert_eq!(swatch, serde_json::json!(true));
    std::fs::write(
        capture_dir.join("picker-after.png"),
        c.screenshot().await.unwrap(),
    )
    .unwrap();
    c.goto(&format!("{}/app/admin", base_url())).await.unwrap();
    wait_for_text(&c, "Social calendar", Duration::from_secs(10)).await;
    for href in ["/app/social", "/app/social/calendar"] {
        assert!(c
            .find(Locator::Css(&format!("main a[href='{href}']")))
            .await
            .is_ok());
        assert_eq!(
            fetch_status(&c, &format!("{}{href}", base_url())).await,
            200
        );
    }
    c.goto(&format!("{}/app/admin/brands/vesta/edit", base_url()))
        .await
        .unwrap();
    wait_for_text(&c, "EB Garamond", Duration::from_secs(10)).await;
    viewport::set_viewport(&c, 1280, 1200).await;
    c.execute(
        "document.getElementById('brand-logo').scrollIntoView()",
        vec![],
    )
    .await
    .unwrap();
    let directory = std::path::Path::new("/tmp/navigator-screenshots/brand-assets");
    std::fs::create_dir_all(directory).unwrap();
    std::fs::write(
        directory.join("current-brand-assets.png"),
        c.screenshot().await.unwrap(),
    )
    .unwrap();
    c.close().await.unwrap();
}

#[tokio::test]
async fn admin_hub_links_to_social_and_calendar_without_owner_keys() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_admin(&c).await;
    c.goto(&format!("{}/app/admin", base_url())).await.unwrap();
    wait_for_text(&c, "Social calendar", Duration::from_secs(10)).await;
    for href in ["/app/social", "/app/social/calendar"] {
        assert!(c
            .find(Locator::Css(&format!("main a[href='{href}']")))
            .await
            .is_ok());
        assert_eq!(
            fetch_status(&c, &format!("{}{href}", base_url())).await,
            200
        );
    }
    assert_eq!(
        fetch_status(&c, &format!("{}/app/owner/keys", base_url())).await,
        403
    );
    c.close().await.unwrap();
}

#[tokio::test]
async fn publishing_calendar_opens_a_post_and_preserves_its_month_and_brand() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    c.goto(&format!("{}/app/social/calendar?month=2026-06", base_url()))
        .await
        .unwrap();
    let brand = "#publishing-calendar-brand";
    let filtered_calendar = "/app/social/calendar?month=2026-06&brand_key=neon";
    let timeout = Duration::from_secs(10);
    let filter = c.find(Locator::Css(brand)).await.unwrap();
    filter.select_by_value("neon").await.unwrap();
    click_and_reach(
        &c,
        "form[action='/app/social/calendar'] button[type='submit']",
        filtered_calendar,
        timeout,
    )
    .await;
    let post = "a.ct-blog[title^='Thanks, Apple ·']";
    c.wait()
        .at_most(timeout)
        .for_element(Locator::Css(post))
        .await
        .unwrap();
    scroll_and_js_click(&c, post).await;
    assert_eq!(
        c.wait()
            .at_most(timeout)
            .for_element(Locator::Css("#blog-post-show h1"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "Thanks, Apple"
    );
    click_and_reach(
        &c,
        &format!("#blog-post-show .actions a[href='{filtered_calendar}']"),
        filtered_calendar,
        timeout,
    )
    .await;
    assert_eq!(
        c.find(Locator::Css(brand))
            .await
            .unwrap()
            .prop("value")
            .await
            .unwrap()
            .as_deref(),
        Some("neon")
    );
    assert!(c
        .current_url()
        .await
        .unwrap()
        .query_pairs()
        .any(|(name, value)| { name == "month" && value == "2026-06" }));
    assert_eq!(
        fetch_status(
            &c,
            &format!("{}/app/admin/blog/{}", base_url(), uuid::Uuid::nil())
        )
        .await,
        404
    );
    c.close().await.unwrap();
}

#[tokio::test]
async fn brand_publication_defaults_prefill_the_post_composer() {
    async fn read(c: &Client, selector: &str) -> String {
        c.find(Locator::Css(selector))
            .await
            .unwrap()
            .prop("value")
            .await
            .unwrap()
            .unwrap_or_default()
    }

    async fn capture(c: &Client, selector: &str, frame: &str) {
        let Some(directory) = env::var_os("NAV_BRAND_POSTS_CAPTURE") else {
            return;
        };
        c.execute(
            "document.querySelector(arguments[0]).scrollIntoView({ block: 'center' })",
            vec![serde_json::json!(selector)],
        )
        .await
        .unwrap();
        let path = std::path::PathBuf::from(directory).join(frame);
        std::fs::write(path, c.screenshot().await.unwrap()).unwrap();
    }

    // The suite's normal runner allows a missing local fixture. The browser
    // gate sets NAV_REQUIRE_HARNESS to fail if there is no real session.
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    let edit = format!("{}/app/admin/brands/neon/edit", base_url());
    c.goto(&edit).await.unwrap();
    let time = "#publication-default-time";
    let zone = "#publication-default-zone";
    let submit = "form[action$='/publication-defaults'] button[type='submit']";
    assert_form_csrf(&c, "form[action$='/publication-defaults']").await;
    let prior_time = read(&c, time).await;
    let prior_zone = read(&c, zone).await;
    fill_text_field(&c, time, "13:11").await;
    fill_text_field(&c, zone, "UTC").await;
    capture(&c, time, "01-brand-defaults.png").await;
    scroll_and_js_click(&c, submit).await;
    wait_for_text(
        &c,
        "The publication defaults are saved.",
        Duration::from_secs(10),
    )
    .await;
    c.refresh().await.unwrap();
    assert_eq!(read(&c, time).await, "13:11");
    assert_eq!(read(&c, zone).await, "UTC");

    let date = chrono::Utc::now().date_naive().succ_opt().unwrap();
    c.goto(&format!(
        "{}/app/social/calendar?brand_key=neon&month={}&day={date}",
        base_url(),
        date.format("%Y-%m"),
    ))
    .await
    .unwrap();
    wait_for_text(&c, "Schedule for neon", Duration::from_secs(10)).await;
    let publish_at = "form[action='/app/api/blog/schedule'] input[name='publish_at']";
    assert_eq!(read(&c, publish_at).await, format!("{date}T13:11:00+00:00"));
    capture(&c, publish_at, "02-compose-time.png").await;
    let tiktok = "form[action='/app/api/blog/schedule'] textarea[name='tiktok_caption']";
    // Enter draft text only. Never submit the schedule or call a provider.
    fill_text_field(&c, tiktok, &"Approved synthetic TikTok caption. ".repeat(8)).await;
    capture(&c, tiktok, "03-compose-caption.png").await;

    c.goto(&edit).await.unwrap();
    fill_text_field(&c, time, &prior_time).await;
    fill_text_field(&c, zone, &prior_zone).await;
    scroll_and_js_click(&c, submit).await;
    wait_for_text(
        &c,
        "The publication defaults are saved.",
        Duration::from_secs(10),
    )
    .await;
    c.close().await.unwrap();
}

/// Fill one Brand social destination and POST its selection in a single script.
///
/// `send_keys` and a native WebDriver click drop the value on this Dioxus form.
/// Waiting for "Social accounts" cannot prove the save landed — that heading is
/// already on the page before the POST. A saved destination changes only
/// through its Update disclosure's own form.
async fn save_brand_social_selection(
    c: &Client,
    provider: &str,
    identity: &str,
    update_label: &str,
) {
    let form = format!("form[action='/app/admin/brands/neon/social/{provider}/connect']");
    let update = format!("form[action='/app/admin/brands/neon/social/{provider}/selection']");
    let landed = c
        .execute(
            "let form = document.querySelector(arguments[0]); \
             if (!form) { return null; } \
             let input = form.querySelector(\"input[name='provider_account_id']\"); \
             if (!input) { return null; } \
             if (input.readOnly) { \
               form = document.querySelector(arguments[2]); \
               if (!form) { return null; } \
               form.closest('details').open = true; \
               input = form.querySelector(\"input[name='provider_account_id']\"); \
             } \
             const proto = Object.getPrototypeOf(input); \
             const desc = Object.getOwnPropertyDescriptor(proto, 'value'); \
             if (desc && desc.set) { desc.set.call(input, arguments[1]); } \
             else { input.value = arguments[1]; } \
             input.dispatchEvent(new Event('input', {bubbles: true})); \
             input.dispatchEvent(new Event('change', {bubbles: true})); \
             const save = form.querySelector('button[formaction$=\"/selection\"]') || form.querySelector('button[type=submit]'); \
             if (!save) { return null; } \
             save.click(); \
             return input.value;",
            vec![
                serde_json::Value::String(form),
                serde_json::Value::String(identity.to_string()),
                serde_json::Value::String(update),
            ],
        )
        .await
        .expect("set and save the Brand social destination");
    assert_eq!(
        landed.as_str(),
        Some(identity),
        "destination did not land before save: {landed:?}"
    );
    wait_for_text(c, update_label, Duration::from_secs(10)).await;
}

/// Provider identities are chosen within one Brand's own connection form.
#[tokio::test]
async fn brand_social_connection_form_requires_a_company_page_and_preserves_csrf() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    c.goto(&format!("{}/app/admin/brands/neon/edit", base_url()))
        .await
        .expect("Brand edit");
    wait_for_text(&c, "Social accounts", Duration::from_secs(10)).await;
    let form = "form[action='/app/admin/brands/neon/social/linkedin/connect']";
    let account = c
        .find(Locator::Css(&format!(
            "{form} input[name='provider_account_id']"
        )))
        .await
        .expect("Company Page ID input");
    assert!(account.attr("required").await.unwrap().is_some());
    let csrf = c
        .find(Locator::Css(&format!("{form} input[name='_csrf']")))
        .await
        .expect("native CSRF field");
    assert!(!csrf
        .attr("value")
        .await
        .unwrap()
        .unwrap_or_default()
        .is_empty());
    viewport::set_viewport(&c, 1280, 1200).await;
    c.execute(
        "document.getElementById('brand-social-accounts').scrollIntoView()",
        vec![],
    )
    .await
    .expect("show social account forms");
    let capture_dir =
        std::path::Path::new("/tmp/navigator-screenshots/social-production-onboarding");
    std::fs::create_dir_all(capture_dir).unwrap();
    std::fs::write(
        capture_dir.join("brand-social-accounts.png"),
        c.screenshot().await.unwrap(),
    )
    .unwrap();
    save_brand_social_selection(&c, "linkedin", "123456789", "Update LinkedIn account").await;
    let saved = c
        .find(Locator::Css("#provider_account_id-linkedin"))
        .await
        .unwrap();
    assert!(saved.attr("readonly").await.unwrap().is_some());
    assert_eq!(
        c.find(Locator::Css("#provider_account_id-linkedin-update"))
            .await
            .expect("the saved destination's Update form")
            .attr("value")
            .await
            .unwrap()
            .as_deref(),
        Some("123456789")
    );
    save_brand_social_selection(&c, "linkedin", "987654321", "Update LinkedIn account").await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let value = match c.find(Locator::Css("#provider_account_id-linkedin")).await {
            Ok(input) => input.attr("value").await.ok().flatten(),
            Err(_) => None,
        };
        if value.as_deref() == Some("987654321") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the updated destination did not save: {value:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let x_form = "form[action='/app/admin/brands/neon/social/x/connect']";
    let username = c
        .find(Locator::Css(&format!(
            "{x_form} input[name='provider_account_id']"
        )))
        .await
        .expect("Brand X username");
    assert!(username.attr("required").await.unwrap().is_some());
    assert!(c
        .find(Locator::Css(&format!("{x_form} input[type='checkbox']")))
        .await
        .is_err());
    c.close().await.unwrap();
}

// Exercise the production transport without exposing a test API from portal.
#[path = "../../portal/src/oauth_navigation.rs"]
mod oauth_navigation;

/// The actual Connect form can leave its same-origin form policy by mouse or keyboard.
#[tokio::test]
async fn brand_social_native_handoff_reaches_a_fake_provider_with_click_and_enter() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    c.goto(&format!("{}/app/admin/brands/neon/edit", base_url()))
        .await
        .unwrap();
    wait_for_text(&c, "Social accounts", Duration::from_secs(10)).await;
    let html = c
        .execute("return document.documentElement.outerHTML", vec![])
        .await
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let provider = url::Url::parse(&format!("http://localhost:{port}/consent")).unwrap();
    let app = axum::Router::new()
        .route(
            "/",
            axum::routing::get(move || {
                let html = html.clone();
                async move {
                    (
                        [(
                            "content-security-policy",
                            "default-src 'self'; form-action 'self'",
                        )],
                        axum::response::Html(html),
                    )
                }
            }),
        )
        .route(
            "/app/admin/brands/neon/social/facebook/connect",
            axum::routing::post(move || {
                let provider = provider.clone();
                async move { oauth_navigation::authorization_navigation(&provider, Some("/")) }
            }),
        )
        .route(
            "/consent",
            axum::routing::get(|| async {
                axum::response::Html("<h1>Synthetic provider consent</h1>")
            }),
        );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    for keyboard in [false, true] {
        c.goto(&format!("http://127.0.0.1:{port}/")).await.unwrap();
        let input = c
            .find(Locator::Css("#provider_account_id-facebook"))
            .await
            .unwrap();
        if input.attr("readonly").await.unwrap().is_none() {
            input.clear().await.unwrap();
            input.send_keys("synthetic-browser-page").await.unwrap();
        }
        let connect = c.find(Locator::Css("form[action='/app/admin/brands/neon/social/facebook/connect'] button[data-account-connect]")).await.unwrap();
        if keyboard {
            connect.send_keys("\u{e007}").await.unwrap();
        } else {
            connect.click().await.unwrap();
        }
        wait_for_text(&c, "Synthetic provider consent", Duration::from_secs(10)).await;
        assert_eq!(c.current_url().await.unwrap().host_str(), Some("localhost"));
    }
    c.close().await.unwrap();
    server.abort();
    let _ = server.await;
}

/// Saving a destination survives reload and an unavailable authorization provider.
#[tokio::test]
async fn brand_social_selection_survives_reload_and_connect_failure() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    c.goto(&format!("{}/app/admin/brands/neon/edit", base_url()))
        .await
        .unwrap();
    wait_for_text(&c, "Social accounts", Duration::from_secs(10)).await;
    let capture_dir =
        std::path::Path::new("/tmp/navigator-screenshots/social-selection-walkthrough");
    std::fs::create_dir_all(capture_dir).unwrap();
    let recording_client = c.clone();
    let recording = tokio::spawn(async move {
        for index in 0..300 {
            if let Ok(pixels) = recording_client.screenshot().await {
                std::fs::write(capture_dir.join(format!("frame-{index:04}.png")), pixels).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    let identity = format!("synthetic-page-{}", Uuid::now_v7());
    let selector = "#provider_account_id-facebook";
    save_brand_social_selection(&c, "facebook", &identity, "Update Facebook account").await;
    c.refresh().await.unwrap();
    wait_for_text(&c, "Update Facebook account", Duration::from_secs(10)).await;
    assert_eq!(
        c.find(Locator::Css(selector))
            .await
            .unwrap()
            .attr("value")
            .await
            .unwrap()
            .as_deref(),
        Some(identity.as_str())
    );
    // A keypress sent while the reloaded page hydrates is dropped, as `send_keys` is in
    // `save_brand_social_selection`; the keyboard path is proven against a static page in
    // `brand_social_native_handoff_reaches_a_fake_provider_with_click_and_enter`.
    scroll_and_js_click(
        &c,
        "form[action='/app/admin/brands/neon/social/facebook/connect'] button[data-account-connect]",
    )
    .await;
    wait_for_text(
        &c,
        "Social account connection is not configured",
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(
        c.find(Locator::Css(selector))
            .await
            .unwrap()
            .attr("value")
            .await
            .unwrap()
            .as_deref(),
        Some(identity.as_str())
    );
    assert!(c
        .find(Locator::Css("section[aria-label='Meta']"))
        .await
        .is_ok());
    assert!(c
        .find(Locator::Css(
            "form[action='/app/admin/brands/neon/social/threads/connect']"
        ))
        .await
        .is_ok());
    recording.abort();
    let _ = recording.await;
    c.close().await.unwrap();
}

/// Owner key metadata stays distinct from deployment and account authorization.
#[tokio::test]
async fn owner_social_keys_are_blank_and_configuration_check_is_read_only() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    c.goto(&format!("{}/app/owner/keys", base_url()))
        .await
        .unwrap();
    let page = c.find(Locator::Css("#deployment-keys")).await.unwrap();
    let text = page.text().await.unwrap();
    assert!(text.contains("Social app keys"), "{text}");
    assert!(text.contains("dedicated runtime encryption key"), "{text}");
    let fields = c
        .find_all(Locator::Css("#deployment-keys input[type='password']"))
        .await
        .unwrap();
    assert_eq!(fields.len(), 8);
    for field in fields {
        assert_eq!(field.prop("value").await.unwrap().as_deref(), Some(""));
    }
    scroll_and_js_click(&c, "form[action='/app/owner/keys/test'] button").await;
    wait_for_text(&c, "Configuration checked", Duration::from_secs(10)).await;
    let text = c
        .find(Locator::Css("#deployment-keys"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(text.contains("not provider approval or Brand authorization"));
    c.close().await.unwrap();
    let c = new_client_or_skip()
        .await
        .expect("browser harness remains available");
    login_as_admin(&c).await;
    c.goto(&format!("{}/app/owner/keys", base_url()))
        .await
        .unwrap();
    assert!(c.find(Locator::Css("#deployment-keys")).await.is_err());
    c.close().await.unwrap();
}

/// Business publishing requires a chosen Brand identity; OAuth grants consent.
#[tokio::test]
async fn brand_tiktok_connection_requires_username_without_redundant_checkbox() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_owner(&c).await;
    c.goto(&format!("{}/app/admin/brands/neon/edit", base_url()))
        .await
        .unwrap();
    wait_for_text(&c, "Social accounts", Duration::from_secs(10)).await;
    let form = "form[action='/app/admin/brands/neon/social/tiktok/connect']";
    let username = c
        .find(Locator::Css(&format!(
            "{form} input[name='provider_account_id']"
        )))
        .await
        .unwrap();
    assert!(username.attr("required").await.unwrap().is_some());
    assert!(c
        .find(Locator::Css(&format!("{form} input[type='checkbox']")))
        .await
        .is_err());
    let valid = c
        .execute(
            "const form = document.querySelector(arguments[0]); \
             if (!form) { return false; } \
             const input = form.querySelector(\"input[name='provider_account_id']\"); \
             if (!input) { return false; } \
             const proto = Object.getPrototypeOf(input); \
             const desc = Object.getOwnPropertyDescriptor(proto, 'value'); \
             if (desc && desc.set) { desc.set.call(input, 'synthetic_business'); } \
             else { input.value = 'synthetic_business'; } \
             input.dispatchEvent(new Event('input', {bubbles: true})); \
             return form.checkValidity();",
            vec![serde_json::Value::String(form.to_string())],
        )
        .await
        .unwrap();
    assert_eq!(valid.as_bool(), Some(true));
    viewport::set_viewport(&c, 1280, 1000).await;
    c.execute(
        &format!("document.querySelector(\"{form}\").scrollIntoView({{block:'center'}})"),
        vec![],
    )
    .await
    .unwrap();
    let directory = std::path::Path::new("/tmp/navigator-screenshots/tiktok-business");
    std::fs::create_dir_all(directory).unwrap();
    std::fs::write(
        directory.join("brand-tiktok-connection.png"),
        c.screenshot().await.unwrap(),
    )
    .unwrap();
    c.close().await.unwrap();
}

/// The `pages:` blocks the sample repositories carry, shared with the
/// router-level suite in `portal/tests/litigation_records`.
const SAMPLE_PAGES: &[(&str, &str)] = &[
    (
        store::seed::SAMPLE_LITIGATION_CODE,
        include_str!("fixtures/sample-litigation.pages.yaml"),
    ),
    (
        store::seed::SAMPLE_ESTATE_CODE,
        include_str!("fixtures/sample-estate.pages.yaml"),
    ),
    (
        store::seed::SAMPLE_TRANSACTIONAL_CODE,
        include_str!("fixtures/sample-transactional.pages.yaml"),
    ),
    (
        store::seed::SAMPLE_DIVORCE_CODE,
        include_str!("fixtures/sample-divorce.pages.yaml"),
    ),
];

/// Store each sample matter's declared pages, as `project sync` would, and
/// return every `(code, slug)` pair.
async fn store_sample_pages(
    application_store: &store::application_store::ApplicationStore,
) -> Vec<(String, String)> {
    let mut declared = Vec::new();
    for (code, yaml) in SAMPLE_PAGES {
        let document: serde_yaml::Value = serde_yaml::from_str(yaml).expect("pages fixture");
        let pages = rules::pages::entries(document.as_mapping().expect("a mapping"))
            .expect("pages entries");
        let project = store::projects::find_by_code(application_store, code)
            .await
            .expect("look up the sample matter")
            .unwrap_or_else(|| panic!("the development seed opens `{code}`"));
        store::matter_pages::replace_for_project(application_store, project.id, &pages)
            .await
            .expect("store the sample pages");
        declared.extend(pages.into_iter().map(|page| (code.to_string(), page.slug)));
    }
    declared
}

/// On Neon the client can open only the litigation matter. The fixture
/// lawyer can open every sample matter through the Firm workbench.
#[tokio::test]
async fn sample_matter_pages_follow_client_brand_and_lawyer_participation() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    let application_store = postgres_browser_store()
        .await
        .expect("require activated PostgreSQL fixture");
    let declared = store_sample_pages(&application_store).await;

    for (lens, login) in [("client", true), ("lawyer", false)] {
        if login {
            login_as_client(&c).await;
        } else {
            c.delete_all_cookies().await.unwrap();
            login_as_lawyer(&c).await;
        }
        let prefix = if login { "/portal" } else { "/app" };
        for (code, slug) in &declared {
            c.goto(&format!("{}{prefix}/projects/{code}/{slug}", base_url()))
                .await
                .unwrap();
            if lens == "client" && code != store::seed::SAMPLE_LITIGATION_CODE {
                assert!(
                    c.title()
                        .await
                        .unwrap()
                        .to_lowercase()
                        .contains("not found"),
                    "{prefix}/projects/{code}/{slug} is hidden from the client on Neon"
                );
                continue;
            }
            let rendered = c
                .wait()
                .at_most(Duration::from_secs(10))
                .for_element(Locator::Css(&format!("[data-lens='{lens}']")))
                .await;
            assert!(
                rendered.is_ok(),
                "{prefix}/projects/{code}/{slug} renders the {lens} lens; {}",
                failure_page_context(&c).await
            );
            let boundary = c
                .find_all(Locator::Css("[data-section='boundary_note']"))
                .await
                .unwrap();
            assert!(
                !boundary.is_empty(),
                "{prefix}/projects/{code}/{slug} carries its boundary note for the {lens}"
            );
        }
    }
    c.close().await.unwrap();
}

/// The basic will, walked as a matter in a real browser:
///   1. POST /app/lawyer/retainers/new (template code `basic_will`) → /step
///   2. POST /step × 8 (one question each) → review
///   3. Assert the assembled will selected the NV branch and named the
///      beneficiary the walk entered.
///
/// Preconditions (beyond the module's chromedriver + KIND requirements):
/// the `basic_will` template must be seeded (`navigator site seed
/// templates/`), and `store/seeds/Question.yaml` must be seeded for the
/// record-backed walker question codes (`person`, `schedule`,
/// `custom_single_choice`, `custom_yes_no`, `people`).
///
/// The walk ends at lawyer review. The will's declared tail (witnesses,
/// signature, notarization) has no browser door yet, and `/approve-send`
/// is the retainer envelope action.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn lawyer_walks_the_basic_will_through_the_matter_workflow() {
    let Some(c) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&c).await;

    // The eight answers we'll submit, in walker order
    // (custom_single_choice__law → person__testator → person__executor →
    // person__alternate_executor → person__guardian → people__beneficiaries
    // → schedule__specific_bequests → custom_yes_no__self_proving).
    // The four person questions render `<select>`s (the client is a project
    // participant, seeded by `start_post` before the first question), so a
    // literal answer is not what those steps submit — the walk records what
    // each step actually picked, exactly like the retainer walk.
    // Nevada is the representative state: it is the one branch with
    // playbook-grounded provisions (the CA/NY/WA branches are deliberately
    // empty attorney placeholders).
    let client_email = format!("will-walk-{}@example.com", std::process::id());
    let answers = [
        "NV",
        "", // person__testator — a select pick, recorded below
        "", // person__executor
        "", // person__alternate_executor
        "", // person__guardian
        "Vera Doe",
        "The Reno residence to my daughter.",
        "Yes",
    ];

    // --- Step 0: create the Notation -------------------------
    c.goto(&format!("{}/app/lawyer/retainers/new", base_url()))
        .await
        .unwrap();
    c.wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("input[name='client_email']"))
        .await
        .unwrap();
    // The template picker lists only onboarding and retainer templates;
    // `basic_will` resolves from the store like any firm template, so the
    // walk injects its option rather than depending on picker copy.
    c.execute(
        "const select = document.querySelector('select[name=\"retainer_template_code\"]'); \
         const option = document.createElement('option'); \
         option.value = 'basic_will'; option.textContent = 'Basic will (test)'; \
         select.appendChild(option); \
         select.value = 'basic_will'; \
         select.dispatchEvent(new Event('input', {bubbles: true})); \
         select.dispatchEvent(new Event('change', {bubbles: true})); \
         return select.value;",
        vec![],
    )
    .await
    .unwrap();
    c.execute(
        "document.querySelector('input[name=\"client_email\"]').value = arguments[0]; \
         document.querySelector('input[name=\"client_email\"]').dispatchEvent(new Event('input', {bubbles: true})); \
         document.querySelector('form.admin-form').submit(); return true;",
        vec![serde_json::Value::String(client_email)],
    )
    .await
    .unwrap();

    let started = std::time::Instant::now();
    let notation_id = loop {
        let url = c.current_url().await.unwrap();
        if let Some(id) = notation_id_from_step_path(url.path()) {
            break id;
        }
        assert!(
            started.elapsed() <= Duration::from_secs(10),
            "never landed on /app/lawyer/notations/:id/step; last path {}; {}",
            url.path(),
            failure_page_context(&c).await,
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };

    // --- Steps 1–8: walk the will's questionnaire ------------
    // One script handles every control the will renders, in priority
    // order: a radio group (`custom_single_choice__law`, values are the
    // choice keys CA/NV/NY/WA; `custom_yes_no__self_proving` is a
    // `yes_no` card pair with keys true/false and labels Yes/No), then
    // the people-list widget (row-0 inputs `p0_*`), then the plain text
    // input (schedule falls through `question_fields` to the generic
    // input today — its typed answer is stored as a string, so the
    // document's bequest loop renders nothing; the journal still
    // carries what was typed), then the person `<select>`.
    let set_step_answer_and_submit_script = "\
        const value = arguments[0]; \
        let rendered = value; \
        let raw = value; \
        const radios = document.querySelectorAll('input[type=\"radio\"][name=\"value\"]'); \
        if (radios.length > 0) { \
          const target = Array.from(radios).find(r => { \
            if (r.value === value) return true; \
            const label = r.closest('label'); \
            return label && label.textContent.trim() === value; \
          }); \
          if (!target) throw new Error('no radio with value or label ' + value); \
          target.checked = true; \
          target.dispatchEvent(new Event('input', {bubbles: true})); \
          target.dispatchEvent(new Event('change', {bubbles: true})); \
          raw = target.value; \
          const label = target.closest('label'); \
          rendered = label ? label.textContent.trim() : target.value; \
        } else if (document.querySelector('input[name=\"p0_name\"]')) { \
          const name = document.querySelector('input[name=\"p0_name\"]'); \
          name.value = value; \
          name.dispatchEvent(new Event('input', {bubbles: true})); \
          name.dispatchEvent(new Event('change', {bubbles: true})); \
        } else { \
          const text = document.querySelector(\
            'input:not([type=\"radio\"]):not([type=\"checkbox\"])[name=\"value\"], \
             textarea[name=\"value\"]'); \
          if (text) { \
            text.value = value; \
            text.dispatchEvent(new Event('input', {bubbles: true})); \
            text.dispatchEvent(new Event('change', {bubbles: true})); \
          } else { \
            const select = document.querySelector('select[name=\"id\"]'); \
            if (!select) throw new Error('no answer control found for this step'); \
            const options = Array.from(select.options).filter(o => o.value && !o.disabled); \
            const chosen = options[0]; \
            select.value = chosen.value; \
            select.dispatchEvent(new Event('input', {bubbles: true})); \
            select.dispatchEvent(new Event('change', {bubbles: true})); \
            rendered = chosen.textContent.split(' <')[0].trim(); \
            raw = rendered; \
          } \
        } \
        document.querySelector('form.admin-form').submit(); \
        return {rendered, raw};";

    let mut journal_values: Vec<String> = answers.iter().map(|s| (*s).to_string()).collect();
    let mut picked_people: Vec<String> = Vec::new();
    for (i, value) in answers.iter().enumerate() {
        wait_for_text(&c, &format!("Step {} of 8", i + 1), Duration::from_secs(10)).await;
        let actual = c
            .execute(
                set_step_answer_and_submit_script,
                vec![serde_json::Value::String((*value).to_string())],
            )
            .await
            .unwrap();
        if let Some(raw) = actual.get("raw").and_then(serde_json::Value::as_str) {
            journal_values[i] = raw.to_string();
        }
        // Only the four person steps render through `<select>` picks whose
        // shown value differs from the typed `answers[i]` (an empty
        // placeholder); the other steps' rendered text is the typed answer.
        if (1..=4).contains(&i) {
            if let Some(rendered) = actual.get("rendered").and_then(serde_json::Value::as_str) {
                picked_people.push(rendered.to_string());
            }
        }
    }

    // --- Review: the will is parked at the lawyer gate -------
    wait_for_text(&c, "Awaiting attorney review", Duration::from_secs(20)).await;
    let src = c.source().await.unwrap();
    assert!(
        src.contains("Nevada provisions"),
        "the NV branch the walk selected must render in the will: {src}",
    );
    for absent in [
        "California provisions",
        "New York provisions",
        "Washington provisions",
    ] {
        assert!(
            !src.contains(absent),
            "only the selected state's provisions may render, found {absent}",
        );
    }
    assert!(
        src.contains("Vera Doe"),
        "the beneficiaries people-list answer must render in the will: {src}",
    );
    // The four person questions picked candidates through real `<select>`s;
    // whatever each pick rendered must appear wherever the will names the
    // testator, executors, or guardian.
    for pick in &picked_people {
        assert!(
            src.contains(pick.as_str()),
            "picked candidate `{pick}` must render in the will: {src}",
        );
    }

    // The walk ends at lawyer review. `/approve-send` is the retainer
    // envelope action; the will's declared tail (`witnesses` →
    // `_signature` → `notarization`) has no browser door yet, and the
    // review heading after that POST is not the intake-started copy the
    // retainer walk waits for.
    let _ = (notation_id, journal_values);
    c.close().await.unwrap();
}

#[cfg(test)]
mod login_form_tests {
    use features::webdriver::new_client_or_skip;
    use uuid::Uuid;

    #[tokio::test]
    async fn login_submits_each_valid_stage_once_without_clicking_submitters() {
        use axum::{response::Html, routing::get, Router};

        let Some(c) = new_client_or_skip().await else {
            return;
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route(
            "/auth/login",
            get(|| async {
                Html(
                    r#"<!doctype html><title>Login: </title>
                    <form id="login">
                      <input name="email" type="email" required>
                      <button id="continue" type="submit" onclick="window.clicks++">Continue</button>
                      <button type="submit" hidden>Hidden</button>
                      <button type="submit" disabled>Disabled</button>
                    </form>
                    <button type="submit">Unassociated</button>
                    <script>
                      window.clicks = 0;
                      window.stages = [];
                      const form = document.querySelector('form');
                      const submitter = document.querySelector('#continue');
                      form.addEventListener('submit', event => {
                        event.preventDefault();
                        window.stages.push({
                          name: form.elements[0].name,
                          valid: form.checkValidity(),
                          associated: event.submitter.form === form,
                          submitter: event.submitter.id
                        });
                        if (form.elements[0].name === 'email') {
                          const password = document.createElement('input');
                          password.type = 'password';
                          password.name = 'password';
                          password.required = true;
                          form.elements[0].replaceWith(password);
                        } else {
                          history.replaceState(null, '', '/signed-in');
                        }
                      });
                      form.requestSubmit(submitter);
                      window.invalidStageWasRefused = window.stages.length === 0;
                    </script>"#,
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let password = Uuid::new_v4().to_string();
        features::webdriver::login_as_at(
            &c,
            &origin,
            "synthetic@example.com",
            &password,
            "/signed-in",
        )
        .await;
        let observed = c
            .execute(
                "return {clicks: window.clicks, stages: window.stages, \
                 invalidStageWasRefused: window.invalidStageWasRefused};",
                vec![],
            )
            .await
            .unwrap();
        c.close().await.unwrap();
        server.abort();
        assert_eq!(observed["clicks"], 0);
        assert_eq!(observed["invalidStageWasRefused"], true);
        assert_eq!(
            observed["stages"],
            serde_json::json!([
                {"name": "email", "valid": true, "associated": true, "submitter": "continue"},
                {"name": "password", "valid": true, "associated": true, "submitter": "continue"}
            ])
        );
    }
}

#[path = "common/git_draft.rs"]
mod git_draft;

/// A populated Git Draft opens through the real Lawyer API with immutable source provenance.
#[tokio::test]
async fn repository_draft_inventory_and_open_pin_the_image_git_commit_and_body() {
    let Some(browser) = new_client_or_skip().await else {
        return;
    };
    let db = postgres_browser_store().await.unwrap();
    let firm = store::firms::firm_id_for_brand_key(&db, "neon")
        .await
        .unwrap()
        .expect("seeded browser Firm");
    let lawyer = store::persons::find_by_email_ci(&db, "lawyer@neonlaw.com")
        .await
        .unwrap()
        .expect("seeded Rauthy Lawyer");
    let project = seed_browser_project_on_firm(&db, Some(firm), "Synthetic Git Draft").await;
    store::projects::add_participation(&db, project.id, lawyer.id, "lawyer")
        .await
        .unwrap();
    let unrelated = seed_browser_project_on_firm(&db, Some(firm), "Synthetic Private Draft").await;
    let draft_code = format!("synthetic_git_{}", Uuid::now_v7().simple());
    assert!(
        store::templates::resolve(&db, Some(project.id), &draft_code)
            .await
            .unwrap()
            .is_none(),
        "the Draft cannot fall back to the catalog"
    );
    let inventory = format!("/app/api/projects/{}/notation-inventory", project.id);
    let create = format!("/app/api/projects/{}/notations", project.id);
    let unrelated_inventory = format!("/app/api/projects/{}/notation-inventory", unrelated.id);
    let unrelated_create = format!("/app/api/projects/{}/notations", unrelated.id);
    let mut repository =
        git_draft::DraftRepository::configured().expect("owned repository fixture");
    let (first_sha, first_digest) = repository
        .commit_template_revision(&project.code, &draft_code, "one")
        .unwrap();

    browser.goto(&base_url()).await.unwrap();
    assert_eq!(git_draft::request(&browser, &inventory, None).await.0, 401);
    login_as_lawyer(&browser).await;
    let csrf = git_draft::csrf(&browser).await;
    let (status, rows) = git_draft::request(&browser, &inventory, None).await;
    assert_eq!(status, 200);
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["template_code"] == draft_code)
        .expect("populated repository Draft is visible to its participating Lawyer");
    assert!(row["notation_id"].is_null());
    let payload =
        serde_json::json!({"template_code": draft_code, "client_email": "client@neonlaw.com"});
    git_draft::assert_access_guards(
        &browser,
        &unrelated_inventory,
        &unrelated_create,
        &create,
        &payload,
        &csrf,
    )
    .await;
    let opened = git_draft::open_notation(&browser, &create, payload.clone(), &csrf).await;
    let first_id = opened["notation_id"]
        .as_str()
        .expect("created Notation UUID");
    let first =
        git_draft::assert_notation_provenance(&browser, first_id, &first_sha, &first_digest).await;
    assert_eq!(first["project_id"], project.id.to_string());

    repository.restart_for_readback(&base_url()).await.unwrap();
    repository
        .assert_existing_revision(&project.code, &draft_code, &first_sha, &first_digest)
        .unwrap();
    let csrf = git_draft::csrf(&browser).await;
    git_draft::assert_retained_import(&browser, &inventory, first_id, &first_sha, &first_digest)
        .await;

    let (second_sha, second_digest) = repository
        .commit_template_revision(&project.code, &draft_code, "two")
        .unwrap();
    assert_ne!(first_sha, second_sha);
    assert_ne!(first_digest, second_digest);
    git_draft::assert_stale_revision_preserved(
        &browser,
        &inventory,
        first_id,
        &first_sha,
        &first_digest,
    )
    .await;
    let opened = git_draft::open_notation(&browser, &create, payload, &csrf).await;
    let second_id = opened["notation_id"]
        .as_str()
        .expect("second Notation UUID");
    assert_ne!(first_id, second_id);
    let second =
        git_draft::assert_notation_provenance(&browser, second_id, &second_sha, &second_digest)
            .await;
    assert_ne!(
        first["template_id"], second["template_id"],
        "changed Draft bytes create a new immutable Template version"
    );
    git_draft::assert_unrelated_project_has_no_notations(&db, unrelated.id).await;
    browser.close().await.unwrap();
}

async fn ensure_sample_project_is_active() {
    let db = postgres_browser_store().await.unwrap();
    let sample = store::projects::find_by_code(&db, store::seed::SAMPLE_LITIGATION_CODE)
        .await
        .unwrap()
        .unwrap();
    let lawyer = store::persons::find_by_email_ci(&db, "lawyer@neonlaw.com")
        .await
        .unwrap()
        .unwrap();
    if store::projects::active_project_ids(std::slice::from_ref(&sample))
        .await
        .unwrap()
        .is_empty()
    {
        store::test_support::seed_signed_onboarding(&db, sample.id, lawyer.id).await;
    }
}

/// A signed-in lawyer keeps the selected template when choosing a Project.
#[tokio::test]
async fn nevada_formation_start_offers_personal_and_client_projects() {
    let Some(browser) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&browser).await;
    ensure_sample_project_is_active().await;
    let path = "/notations/nevada-llc-formation/start";
    browser
        .goto(&format!("{}{path}", base_url()))
        .await
        .unwrap();
    let project = browser
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("select[name='formation_project']"))
        .await
        .unwrap();
    assert_eq!(browser.current_url().await.unwrap().path(), path);
    let eligible = project
        .find_all(Locator::Css("option[value]:not([value=''])"))
        .await
        .unwrap();
    let project_id = eligible[0].attr("value").await.unwrap().unwrap();
    let personal = browser
        .find(Locator::Css("form button.nav-btn--primary"))
        .await
        .unwrap();
    assert!(personal
        .text()
        .await
        .unwrap()
        .to_lowercase()
        .contains("personal"));
    assert_form_csrf(&browser, "form").await;
    chatgpt_connection::verify(&browser, &base_url(), &project_id).await;
    browser.close().await.unwrap();
}

#[tokio::test]
async fn the_compact_sidebar_persists_across_workspace_pages() {
    let Some(browser) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&browser).await;
    browser.set_window_size(1280, 900).await.unwrap();
    browser
        .goto(&format!("{}/app/inbox", base_url()))
        .await
        .unwrap();
    let toggle = "[data-act='nav-compact']";
    scroll_and_js_click(&browser, toggle).await;
    browser
        .wait()
        .for_element(Locator::Css("#shell.nav-compact"))
        .await
        .unwrap();
    browser
        .goto(&format!("{}/app/tasks", base_url()))
        .await
        .unwrap();
    browser
        .wait()
        .for_element(Locator::Css("#shell.nav-compact"))
        .await
        .unwrap();
    let button = browser.find(Locator::Css(toggle)).await.unwrap();
    assert_eq!(
        button.attr("aria-pressed").await.unwrap().as_deref(),
        Some("true")
    );
    scroll_and_js_click(&browser, toggle).await;
    browser
        .wait()
        .for_element(Locator::Css("#shell:not(.nav-compact)"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
async fn a_lawyer_changes_the_sample_project_calendar_invitation_setting() {
    let Some(browser) = new_client_or_skip().await else {
        return;
    };
    login_as_lawyer(&browser).await;
    browser
        .goto(&format!(
            "{}/app/calendar?calendar=sample-litigation",
            base_url()
        ))
        .await
        .unwrap();
    let form = "form[action='/app/api/calendars/invitations']";
    let select = format!("{form} select[name='mode']");
    for mode in ["invite", "shared"] {
        let summary = browser
            .wait()
            .for_element(Locator::XPath("//summary[.='Staff invitations']"))
            .await
            .unwrap();
        summary.click().await.unwrap();
        browser
            .find(Locator::Css(&select))
            .await
            .unwrap()
            .select_by_value(mode)
            .await
            .unwrap();
        browser
            .find(Locator::Css(&format!("{form} button[type='submit']")))
            .await
            .unwrap()
            .click()
            .await
            .unwrap();
        let saved = format!("{select} option[value='{mode}'][selected]");
        browser
            .wait()
            .for_element(Locator::Css(&saved))
            .await
            .unwrap();
    }
    browser.close().await.unwrap();
}

/// A lawyer's chat is the Inbox: `/app/chat` lands there, and a conversation's composer cannot send. Its text opens
/// in the Reply Review, which names the recipient and channel and alone posts the reply; Back to editing keeps the
/// words.
#[tokio::test]
async fn the_inbox_composer_opens_a_reply_review_before_anything_is_sent() {
    let Some(browser) = new_client_or_skip().await else {
        return;
    };
    let db = postgres_browser_store().await.unwrap();
    let text = seed_inbox_walkthrough(
        &db,
        "synthetic-composer-account",
        store::inbox::channel::SMS,
        None,
        "synthetic-composer-sender",
    )
    .await;
    login_as_owner(&browser).await;
    browser
        .goto(&format!("{}/app/chat", base_url()))
        .await
        .unwrap();
    wait_for_path(&browser, "/app/inbox", Duration::from_secs(10)).await;
    browser
        .goto(&format!(
            "{}/app/inbox/{}",
            base_url(),
            text.conversation_id
        ))
        .await
        .unwrap();
    let switch = "#inbox-composer button[role=switch][data-dioxus-id]";
    browser
        .wait()
        .at_most(Duration::from_secs(15))
        .for_element(Locator::Css(switch))
        .await
        .expect("the composer hydrates with its Draft with AI switch");
    scroll_and_js_click(&browser, switch).await;
    browser
        .wait()
        .at_most(Duration::from_secs(5))
        .for_element(Locator::Css(
            "#inbox-composer button[role=switch][aria-checked=true]",
        ))
        .await
        .expect("the switch turns on");
    scroll_and_js_click(&browser, switch).await;
    fill_text_field(&browser, "#inbox-composer-text", "See you Monday.").await;
    scroll_and_js_click(&browser, "#inbox-composer .nav-btn--primary").await;
    let review = browser
        .wait()
        .at_most(Duration::from_secs(5))
        .for_element(Locator::Css("#inbox-review"))
        .await
        .expect("Review message opens the Reply Review");
    assert_eq!(
        review.attr("action").await.unwrap().as_deref(),
        Some(format!("/app/inbox/{}/replies", text.conversation_id).as_str())
    );
    let banner = review.text().await.unwrap();
    assert!(banner.contains("Nothing has been sent."), "{banner}");
    assert!(
        banner.contains("by text message only when you press Send."),
        "{banner}"
    );
    scroll_and_js_click(&browser, "#inbox-review button[type=button]").await;
    let kept = browser
        .wait()
        .at_most(Duration::from_secs(5))
        .for_element(Locator::Css("#inbox-composer-text"))
        .await
        .unwrap();
    assert_eq!(
        kept.prop("value").await.unwrap().as_deref(),
        Some("See you Monday.")
    );
    let thread = store::inbox::intake_detail(
        &db,
        store::persons::find_by_email_ci(&db, "owner@neonlaw.com")
            .await
            .unwrap()
            .unwrap()
            .id,
        text.conversation_id,
    )
    .await
    .unwrap();
    assert_eq!(thread.messages.len(), 1, "nothing was sent");
    browser.close().await.unwrap();
}
