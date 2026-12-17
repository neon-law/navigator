//! Read back an explicitly requested internal Project note by its delivery key.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{outbound_slack_text, MessageResponse, SlackClient, SlackError, MAX_CHANNEL_PAGES};

const EVENT: &str = "navigator_project_note";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoteReceipt {
    pub message_ts: String,
    pub permalink: String,
}

#[derive(Deserialize)]
struct History {
    ok: bool,
    messages: Vec<HistoryMessage>,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    response_metadata: Option<super::ResponseMetadata>,
}

#[derive(Deserialize)]
struct HistoryMessage {
    ts: String,
    text: String,
    metadata: Option<Value>,
}

#[derive(Deserialize)]
struct NoteLinkResponse {
    ok: bool,
    channel: String,
    permalink: String,
}

impl SlackClient {
    pub(super) async fn deliver_note(
        &self,
        channel: &str,
        key: &str,
        note: &str,
    ) -> Result<NoteReceipt, SlackError> {
        self.verify_private_file_channel(channel).await?;
        let text = outbound_slack_text(&plain_text(note), self.from_staging);
        let ts = match self.note_timestamp(channel, key, &text).await? {
            Some(ts) => ts,
            None => self.post_note(channel, key, &text).await?,
        };
        let result = self
            .get(
                "chat.getPermalink",
                &[("channel", channel.to_owned()), ("message_ts", ts.clone())],
            )
            .await?;
        let receipt: NoteLinkResponse =
            serde_json::from_value(result).map_err(|_| SlackError::IncompleteResponse)?;
        if !receipt.ok || receipt.channel != channel || !valid_permalink(&receipt.permalink) {
            return Err(SlackError::IncompleteResponse);
        }
        Ok(NoteReceipt {
            message_ts: ts,
            permalink: receipt.permalink,
        })
    }

    async fn note_timestamp(
        &self,
        channel: &str,
        key: &str,
        text: &str,
    ) -> Result<Option<String>, SlackError> {
        let metadata = note_metadata(key);
        let mut cursor = String::new();
        for _ in 0..MAX_CHANNEL_PAGES {
            let mut query = vec![
                ("channel", channel.to_owned()),
                ("include_all_metadata", "true".into()),
            ];
            if !cursor.is_empty() {
                query.push(("cursor", cursor));
            }
            let result = self.get("conversations.history", &query).await?;
            let history: History =
                serde_json::from_value(result).map_err(|_| SlackError::IncompleteResponse)?;
            if !history.ok {
                return Err(SlackError::Api);
            }
            if let Some(row) = history
                .messages
                .into_iter()
                .find(|row| row.metadata.as_ref() == Some(&metadata))
            {
                return if row.text == text && !row.ts.is_empty() {
                    Ok(Some(row.ts))
                } else {
                    Err(SlackError::NoteKeyConflict)
                };
            }
            match history.response_metadata.and_then(|meta| meta.next_cursor) {
                Some(next) if !next.is_empty() => cursor = next,
                _ if !history.has_more => return Ok(None),
                _ => return Err(SlackError::IncompleteResponse),
            }
        }
        Err(SlackError::IncompleteResponse)
    }

    async fn post_note(&self, channel: &str, key: &str, text: &str) -> Result<String, SlackError> {
        let result = self
            .post(
                "chat.postMessage",
                json!({
                    "channel": channel, "text": text, "metadata": note_metadata(key),
                    "mrkdwn": false, "link_names": false, "parse": "none",
                    "unfurl_links": false, "unfurl_media": false,
                }),
            )
            .await?;
        let response: MessageResponse =
            serde_json::from_value(result).map_err(|_| SlackError::IncompleteResponse)?;
        if !response.ok {
            return Err(SlackError::Api);
        }
        response
            .ts
            .filter(|ts| !ts.is_empty())
            .ok_or(SlackError::IncompleteResponse)
    }
}

fn plain_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn note_metadata(key: &str) -> Value {
    json!({"event_type": EVENT, "event_payload": {"key": key}})
}

fn valid_permalink(raw: &str) -> bool {
    reqwest::Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url
                .host_str()
                .is_some_and(|host| host == "slack.com" || host.ends_with(".slack.com"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slack::SlackService;
    use wiremock::matchers::{body_partial_json, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn a_private_note_reuses_verified_slack_readback() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/conversations.info"))
            .and(query_param("channel", "C1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true, "channel": {"id":"C1", "name":"example", "is_private": true}
            })))
            .expect(2)
            .mount(&server)
            .await;
        let mut responses = [json!({"ok":true,"messages":[]}), json!({
            "ok":true,"messages":[{"ts":"42.000001","text":"&lt;@everyone&gt;","metadata":note_metadata("key")}]
        })]
        .into_iter();
        for _ in 0..2 {
            Mock::given(method("GET"))
                .and(path("/conversations.history"))
                .and(query_param("include_all_metadata", "true"))
                .respond_with(ResponseTemplate::new(200).set_body_json(responses.next().unwrap()))
                .up_to_n_times(1)
                .expect(1)
                .mount(&server)
                .await;
        }
        Mock::given(method("POST"))
            .and(path("/chat.postMessage"))
            .and(body_partial_json(json!({
                "channel":"C1", "text":"&lt;@everyone&gt;", "mrkdwn":false, "metadata":note_metadata("key")
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok":true,"ts":"42.000001"})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/chat.getPermalink"))
            .and(query_param("channel", "C1"))
            .and(query_param("message_ts", "42.000001"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok":true,"channel":"C1","permalink":"https://example.slack.com/archives/C1/p42000001"
            })))
            .expect(2)
            .mount(&server)
            .await;

        let client = SlackClient::with_base_url("test-token", server.uri());
        let receipt = client
            .post_private_note("C1", "key", "<@everyone>")
            .await
            .unwrap();
        assert_eq!(
            client
                .post_private_note("C1", "key", "<@everyone>")
                .await
                .unwrap(),
            receipt
        );
    }
}
