//! Viewers and their native paths, with page scripts disabled and with CDN
//! hosts unreachable.
//!
//! Each journey reaches content an optional viewer enhances: a shared
//! notation link, workshop slides, a Mermaid diagram, a filed PDF, and the
//! interactive views a page links to. A scripts-disabled session proves the
//! server-rendered path alone gets there; a CDN-blocked session proves a
//! viewer that loads keeps that path when the CDN does not answer. Sessions
//! without scripts read the DOM through WebDriver's element endpoints only.

use std::time::Duration;

use fantoccini::{Client, Locator};
use features::webdriver::{
    base_url, login_as_lawyer, new_client_or_skip, new_client_without_or_skip, Enhancements,
};

use crate::scriptless::{carry_session, scriptless_client};

async fn cdn_blocked_client() -> Option<Client> {
    new_client_without_or_skip(Enhancements::CdnBlocked).await
}

async fn wait_for(c: &Client, css: &str) -> fantoccini::elements::Element {
    c.wait()
        .at_most(Duration::from_secs(20))
        .for_element(Locator::Css(css))
        .await
        .unwrap_or_else(|_| panic!("`{css}` never appeared"))
}

/// Follow the link at `css` and return the path it reached.
async fn follow(c: &Client, css: &str) -> String {
    let href = wait_for(c, css)
        .await
        .attr("href")
        .await
        .unwrap()
        .unwrap_or_else(|| panic!("`{css}` has an href"));
    c.find(Locator::Css(css))
        .await
        .unwrap()
        .follow()
        .await
        .unwrap();
    let started = std::time::Instant::now();
    loop {
        let url = c.current_url().await.unwrap();
        if url.as_str().ends_with(&href) {
            return url.path().to_string();
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "never reached {href}: {url}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_shared_notation_link_lands_on_its_provision_without_scripts() {
    for c in [scriptless_client().await, cdn_blocked_client().await] {
        let Some(c) = c else {
            return;
        };
        let page = format!("{}/notations/mutual-nda", base_url());
        c.goto(&page).await.unwrap();
        let id = wait_for(&c, "section.harvard-unit[id]")
            .await
            .attr("id")
            .await
            .unwrap()
            .expect("a provision id");
        // A fresh document, addressed by the fragment a reader shares.
        c.goto("about:blank").await.unwrap();
        c.goto(&format!("{page}#{id}")).await.unwrap();
        let target = c
            .wait()
            .at_most(Duration::from_secs(10))
            .for_element(Locator::Id(&id))
            .await
            .expect("the shared fragment names an element");
        assert!(
            !target.text().await.unwrap().trim().is_empty(),
            "the provision's text is server-rendered"
        );
        c.close().await.unwrap();
    }
}

#[tokio::test]
async fn workshop_slides_step_by_ordinary_links_without_scripts() {
    for c in [scriptless_client().await, cdn_blocked_client().await] {
        let Some(c) = c else {
            return;
        };
        c.goto(&format!("{}/workshops/mutual-nda/step/1", base_url()))
            .await
            .unwrap();
        assert!(
            wait_for(&c, ".workshop-progress[role='progressbar']")
                .await
                .attr("aria-valuenow")
                .await
                .unwrap()
                .is_some_and(|now| now == "1"),
            "the progress is server-rendered"
        );
        assert!(follow(&c, "a[data-catalog-nav='next']")
            .await
            .ends_with("/step/2"));
        assert!(follow(&c, "a[data-catalog-nav='prev']")
            .await
            .ends_with("/step/1"));
        assert!(follow(&c, ".workshop-step__links a[href$='/slides']")
            .await
            .ends_with("/slides"));
        // The certificate request is a native form, offered without a script.
        let certificate = wait_for(&c, ".workshop-certificate").await;
        assert_eq!(certificate.attr("hidden").await.unwrap(), None);
        certificate
            .find(Locator::Css("form[method='post'] button[type='submit']"))
            .await
            .expect("the certificate form submits natively");
        c.close().await.unwrap();
    }
}

#[tokio::test]
async fn a_diagram_reads_as_its_source_without_scripts_and_renders_with_the_cdn_blocked() {
    let open_diagram_slide = |c: Client| async move {
        c.goto(&format!(
            "{}/presentations/agentic-lawyering/slides",
            base_url()
        ))
        .await
        .unwrap();
        let link = c
            .wait()
            .at_most(Duration::from_secs(20))
            .for_element(Locator::XPath(
                "//a[contains(@class,'slide-thumb__caption')][contains(., 'DBOS: the onboarding, drawn')]",
            ))
            .await
            .expect("the diagram slide's link on the light table");
        link.follow().await.unwrap();
        c
    };

    if let Some(c) = scriptless_client().await {
        let c = open_diagram_slide(c).await;
        let source = wait_for(&c, "pre > code.language-mermaid")
            .await
            .text()
            .await
            .unwrap();
        assert!(
            source.contains("-->") || source.contains("->>"),
            "the diagram's source is readable: {source}"
        );
        c.close().await.unwrap();
    }

    // The viewer is vendored, so a blocked CDN changes nothing: the figure
    // draws and the source stays on the page beneath it.
    if let Some(c) = cdn_blocked_client().await {
        let c = open_diagram_slide(c).await;
        wait_for(&c, ".nav-mermaid iframe[sandbox='allow-scripts']").await;
        wait_for(&c, ".nav-mermaid details code.language-mermaid").await;
        c.close().await.unwrap();
    }
}

/// File one small PDF on the sample litigation matter and return its
/// document page path.
async fn filed_pdf_path() -> String {
    let db = store::application_store::ApplicationStore::uninitialized();
    let storage = cloud::from_env().await.expect("the harness object store");
    let project = store::projects::find_by_code(&db, store::seed::SAMPLE_LITIGATION_CODE)
        .await
        .unwrap()
        .expect("the sample litigation matter");
    let pdf = pdf::render("Scriptless preview fixture").expect("render a PDF");
    let doc = store::documents::ingest_bytes_exactly_once(
        &db,
        &storage,
        &store::documents::IngestArgs {
            project_id: project.id,
            source: "upload",
            filename: "scriptless-preview.pdf",
            kind: "unclassified",
            content_type: "application/pdf",
            description: None,
            visibility: "client",
            secondary_storage_key: None,
        },
        &pdf,
    )
    .await
    .expect("file the PDF");
    format!(
        "/app/projects/{}/documents/{}",
        store::seed::SAMPLE_LITIGATION_CODE,
        doc.asset_id
    )
}

#[tokio::test]
async fn a_filed_pdf_is_reachable_without_scripts_and_previews_with_the_cdn_blocked() {
    let Some(lawyer) = new_client_or_skip().await else {
        return;
    };
    let path = filed_pdf_path().await;
    login_as_lawyer(&lawyer).await;

    if let Some(c) = scriptless_client().await {
        carry_session(&lawyer, &c).await;
        c.goto(&format!("{}{path}", base_url())).await.unwrap();
        let download = wait_for(&c, ".document-actions a[href*='/download']")
            .await
            .attr("href")
            .await
            .unwrap()
            .unwrap();
        let preview = wait_for(&c, ".pdf-viewer a[href*='/download']")
            .await
            .attr("href")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(preview, download, "the preview offers the same PDF");
        c.close().await.unwrap();
    }
    lawyer.close().await.unwrap();

    if let Some(c) = cdn_blocked_client().await {
        login_as_lawyer(&c).await;
        let url = path.replacen("/app/", "/portal/", 1);
        let list = url.rsplit_once('/').unwrap().0;
        c.goto(&format!("{}{list}/", base_url())).await.unwrap();
        wait_for(&c, ".sidebar").await;
        c.goto(&format!("{}{url}", base_url())).await.unwrap();
        wait_for(&c, ".topbar").await;
        wait_for(&c, ".sidebar").await;
        wait_for(&c, ".document-actions a[href*='/download']").await;
        wait_for(&c, ".pdf-viewer canvas.pdf-viewer__page").await;
        c.close().await.unwrap();
    }
}

/// The interactive views a reader enters by link: the projector face of a
/// slide and the full light table. Each loads with its fallback content.
#[tokio::test]
async fn interactive_views_open_by_link_with_their_fallback_content() {
    for c in [scriptless_client().await, cdn_blocked_client().await] {
        let Some(c) = c else {
            return;
        };
        c.goto(&format!("{}/workshops/mutual-nda/step/1", base_url()))
            .await
            .unwrap();
        // The display face opens in a new window for a presenter; following
        // its href in this one reaches the same page.
        assert!(follow(&c, ".workshop-step__links a[href*='/display/']")
            .await
            .ends_with("/display/1"));
        wait_for(&c, "[data-catalog-display] .catalog-display-slide").await;
        assert!(follow(&c, "a[data-catalog-nav='next']")
            .await
            .ends_with("/display/2"));
        c.close().await.unwrap();
    }
}
