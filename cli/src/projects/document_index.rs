//! `navigator project index` and `navigator project search --semantic`: the
//! site's [document index](../../../docs/document-index.md), read from the
//! command line.

use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Map, Value};

use crate::{commands::IndexArgs, projects::communication::coordinates, remote};

/// Summary characters in the compact read. Ten rows stay under 4 KB of JSON.
const COMPACT_SUMMARY: usize = 160;

async fn call(request: reqwest::RequestBuilder, action: &str) -> Result<Value> {
    let response = request
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await
        .with_context(|| action.to_owned())?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("read the document index response")?;
    if !status.is_success() {
        return Err(anyhow!("{}", remote::server_error(status, &body)));
    }
    serde_json::from_str(&body).context("parse the document index response")
}

fn finish(command: &str, result: Result<String>) -> ExitCode {
    match result {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator: project {command}: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn rows(response: &mut Value, key: &str) -> Result<Vec<Value>> {
    match response.get_mut(key).map(Value::take) {
        Some(Value::Array(rows)) => Ok(rows),
        _ => Err(anyhow!("the site answered without `{key}`")),
    }
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or_default()
}

fn holds(row: &Value, words: &[String]) -> bool {
    let searched = [
        "slug",
        "kind",
        "source_roles",
        "document_date",
        "summary",
        "key_fields",
    ]
    .map(|key| row[key].to_string())
    .join(" ")
    .to_lowercase();
    words.iter().all(|word| searched.contains(word.as_str()))
}

/// The field that names a row: its slug, or an id when it was filed without one.
fn named_by(row: &Value) -> &'static str {
    ["slug", "communication_id"]
        .into_iter()
        .find(|key| row[key].is_string())
        .unwrap_or("asset_id")
}

fn name(row: &Value) -> String {
    match named_by(row) {
        "slug" => text(row, "slug").to_owned(),
        "communication_id" => format!("communication {}", text(row, "communication_id")),
        key => format!("document {}", text(row, key)),
    }
}

fn compact(row: &Value) -> Value {
    let mut kept = Map::new();
    kept.insert(named_by(row).into(), row[named_by(row)].clone());
    kept.insert("version".into(), row["version"].clone());
    kept.insert("kind".into(), row["kind"].clone());
    for (from, to) in [("document_date", "date"), ("page_count", "pages")] {
        if !row[from].is_null() {
            kept.insert(to.into(), row[from].clone());
        }
    }
    if row["visibility"] == "client" {
        kept.insert("visibility".into(), json!("client"));
    }
    if row["stale"] == true {
        kept.insert("stale".into(), json!(true));
    }
    if let Some(summary) = row["summary"].as_str() {
        kept.insert(
            "summary".into(),
            json!(document_text::outline::clip(summary, COMPACT_SUMMARY)),
        );
    }
    Value::Object(kept)
}

fn line(row: &Value, full: bool) -> String {
    let summary = row["summary"].as_str().unwrap_or("(not read yet)");
    let summary = if full {
        summary.to_owned()
    } else {
        document_text::outline::clip(summary, COMPACT_SUMMARY)
    };
    let date = row["document_date"].as_str().unwrap_or("undated   ");
    let stale = if row["stale"] == true { " (stale)" } else { "" };
    format!(
        "{date}  {}  v{}  {}{stale}\n    {summary}",
        name(row),
        row["version"],
        text(row, "kind"),
    )
}

fn render(rows: Vec<Value>, query: Option<&str>, full: bool, json: bool) -> String {
    let words: Vec<String> = query
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let rows: Vec<Value> = rows.into_iter().filter(|row| holds(row, &words)).collect();
    if json {
        let documents = if full {
            rows
        } else {
            rows.iter().map(compact).collect()
        };
        return json!({ "documents": documents }).to_string();
    }
    if rows.is_empty() {
        return "No documents match.".into();
    }
    rows.iter()
        .map(|row| line(row, full))
        .collect::<Vec<_>>()
        .join("\n")
}

pub async fn list(read: IndexArgs) -> ExitCode {
    let result = async {
        let (base, token, id) =
            coordinates(read.host.host.as_deref(), read.project.as_deref()).await?;
        let mut parameters = Vec::new();
        if let Some(kind) = &read.kind {
            parameters.push(("kind", kind.clone()));
        }
        for (key, date) in [("since", read.since), ("until", read.until)] {
            if let Some(date) = date {
                parameters.push((key, date.to_string()));
            }
        }
        let request = reqwest::Client::new()
            .get(format!("{base}/app/api/projects/{id}/document-index"))
            .bearer_auth(token)
            .query(&parameters);
        let mut response = call(request, "read the document index").await?;
        // The words stay here: a query string reaches the site's access logs.
        Ok(render(
            rows(&mut response, "documents")?,
            read.query.as_deref(),
            read.full,
            read.json,
        ))
    }
    .await;
    finish("index", result)
}

pub async fn refresh(
    host: Option<&str>,
    project: Option<&str>,
    all: bool,
    dry_run: bool,
) -> ExitCode {
    let result = async {
        let (base, token, id) = coordinates(host, project).await?;
        let request = reqwest::Client::new()
            .post(format!(
                "{base}/app/api/projects/{id}/document-index/refresh"
            ))
            .bearer_auth(token)
            .json(&json!({"all": all, "dry_run": dry_run}));
        let mut response = call(request, "refresh the document index").await?;
        let documents = rows(&mut response, "documents")?;
        let mut lines: Vec<String> = documents
            .iter()
            .map(|row| format!("  {}", name(row)))
            .collect();
        lines.insert(
            0,
            match (documents.len(), dry_run) {
                (0, _) => "Every document is current.".into(),
                (count, true) => format!("A refresh would read {count} document(s):"),
                (count, false) => format!("The site is reading {count} document(s):"),
            },
        );
        Ok(lines.join("\n"))
    }
    .await;
    finish("index refresh", result)
}

fn passage(hit: &Value) -> String {
    let page = hit["page"]
        .as_i64()
        .map(|page| format!(" page {page}"))
        .unwrap_or_default();
    let excerpt: Vec<&str> = text(hit, "excerpt").split_whitespace().collect();
    format!(
        "{} v{}{page}\n    {}",
        name(hit),
        hit["version"],
        excerpt.join(" ")
    )
}

pub async fn search(
    host: Option<&str>,
    project: Option<&str>,
    question: &str,
    words: Option<&str>,
    limit: u8,
    json: bool,
) -> ExitCode {
    let result = async {
        let (base, token, id) = coordinates(host, project).await?;
        let request = reqwest::Client::new()
            .post(format!(
                "{base}/app/api/projects/{id}/document-index/search"
            ))
            .bearer_auth(token)
            .json(&json!({"question": question, "words": words, "limit": limit}));
        let mut response = call(request, "search the document index").await?;
        if json {
            return Ok(response.to_string());
        }
        let hits = rows(&mut response, "hits")?;
        if hits.is_empty() {
            return Ok("No passage has been embedded yet. Run `navigator project index` to see what is stale.".into());
        }
        Ok(hits.iter().map(passage).collect::<Vec<_>>().join("\n"))
    }
    .await;
    finish("search", result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(number: u32) -> Value {
        json!({
            "asset_id": "01a29f95-202b-7458-bf19-801e82163fcf", "communication_id": null,
            "version": 2, "sha256": "f".repeat(64), "kind": "correspondence",
            "slug": format!("2026.03.{number:02}_synthetic-landlord-letter-with-a-long-name.pdf"),
            "visibility": "internal", "document_date": format!("2026-03-{number:02}"),
            "source_roles": ["opposing_party"], "page_count": 12, "has_text": true,
            "summary": "A synthetic sentence about a lease. ".repeat(8),
            "key_fields": {"parties": ["Synthetic Tenant"], "amounts": ["$1,250.00"]},
            "summarized_at": "2026-03-04T12:00:00Z", "summarizer_version": "extract-v1",
            "stale": false, "refresh_error": null,
        })
    }

    #[test]
    fn ten_documents_fit_in_four_kilobytes_of_json() {
        let output = render((10..20).map(row).collect(), None, false, true);
        assert!(output.len() < 4_096, "{} bytes", output.len());
        let parsed: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(parsed["documents"].as_array().unwrap().len(), 10);
        assert_eq!(parsed["documents"][0]["date"], "2026-03-10");
        assert!(text(&parsed["documents"][0], "summary").starts_with("A synthetic sentence"));
    }

    #[test]
    fn every_query_word_must_appear_and_the_full_read_keeps_the_fields() {
        let rows = vec![row(1), row(2)];
        let all: Value =
            serde_json::from_str(&render(rows.clone(), Some("TENANT 1,250"), true, true)).unwrap();
        assert_eq!(
            all["documents"][1]["key_fields"]["parties"][0],
            "Synthetic Tenant"
        );
        assert_eq!(
            render(rows, Some("tenant absent"), false, false),
            "No documents match."
        );
    }

    #[test]
    fn a_line_names_the_document_and_a_message_is_named_by_its_id() {
        let long = row(1);
        let summary = long["summary"].as_str().unwrap();
        assert!(line(&long, true).contains(summary));
        assert!(!line(&long, false).contains(summary));
        let mut message = row(1);
        message["slug"] = Value::Null;
        message["communication_id"] = json!("m-1");
        message["summary"] = Value::Null;
        message["stale"] = json!(true);
        message["visibility"] = json!("client");
        assert_eq!(
            render(vec![message.clone()], None, false, false),
            "2026-03-01  communication m-1  v2  correspondence (stale)\n    (not read yet)"
        );
        assert_eq!(
            compact(&message),
            json!({"communication_id": "m-1", "version": 2, "kind": "correspondence",
                   "date": "2026-03-01", "pages": 12, "visibility": "client", "stale": true})
        );
        let mut unnamed = row(1);
        unnamed["slug"] = Value::Null;
        assert!(name(&unnamed).starts_with("document 01a29f95"));
        let hit = json!({"slug": "lease.pdf", "version": 1, "page": 2, "excerpt": "The tenant\nmay park"});
        assert_eq!(
            passage(&hit),
            "lease.pdf v1 page 2\n    The tenant may park"
        );
    }

    use crate::projects::test_login::{answer, site};

    const PROJECT: &str = "0192f0a0-0000-7000-8000-000000000001";

    fn route(tail: &str) -> String {
        format!("/app/api/projects/{PROJECT}/document-index{tail}")
    }

    async fn one_project() -> (wiremock::MockServer, crate::projects::test_login::Login) {
        site(json!([{"id": PROJECT, "code": "sample-estate", "name": "Sample"}])).await
    }

    async fn sent(server: &wiremock::MockServer) -> Value {
        let requests = server.received_requests().await.unwrap();
        serde_json::from_slice(&requests.last().unwrap().body).unwrap()
    }

    /// A refresh asks the site for exactly what the flags say; a dry run is
    /// the site's to honor, so it has to arrive.
    #[tokio::test]
    async fn a_refresh_sends_its_flags_and_succeeds_whether_or_not_anything_is_stale() {
        for documents in [json!([]), json!([row(1), row(2)])] {
            let (server, _login) = one_project().await;
            let host = server.uri();
            let body = json!({"documents": documents});
            answer(&server, "POST", &route("/refresh"), 200, body).await;
            for (all, dry_run) in [(true, true), (false, false)] {
                let code = refresh(Some(&host), Some("sample-estate"), all, dry_run).await;
                assert_eq!(code, ExitCode::SUCCESS);
                assert_eq!(sent(&server).await, json!({"all": all, "dry_run": dry_run}));
            }
        }
    }

    /// The question travels in the body, never the address, and each shape of
    /// answer is a success.
    #[tokio::test]
    async fn a_semantic_search_posts_its_question_and_reads_every_answer() {
        let hit = json!({"slug": "lease.pdf", "version": 1, "page": null, "excerpt": "Quiet"});
        for (hits, json) in [
            (json!([]), false),
            (json!([hit]), false),
            (json!([hit]), true),
        ] {
            let (server, _login) = one_project().await;
            let host = server.uri();
            answer(
                &server,
                "POST",
                &route("/search"),
                200,
                json!({"hits": hits}),
            )
            .await;
            let project = Some("sample-estate");
            let code = search(Some(&host), project, "who may park", Some("lease"), 3, json).await;
            assert_eq!(code, ExitCode::SUCCESS);
            assert_eq!(
                sent(&server).await,
                json!({"question": "who may park", "words": "lease", "limit": 3})
            );
            let requests = server.received_requests().await.unwrap();
            assert!(requests.last().unwrap().url.query().is_none());
        }
    }

    /// A refusal, an answer without its rows, or no answer at all fails the command.
    #[tokio::test]
    async fn an_unusable_answer_fails_every_index_command() {
        for (status, body) in [(200, json!({})), (403, json!({"error": "refused"}))] {
            let (server, _login) = one_project().await;
            let host = server.uri();
            for tail in ["/refresh", "/search"] {
                answer(&server, "POST", &route(tail), status, body.clone()).await;
            }
            let project = Some("sample-estate");
            let refreshed = refresh(Some(&host), project, false, true).await;
            let searched = search(Some(&host), project, "park", None, 5, false).await;
            assert_eq!([refreshed, searched], [ExitCode::FAILURE; 2]);
        }
        let nowhere = reqwest::Client::new().get("http://127.0.0.1:1/");
        let refused = call(nowhere, "read the document index").await.unwrap_err();
        assert_eq!(refused.to_string(), "read the document index");
    }
}
