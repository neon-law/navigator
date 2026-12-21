//! The standing Forgejo credential a fleet bump reads for each forge host.
//!
//! The lawyer creates one `navigator-release` access token per forge host in
//! the Forgejo UI, with no expiry, and stores it once with `git credential
//! approve`. Before any work starts, `navigator sync --bump` proves that each
//! host's stored credential authenticates (`GET /api/v1/user`) and can read
//! the membership of every organization the fleet's repositories live in
//! (`GET /api/v1/orgs/{org}/members/{login}`). A finding names the fix and
//! never the token.

use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::{json, Value};

/// The access token's name in the Forgejo UI.
pub(crate) const TOKEN_NAME: &str = "navigator-release";

/// The least-privilege scopes the fleet bump's API calls need. See
/// `docs/project-repositories.md#the-navigator-release-token` for the call list.
pub(crate) const SCOPES: &str = "write:repository, read:organization, read:user, read:package";

/// One host's credential finding. `fix` is present exactly when the host
/// holds the bump.
pub(super) async fn check(
    root: &str,
    orgs: &BTreeSet<String>,
    projects: usize,
    token: Option<String>,
) -> Value {
    let mut row = json!({"projects": projects, "token": TOKEN_NAME});
    let finding = match token {
        None => Err(missing(root)),
        Some(token) => verify(root, orgs, &token).await.map(|login| {
            row["login"] = json!(login);
        }),
    };
    match finding {
        Ok(()) => row["status"] = json!("ready"),
        Err((status, fix)) => {
            row["status"] = json!(status);
            row["fix"] = json!(fix);
        }
    }
    row
}

type Finding = (&'static str, String);

async fn verify(root: &str, orgs: &BTreeSet<String>, token: &str) -> Result<String, Finding> {
    let unreachable = |detail: String| ("unreachable", format!("{root} did not answer: {detail}"));
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| unreachable(error.to_string()))?;
    let get = |path: String| {
        http.get(format!("{root}/api/v1/{path}"))
            .bearer_auth(token)
            .send()
    };
    let user = get("user".into())
        .await
        .map_err(|error| unreachable(error.without_url().to_string()))?;
    match user.status().as_u16() {
        200 => {}
        401 => return Err(revoked(root)),
        403 => return Err(under_scoped(root, "read:user")),
        status => return Err(unreachable(format!("GET /api/v1/user answered {status}"))),
    }
    let login = user
        .json::<Value>()
        .await
        .ok()
        .and_then(|body| body["login"].as_str().map(str::to_owned))
        .ok_or_else(|| unreachable("GET /api/v1/user returned no login".into()))?;
    for org in orgs {
        let membership = get(format!("orgs/{org}/members/{login}"))
            .await
            .map_err(|error| unreachable(error.without_url().to_string()))?;
        match membership.status().as_u16() {
            204 => {}
            401 => return Err(revoked(root)),
            403 => return Err(under_scoped(root, "read:organization")),
            302 | 404 => {
                return Err((
                    "not_a_member",
                    format!(
                        "{login} is not a member of {org} on {root}; ask an owner of {org} to add \
                         {login}, then re-run"
                    ),
                ));
            }
            status => {
                return Err(unreachable(format!(
                    "the {org} membership read answered {status}"
                )));
            }
        }
    }
    Ok(login)
}

fn create(root: &str) -> String {
    let host = root.trim_start_matches("https://");
    format!(
        "In Forgejo at {root}/user/settings/applications, generate an access token named \
         {TOKEN_NAME} with no expiry and the scopes {SCOPES}. Then run `git credential approve`, \
         type protocol=https, host={host}, username=<your Forgejo login>, password=<paste the \
         token> on separate lines, and end with a blank line."
    )
}

fn missing(root: &str) -> Finding {
    (
        "missing",
        format!(
            "No Forgejo credential is stored for {root}. {}",
            create(root)
        ),
    )
}

fn revoked(root: &str) -> Finding {
    (
        "revoked",
        format!(
            "Forgejo at {root} refused the stored credential. Delete the old {TOKEN_NAME} token \
             there, run `printf 'protocol=https\\nhost={}\\n\\n' | git credential reject`, and \
             store a new one. {}",
            root.trim_start_matches("https://"),
            create(root)
        ),
    )
}

fn under_scoped(root: &str, scope: &str) -> Finding {
    (
        "under_scoped",
        format!(
            "The stored credential for {root} lacks {scope}. Forgejo cannot add scopes to a \
             token: delete {TOKEN_NAME} there and generate it again. {}",
            create(root)
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::check;
    use std::collections::BTreeSet;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const TOKEN: &str = "synthetic-standing-token";

    async fn forge(user: u16, member: u16) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/user"))
            .and(header("authorization", format!("Bearer {TOKEN}")))
            .respond_with(
                ResponseTemplate::new(user).set_body_json(serde_json::json!({"login": "counsel"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/example-firm/members/counsel"))
            .respond_with(ResponseTemplate::new(member))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn each_credential_finding_names_its_fix_and_never_the_token() {
        let orgs = BTreeSet::from(["example-firm".to_owned()]);
        for (user, member, status, fix) in [
            (200, 204, "ready", None),
            (401, 204, "revoked", Some("git credential reject")),
            (403, 204, "under_scoped", Some("lacks read:user")),
            (200, 403, "under_scoped", Some("lacks read:organization")),
            (
                200,
                404,
                "not_a_member",
                Some("not a member of example-firm"),
            ),
        ] {
            let server = forge(user, member).await;
            let row = check(&server.uri(), &orgs, 2, Some(TOKEN.into())).await;
            assert_eq!(row["status"], status, "{row}");
            match fix {
                None => {
                    assert_eq!(row["login"], "counsel");
                    assert!(row.get("fix").is_none());
                }
                Some(fix) => assert!(row["fix"].as_str().unwrap().contains(fix), "{row}"),
            }
            assert!(!row.to_string().contains(TOKEN));
        }
        let row = check("https://forge.example.test", &orgs, 1, None).await;
        assert_eq!(row["status"], "missing");
        let fix = row["fix"].as_str().unwrap();
        assert!(fix.contains("navigator-release") && fix.contains("git credential approve"));
        assert!(fix.contains("write:repository, read:organization, read:user, read:package"));
    }

    #[tokio::test]
    async fn an_unexpected_answer_or_a_silent_forge_is_unreachable() {
        let orgs = BTreeSet::from(["example-firm".to_owned()]);
        for (user, member, status, fix) in [
            (500, 204, "unreachable", "GET /api/v1/user answered 500"),
            (200, 401, "revoked", "git credential reject"),
            (200, 500, "unreachable", "membership read answered 500"),
        ] {
            let server = forge(user, member).await;
            let row = check(&server.uri(), &orgs, 1, Some(TOKEN.into())).await;
            assert_eq!(row["status"], status, "{row}");
            assert!(row["fix"].as_str().unwrap().contains(fix), "{row}");
        }
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/user"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        let row = check(&server.uri(), &orgs, 1, Some(TOKEN.into())).await;
        assert!(row["fix"].as_str().unwrap().contains("no login"), "{row}");
        let row = check("http://127.0.0.1:9", &orgs, 1, Some(TOKEN.into())).await;
        assert_eq!(row["status"], "unreachable", "{row}");
        assert!(!row.to_string().contains(TOKEN));
    }
}
