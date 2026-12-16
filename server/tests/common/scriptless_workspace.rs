//! Workspace entry points with page scripts disabled.
//!
//! Signing in drives `Client::execute`, which a scripts-disabled session
//! cannot run, so these checks stop at the sign-in boundary: each workspace
//! page sends a visitor without scripts to a sign-in form they can complete.
//! The authenticated outcomes — matter opening, upload and retry, the Project
//! Calendar, brand accounts, time entry, and their CSRF and cross-Project
//! refusals — are proved in-process by `server/tests/scriptless_workspace_native.rs`.

use std::time::Duration;

use fantoccini::Locator;
use features::webdriver::base_url;

#[tokio::test]
async fn workspace_pages_reach_a_sign_in_form_without_scripts() {
    let Some(c) = crate::scriptless::scriptless_client().await else {
        return;
    };
    for path in [
        "/app/home?mode=detailed",
        "/app/projects/new",
        "/app/projects/sample-litigation/documents",
        "/app/projects/sample-litigation/matter-calendar",
        "/app/portal",
    ] {
        c.goto(&format!("{}{path}", base_url())).await.unwrap();
        // One configured provider redirects straight to it; a chooser offers
        // ordinary links to each.
        if let Ok(link) = c.find(Locator::Css("a[href^='/auth/login/']")).await {
            link.follow().await.unwrap();
        }
        c.wait()
            .at_most(Duration::from_secs(20))
            .for_element(Locator::Css("input[name='email']"))
            .await
            .unwrap_or_else(|_| panic!("{path} reaches an email field without scripts"));
        assert!(
            c.find_all(Locator::Css("form[action^='/app/']"))
                .await
                .unwrap()
                .is_empty(),
            "{path} shows no workspace form before sign-in"
        );
    }
    c.close().await.unwrap();
}
