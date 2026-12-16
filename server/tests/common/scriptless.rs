//! Essential public journeys with page scripts disabled.
//!
//! Every page here must work from server-rendered HTML, links, and native
//! forms. These sessions cannot run `Client::execute`, so each assertion reads
//! the DOM through WebDriver's element endpoints and checks the outcome a
//! visitor sees: the page reached, the record shown, the refusal kept.

use std::time::Duration;

use fantoccini::{Client, Locator};
use features::webdriver::{base_url, new_client_without_or_skip, Enhancements};
use tower_cookies::cookie::SameSite;

pub async fn scriptless_client() -> Option<Client> {
    new_client_without_or_skip(Enhancements::ScriptsDisabled).await
}

/// Carry the Navigator session from `signed_in` into `c`. Sign-in needs the
/// identity provider's scripts; the pages under test do not. Only the session
/// cookie moves. fantoccini sends an unset `SameSite` as `None`, which Chrome
/// refuses on a plain-HTTP origin, so the copy names `Lax`.
pub async fn carry_session(signed_in: &Client, c: &Client) {
    let session = signed_in
        .get_all_cookies()
        .await
        .unwrap()
        .into_iter()
        .find(|cookie| cookie.name() == "navigator_session")
        .expect("the signed-in session cookie");
    c.goto(&format!("{}/", base_url())).await.unwrap();
    let mut session = session.into_owned();
    session.set_same_site(SameSite::Lax);
    if base_url().starts_with("http://") {
        session.set_secure(false);
    }
    c.add_cookie(session).await.unwrap();
}

/// Follow the link at `css` and wait for the next document to show `heading`.
pub async fn follow_link_to_heading(c: &Client, css: &str, heading: &str) {
    c.find(Locator::Css(css))
        .await
        .unwrap_or_else(|_| panic!("link `{css}`"))
        .follow()
        .await
        .unwrap_or_else(|_| panic!("follow `{css}`"));
    let h1 = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("h1"))
        .await
        .expect("an h1 on the linked page");
    let text = h1.text().await.unwrap();
    assert!(text.contains(heading), "expected `{heading}` in `{text}`");
}

#[tokio::test]
async fn public_navigation_reaches_workshops_and_notations_without_scripts() {
    let Some(c) = scriptless_client().await else {
        return;
    };
    for (path, heading) in [
        ("/workshops/mutual-nda", "Explore a Mutual NDA"),
        ("/notations/mutual-nda", "Mutual Non-Disclosure Agreement"),
    ] {
        c.goto(&format!("{}/", base_url())).await.unwrap();
        follow_link_to_heading(&c, &format!("a[href='{path}']"), heading).await;
    }
    c.close().await.unwrap();
}

#[tokio::test]
async fn public_notation_text_is_readable_without_scripts() {
    let Some(c) = scriptless_client().await else {
        return;
    };
    c.goto(&format!("{}/notations/mutual-nda", base_url()))
        .await
        .unwrap();
    let body = c
        .find(Locator::Css("main"))
        .await
        .expect("the notation's main content")
        .text()
        .await
        .unwrap();
    assert!(
        body.len() > 200,
        "the notation's text renders on the server: {body}"
    );
    c.close().await.unwrap();
}

#[tokio::test]
async fn sign_in_reaches_the_identity_provider_without_scripts() {
    let Some(c) = scriptless_client().await else {
        return;
    };
    c.goto(&format!("{}/auth/login?return_to=/app/team", base_url()))
        .await
        .unwrap();
    // One configured provider redirects straight to it; a chooser offers
    // ordinary links and the password form. Either way a visitor without
    // scripts reaches a field that takes their email.
    if let Ok(link) = c.find(Locator::Css("a[href^='/auth/login/']")).await {
        link.follow().await.unwrap();
    }
    c.wait()
        .at_most(Duration::from_secs(20))
        .for_element(Locator::Css("input[name='email']"))
        .await
        .expect("an email field on the sign-in page");
    c.close().await.unwrap();
}

#[tokio::test]
async fn native_signup_form_keeps_its_refusal_without_scripts() {
    let Some(c) = scriptless_client().await else {
        return;
    };
    c.goto(&format!("{}/auth/signup", base_url()))
        .await
        .unwrap();
    c.find(Locator::Css("input[name='age']"))
        .await
        .expect("the age screen")
        .send_keys("12")
        .await
        .unwrap();
    c.find(Locator::Css(
        "form[action='/auth/signup/age'] button[type='submit']",
    ))
    .await
    .unwrap()
    .click()
    .await
    .unwrap();
    let alert = c
        .wait()
        .at_most(Duration::from_secs(10))
        .for_element(Locator::Css("[role='alert']"))
        .await
        .expect("the refusal after a native POST");
    assert!(!alert.text().await.unwrap().is_empty());
    assert!(c
        .find_all(Locator::Css("input[name='email'], input[name='password']"))
        .await
        .unwrap()
        .is_empty());
    c.close().await.unwrap();
}

/// On each prepared practice Brand, a visitor without scripts reaches signup
/// and sends an inquiry through the native contact form.
#[tokio::test]
async fn brand_visitors_reach_signup_and_send_an_inquiry_without_scripts() {
    let Some(c) = scriptless_client().await else {
        return;
    };
    let session = c.clone();
    crate::practice_preview::PracticePreview::run(|preview| {
        let c = session;
        Box::pin(async move {
            for (key, origin) in &preview.sites {
                c.goto(&format!("{origin}/auth/signup")).await.unwrap();
                c.wait()
                    .at_most(Duration::from_secs(10))
                    .for_element(Locator::Css("form[action='/auth/signup/age']"))
                    .await
                    .unwrap_or_else(|_| panic!("{key:?} native signup form"));

                c.goto(origin).await.unwrap();
                c.find(Locator::Css("a[href='/contact']"))
                    .await
                    .unwrap_or_else(|_| panic!("{key:?} contact link"))
                    .follow()
                    .await
                    .unwrap();
                c.wait()
                    .at_most(Duration::from_secs(10))
                    .for_element(Locator::Css("form[action='/leads'] input[name='email']"))
                    .await
                    .unwrap_or_else(|_| panic!("{key:?} contact form"))
                    .send_keys(&format!("scriptless-browser-{}@example.com", key.as_str()))
                    .await
                    .unwrap();
                c.find(Locator::Css("form[action='/leads'] button[type='submit']"))
                    .await
                    .unwrap()
                    .click()
                    .await
                    .unwrap();
                let started = std::time::Instant::now();
                while !c
                    .current_url()
                    .await
                    .unwrap()
                    .path()
                    .starts_with("/contact/sent")
                {
                    assert!(
                        started.elapsed() < Duration::from_secs(10),
                        "{key:?} inquiry reaches the sent page"
                    );
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        })
    })
    .await;
    c.close().await.unwrap();
}
