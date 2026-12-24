//! Loopback Slack Web API fixture for disposable development processes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

pub const TOKEN: &str = "ci-harness";
pub const CHANNEL: &str = "CSIMULATED";

#[derive(Default)]
struct Channel {
    name: String,
    archived: bool,
    members: BTreeSet<String>,
}

#[derive(Default)]
struct SimulatedSlack {
    channels: BTreeMap<String, Channel>,
    messages: Vec<Value>,
    next_channel: usize,
    next_message: usize,
}

type Simulator = Arc<Mutex<SimulatedSlack>>;

/// Synthetic Slack API with readback under `/_fixture/messages`.
pub fn router() -> Router {
    let mut simulator = SimulatedSlack::default();
    simulator.channels.insert(
        CHANNEL.into(),
        Channel {
            name: "navigator-synthetic".into(),
            ..Channel::default()
        },
    );
    Router::new()
        .route("/api/{method}", get(query_api).post(json_api))
        .route("/webhook", post(webhook))
        .route("/_fixture/messages", get(messages))
        .with_state(Arc::new(Mutex::new(simulator)))
}

fn permitted(headers: &HeaderMap) -> bool {
    headers
        .get("authorization")
        .is_some_and(|value| value.as_bytes() == b"Bearer ci-harness")
}

async fn query_api(
    State(simulator): State<Simulator>,
    Path(method): Path<String>,
    Query(input): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
) -> Json<Value> {
    run_api(&simulator, &method, &json!(input), &headers)
}

async fn json_api(
    State(simulator): State<Simulator>,
    Path(method): Path<String>,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> Json<Value> {
    run_api(&simulator, &method, &input, &headers)
}

fn run_api(simulator: &Simulator, method: &str, input: &Value, headers: &HeaderMap) -> Json<Value> {
    if !permitted(headers) {
        return Json(refuse("invalid_auth"));
    }
    let mut state = simulator.lock().expect("Slack simulator mutex poisoned");
    Json(state.handle(method, input))
}

async fn webhook(State(simulator): State<Simulator>, Json(input): Json<Value>) -> &'static str {
    let mut state = simulator.lock().expect("Slack simulator mutex poisoned");
    state.append(CHANNEL, &input);
    "ok"
}

async fn messages(State(simulator): State<Simulator>, headers: HeaderMap) -> Json<Value> {
    if !permitted(&headers) {
        return Json(refuse("invalid_auth"));
    }
    let state = simulator.lock().expect("Slack simulator mutex poisoned");
    Json(json!({"ok":true,"messages":state.messages}))
}

impl SimulatedSlack {
    fn handle(&mut self, method: &str, input: &Value) -> Value {
        let id = string(input, "channel");
        match method {
            "auth.test" => json!({"ok":true, "user_id":"USIMULATOR", "team_id":"TSIMULATOR"}),
            "conversations.list" => json!({"ok":true,"channels":self.channels.iter()
                .filter(|(_, channel)| !channel.archived || string(input, "exclude_archived") != "true")
                .map(|(id, channel)| channel_json(id, channel))
                .collect::<Vec<_>>(), "response_metadata":{"next_cursor":""}}),
            "conversations.create" => self.create_channel(string(input, "name")),
            "conversations.history" => self.history(id),
            "chat.postMessage" => self.post(id, input),
            "chat.update" => self.update(id, input),
            "chat.getPermalink" => self.permalink(id, string(input, "message_ts")),
            "users.lookupByEmail" => {
                let email = string(input, "email");
                let key = model::documents::sha256_hex(email.as_bytes());
                json!({"ok":true,"user":{"id":format!("U{}", &key[..20])}})
            }
            "conversations.canvases.create" | "canvases.create" => {
                json!({"ok":true,"canvas_id":"FTESTCANVAS"})
            }
            "canvases.edit" => json!({"ok":true}),
            action => self.channel_action(action, id, input),
        }
    }

    fn create_channel(&mut self, name: &str) -> Value {
        if name.is_empty() || self.channels.values().any(|channel| channel.name == name) {
            return refuse("name_taken");
        }
        self.next_channel += 1;
        let id = format!("CSIM{}", self.next_channel);
        let channel = Channel {
            name: name.to_owned(),
            ..Channel::default()
        };
        let result = channel_json(&id, &channel);
        self.channels.insert(id, channel);
        json!({"ok":true,"channel":result})
    }

    fn history(&self, id: &str) -> Value {
        if !self.channels.contains_key(id) {
            return refuse("channel_not_found");
        }
        let messages: Vec<_> = self
            .messages
            .iter()
            .rev()
            .filter(|message| string(message, "channel") == id)
            .collect();
        json!({"ok":true,"messages":messages,"has_more":false,"response_metadata":{"next_cursor":""}})
    }

