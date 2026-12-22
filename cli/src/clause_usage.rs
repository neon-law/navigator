//! Read the Clause provenance report from the signed-in Navigator site.

use anyhow::{anyhow, Result};
use std::process::ExitCode;

async fn read(code: &str, host: Option<&str>) -> Result<serde_json::Value> {
    let (base, token) = crate::remote::resolve(host)?;
    let mut url = reqwest::Url::parse(&base)?;
    url.path_segments_mut()
        .map_err(|()| anyhow!("cannot build the Clause usage URL"))?
        .pop_if_empty()
        .extend(["app", "api", "clauses", code, "usage"]);
    let data = crate::remote::authenticated_client_builder(&base)?
        .build()?
        .get(url)
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(data)
}

/// Print participation-scoped Clause usage as JSON.
pub async fn run(code: &str, host: Option<&str>) -> ExitCode {
    match read(code, host)
        .await
        .and_then(|data| Ok(serde_json::to_string_pretty(&data)?))
    {
        Ok(data) => {
            println!("{data}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator notation clause-usage: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::read;
    use serde_json::json;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn reads_scoped_pins_with_the_site_session() {
        let server = MockServer::start().await;
        let base = server.uri();
        let _login = crate::projects::test_login::signed_in(&base).await;
        let expected =
            json!({"versions": {"1": {"templates": [{"project": "sample"}], "notations": []}}});
        Mock::given(method("GET"))
            .and(path("/app/api/clauses/engagement_technology/usage"))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&expected))
            .expect(2)
            .mount(&server)
            .await;
        assert_eq!(
            read("engagement_technology", Some(&base)).await.unwrap(),
            expected
        );
        let code = super::run("engagement_technology", Some(&base)).await;
        assert_eq!(code, std::process::ExitCode::SUCCESS);
        server.verify().await;
    }
}
