//! Connect as the browser's signed-in lawyer, then approve a Project for a workflow.

use std::time::Duration;

use fantoccini::{Client, Locator};
use features::webdriver::wait_for_text;
use scraper::{Html, Selector};
use serde_json::{json, Value};
use url::Url;

const CALLBACK: &str = "https://chatgpt.com/connector_platform_oauth_redirect";

async fn connect(browser: &Client, http: &reqwest::Client, base: &str) -> String {
    let metadata: Value = http
        .get(format!(
            "{base}/.well-known/oauth-protected-resource/app/mcp"
        ))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let resource = metadata["resource"].as_str().unwrap();
    let verifier = portal::oauth::pkce_verifier();
    let challenge = portal::oauth::pkce_challenge(&verifier);
    let authorize = Url::parse_with_params(
        &format!("{base}/auth/mcp/authorize"),
        [
            ("client_id", "navigator-chatgpt"),
            ("redirect_uri", CALLBACK),
            ("state", "sample"),
            ("resource", resource),
            ("response_type", "code"),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ],
    )
    .unwrap();
    browser.goto(authorize.as_str()).await.unwrap();
    let heading = browser.find(Locator::Css("h1")).await.unwrap();
    assert_eq!(heading.text().await.unwrap(), "Sign in");
    assert!(browser.find(Locator::Css("select")).await.is_err());
    let allow = browser
        .find(Locator::Css("form button.nav-btn--primary"))
        .await
        .unwrap();
    assert_eq!(allow.text().await.unwrap(), "Allow access");
    assert_eq!(
        browser
            .find(Locator::Css("button[name='decision'][value='cancel']"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "Cancel"
    );
    let csrf = browser
        .find(Locator::Css("input[name='csrf']"))
        .await
        .unwrap()
        .attr("value")
        .await
        .unwrap()
        .unwrap();
    let cookies = browser.get_all_cookies().await.unwrap();
    let cookie = cookies
        .iter()
        .find(|cookie| cookie.name() == "navigator_session")
        .unwrap();

    let code = authorization_code(http, authorize, cookie.value(), csrf).await;
    let token: Value = http
        .post(format!("{base}/auth/mcp/token"))
        .form(&[
            ("client_id", "navigator-chatgpt"),
            ("redirect_uri", CALLBACK),
            ("grant_type", "authorization_code"),
            ("resource", resource),
            ("code", &code),
            ("code_verifier", &verifier),
        ])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    token["access_token"].as_str().unwrap().to_owned()
}

// Read the local authorization response without following its navigation to ChatGPT.
async fn authorization_code(
    http: &reqwest::Client,
    authorize: Url,
    cookie: &str,
    csrf: String,
) -> String {
    let html = http
        .post(authorize)
        .header("cookie", format!("navigator_session={cookie}"))
        .form(&[("csrf", csrf)])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    let document = Html::parse_document(&html);
    let link = Selector::parse("a[rel='noreferrer']").unwrap();
    let href = document
        .select(&link)
        .next()
        .unwrap()
        .value()
        .attr("href")
        .unwrap();
    Url::parse(href)
        .unwrap()
        .query_pairs()
        .find(|(name, _)| name == "code")
        .unwrap()
        .1
        .into_owned()
}

pub async fn verify(browser: &Client, base: &str, project: &str) {
    let http = reqwest::Client::new();
    let token = connect(browser, &http, base).await;
    let handoff = async || {
        http.post(format!("{base}/app/mcp"))
            .bearer_auth(&token)
            .json(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "notation_handoff", "arguments": {
                    "project_id": project, "target": {"template_code": "mutual_nda"}
                }}
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let pending = handoff().await;
    let approval = &pending["result"]["structuredContent"];
    assert_eq!(approval["status"], "project_approval_required", "{pending}");
    browser
        .goto(approval["url"].as_str().unwrap())
        .await
        .unwrap();
    let button = browser
        .find(Locator::Css("button[type='submit']"))
        .await
        .unwrap();
    assert_eq!(button.text().await.unwrap(), "Allow Project");
    button.click().await.unwrap();
    wait_for_text(browser, "Project approved.", Duration::from_secs(10)).await;
    let result = handoff().await;
    let url = result["result"]["structuredContent"]["url"]
        .as_str()
        .unwrap();
    let url = Url::parse(url).unwrap();
    assert!(url.path().ends_with("/notations/new"));
    assert_eq!(url.query(), Some("template_code=mutual_nda"));
    browser.goto(url.as_str()).await.unwrap();
    assert!(browser
        .find(Locator::Css(
            "input[name='template_code'][value='mutual_nda']"
        ))
        .await
        .is_ok());
}