    fn post(&mut self, id: &str, input: &Value) -> Value {
        match self.channels.get(id) {
            None => return refuse("channel_not_found"),
            Some(channel) if channel.archived => return refuse("is_archived"),
            Some(_) => {}
        }
        let ts = self.append(id, input);
        json!({"ok":true,"channel":id,"ts":ts})
    }

    fn append(&mut self, channel: &str, input: &Value) -> String {
        self.next_message += 1;
        let ts = format!("1760000000.{:06}", self.next_message);
        self.messages.push(json!({
            "channel":channel, "ts":ts, "text":string(input,"text"),
            "metadata":input["metadata"], "blocks":input["blocks"]
        }));
        ts
    }

    fn update(&mut self, id: &str, input: &Value) -> Value {
        let ts = string(input, "ts");
        let Some(message) = self
            .messages
            .iter_mut()
            .find(|message| string(message, "channel") == id && string(message, "ts") == ts)
        else {
            return refuse("message_not_found");
        };
        message["text"] = input["text"].clone();
        json!({"ok":true,"channel":id,"ts":ts})
    }

    fn permalink(&self, id: &str, ts: &str) -> Value {
        if self
            .messages
            .iter()
            .any(|message| string(message, "channel") == id && string(message, "ts") == ts)
        {
            json!({"ok":true,"channel":id,"permalink":format!("https://fixture.slack.com/archives/{id}/p{}",ts.replace('.',""))})
        } else {
            refuse("message_not_found")
        }
    }

    fn channel_action(&mut self, method: &str, id: &str, input: &Value) -> Value {
        let Some(channel) = self.channels.get_mut(id) else {
            return refuse("channel_not_found");
        };
        match method {
            "conversations.info" => json!({"ok":true,"channel":channel_json(id,channel)}),
            "conversations.members" => {
                json!({"ok":true,"members":channel.members,"response_metadata":{"next_cursor":""}})
            }
            "conversations.invite" => {
                channel.members.extend(
                    string(input, "users")
                        .split(',')
                        .filter(|user| !user.is_empty())
                        .map(str::to_owned),
                );
                json!({"ok":true,"channel":channel_json(id,channel)})
            }
            "conversations.kick" => {
                channel.members.remove(string(input, "user"));
                json!({"ok":true})
            }
            "conversations.archive" if channel.archived => refuse("already_archived"),
            "conversations.unarchive" if !channel.archived => refuse("not_archived"),
            "conversations.archive" | "conversations.unarchive" => {
                channel.archived = method == "conversations.archive";
                json!({"ok":true})
            }
            "conversations.rename" => {
                string(input, "name").clone_into(&mut channel.name);
                json!({"ok":true,"channel":channel_json(id,channel)})
            }
            "conversations.setPurpose" | "conversations.setTopic" => json!({"ok":true}),
            _ => refuse("unknown_method"),
        }
    }
}

fn string<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn refuse(error: &str) -> Value {
    json!({"ok":false,"error":error})
}

fn channel_json(id: &str, channel: &Channel) -> Value {
    json!({
        "id":id, "name":channel.name, "is_private":true, "is_archived":channel.archived,
        "is_member":true, "creator":"USIMULATOR"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slack::{SlackClient, SlackService};

    async fn serve_fixture() -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router()).await.unwrap() });
        (base, server)
    }

    #[tokio::test]
    async fn the_http_fixture_preserves_the_receipt_across_clients() {
        let (base, server) = serve_fixture().await;
        let first = SlackClient::with_base_url(TOKEN, format!("{base}/api"));
        let receipt = first
            .post_private_note(CHANNEL, "note-key", "Synthetic note")
            .await
            .unwrap();
        let restarted = SlackClient::with_base_url(TOKEN, format!("{base}/api"));
        assert_eq!(
            restarted
                .post_private_note(CHANNEL, "note-key", "Synthetic note")
                .await
                .unwrap(),
            receipt
        );
        let readback: Value = reqwest::Client::new()
            .get(format!("{base}/_fixture/messages"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(readback["messages"].as_array().unwrap().len(), 1);
        server.abort();
    }
    /// A link exists only for a message the channel holds.
    #[tokio::test]
    async fn an_absent_message_has_no_permalink() {
        let (base, server) = serve_fixture().await;
        let answer: Value = reqwest::Client::new()
            .get(format!("{base}/api/chat.getPermalink"))
            .bearer_auth(TOKEN)
            .query(&[("channel", CHANNEL), ("message_ts", "0.000000")])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(answer["error"], "message_not_found");
        server.abort();
    }

    #[tokio::test]
    async fn named_private_channels_keep_their_message_history_across_archive_and_rename() {
        let (base, server) = serve_fixture().await;
        let slack = SlackClient::with_base_url(TOKEN, format!("{base}/api"));
        let created = slack
            .create_private_channel("navigator-synthetic-case")
            .await
            .unwrap();
        assert!(created.is_private);
        assert!(matches!(
            slack.create_private_channel(&created.name).await,
            Err(crate::slack::SlackError::NameTaken)
        ));
        assert_eq!(
            slack
                .find_private_channel(&created.name)
                .await
                .unwrap()
                .unwrap()
                .id,
            created.id
        );
        let ts = slack
            .post_message_ts(&created.id, "Synthetic draft")
            .await
            .unwrap();
        assert!(slack
            .update_message(&created.id, &ts, "Synthetic reviewed")
            .await
            .unwrap());
        assert!(!slack
            .update_message(&created.id, "0.000000", "Synthetic missing")
            .await
            .unwrap());

        assert!(slack.archive_channel(&created.id).await.unwrap());
        assert!(!slack.archive_channel(&created.id).await.unwrap());
        assert!(slack
            .find_private_channel(&created.name)
            .await
            .unwrap()
            .is_none());
        assert!(slack
            .post_message(&created.id, "Synthetic archived write")
            .await
            .is_err());
        assert!(
            slack
                .get_channel(&created.id)
                .await
                .unwrap()
                .unwrap()
                .is_archived
        );
        assert!(slack.unarchive_channel(&created.id).await.unwrap());
        assert!(!slack.unarchive_channel(&created.id).await.unwrap());
        let renamed = slack
            .rename_channel(&created.id, "navigator-synthetic-renamed")
            .await
            .unwrap();
        assert_eq!(renamed.id, created.id);

        let client = reqwest::Client::new();
        let unauthorized: Value = client
            .get(format!("{base}/_fixture/messages"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(unauthorized["error"], "invalid_auth");
        let readback: Value = client
            .get(format!("{base}/api/conversations.history"))
            .bearer_auth(TOKEN)
            .query(&[("channel", &created.id)])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let messages = readback["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["ts"], ts);
        assert_eq!(messages[0]["text"], "Synthetic reviewed");
        server.abort();
    }

    #[tokio::test]
    async fn membership_lookups_and_refusals_answer_like_the_web_api() {
        let simulator: Simulator = Arc::new(Mutex::new(SimulatedSlack::default()));
        let mut authorized = HeaderMap::new();
        authorized.insert("authorization", "Bearer ci-harness".parse().unwrap());
        let call = |method: &str, input: Value| run_api(&simulator, method, &input, &authorized).0;
        assert_eq!(
            run_api(&simulator, "auth.test", &json!({}), &HeaderMap::new()).0,
            refuse("invalid_auth")
        );
        let created = call("conversations.create", json!({"name": "navigator-members"}));
        let id = created["channel"]["id"].as_str().unwrap().to_owned();
        let user = call(
            "users.lookupByEmail",
            json!({"email": "someone@example.com"}),
        );
        let user_id = user["user"]["id"].as_str().unwrap().to_owned();
        assert!(user_id.starts_with('U') && user_id.len() == 21);
        assert_eq!(
            call(
                "users.lookupByEmail",
                json!({"email": "someone@example.com"})
            ),
            user,
            "the same address always resolves to the same member"
        );
        assert_eq!(
            call("canvases.create", json!({}))["canvas_id"],
            "FTESTCANVAS"
        );
        call(
            "conversations.invite",
            json!({"channel": id, "users": format!("{user_id},,UOTHER")}),
        );
        assert_eq!(
            call("conversations.members", json!({"channel": id}))["members"],
            json!(BTreeSet::from(["UOTHER".to_owned(), user_id.clone()]))
        );
        call(
            "conversations.kick",
            json!({"channel": id, "user": "UOTHER"}),
        );
        assert_eq!(
            call("conversations.members", json!({"channel": id}))["members"],
            json!([user_id])
        );
        assert_eq!(
            call("conversations.setTopic", json!({"channel": id})),
            json!({"ok": true})
        );
        assert_eq!(
            call("conversations.bogus", json!({"channel": id})),
            refuse("unknown_method")
        );
        for method in [
            "conversations.history",
            "chat.postMessage",
            "conversations.info",
        ] {
            assert_eq!(
                call(method, json!({"channel": "CABSENT"})),
                refuse("channel_not_found"),
                "{method}"
            );
        }
        assert_eq!(
            call(
                "chat.update",
                json!({"channel": id, "ts": "1.0", "text": "x"})
            ),
            refuse("message_not_found")
        );

        assert_eq!(
            webhook(State(Arc::clone(&simulator)), Json(json!({"text": "hook"}))).await,
            "ok"
        );
        let readback = messages(State(Arc::clone(&simulator)), authorized.clone())
            .await
            .0;
        assert_eq!(readback["messages"][0]["channel"], CHANNEL);
        assert_eq!(readback["messages"][0]["text"], "hook");
        assert_eq!(
            messages(State(simulator), HeaderMap::new()).await.0,
            refuse("invalid_auth")
        );
    }
}
