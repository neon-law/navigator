//! Submit a batch of independently replayable proposals and revise a returned proposal.
use std::{path::PathBuf, process::ExitCode};

use anyhow::{ensure, Context, Result};
use clap::Subcommand;
use serde_json::{json, Value};
use uuid::Uuid;

use super::deadline;

#[derive(Subcommand)]
pub enum Action {
    /// Show the current Project review queue.
    List,
    /// Queue one submission or an array. Each submission has a stable request ID and a draft.
    Queue {
        #[arg(long)]
        file: PathBuf,
        /// Display trial preparation suggestions without queuing the proposal.
        #[arg(long)]
        preview: bool,
    },
    /// Replace the draft at the given revision. Use the browser to confirm a court date.
    Correct {
        id: Uuid,
        #[arg(long)]
        revision: i64,
        #[arg(long)]
        file: PathBuf,
    },
}

pub async fn run(host: Option<&str>, project: Option<&str>, action: Action) -> ExitCode {
    deadline::finish(execute(host, project, action).await)
}

fn read(file: PathBuf) -> Result<Value> {
    let data = std::fs::read(file).context("reading the court-date JSON file")?;
    serde_json::from_slice(&data).context("invalid court-date JSON file")
}

fn suggest_trial_prep(submission: &mut Value) -> Result<()> {
    use model::project_deadlines::{Category, Hearing};
    if !submission["target_deadline_id"].is_null() {
        return Ok(());
    }
    let draft = &mut submission["draft"];
    if draft["category"] == "trial_day" && draft["hearing"]["prep"].is_null() {
        let hearing: Hearing = serde_json::from_value(draft["hearing"].clone())?;
        let start = draft["due_at"]
            .as_str()
            .context("set the first trial start in due_at")?
            .parse()?;
        hearing
            .validate_appearance(Some(Category::TrialDay), start)
            .map_err(anyhow::Error::msg)?;
        draft["hearing"]["prep"] = json!(hearing.preparation(start));
    }
    Ok(())
}

/// Queue `submissions` on the Project's court-date review queue. Each needs a
/// stable UUID `request_id`, so queuing it again recovers the same proposal.
pub(super) async fn queue(
    host: Option<&str>,
    project: Option<&str>,
    submissions: Vec<Value>,
) -> Result<Value> {
    let (base, token, project_id) = deadline::coordinates(host, project).await?;
    let url = format!("{base}/app/api/projects/{project_id}/court-date-proposals");
    queue_at(&reqwest::Client::new(), &url, &token, submissions).await
}

async fn queue_at(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    submissions: Vec<Value>,
) -> Result<Value> {
    ensure!(!submissions.is_empty(), "supply at least one proposal");
    let mut ids = std::collections::HashSet::new();
    for row in &submissions {
        let id = row["request_id"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .context("each submission needs a stable UUID request_id")?;
        ensure!(ids.insert(id), "request_id appears twice in the batch");
        ensure!(row["draft"].is_object(), "each submission needs a draft");
    }
    let mut rows = Vec::with_capacity(submissions.len());
    for row in submissions {
        rows.push(
            deadline::call(
                client.post(url).bearer_auth(token).json(&row),
                "queue proposal",
            )
            .await?,
        );
    }
    Ok(json!({"proposals":rows}))
}

async fn execute(host: Option<&str>, project: Option<&str>, action: Action) -> Result<Value> {
    if let Action::Queue {
        file,
        preview: true,
    } = action
    {
        let mut input = read(file)?;
        if let Some(rows) = input.as_array_mut() {
            for row in rows {
                suggest_trial_prep(row)?;
            }
        } else {
            suggest_trial_prep(&mut input)?;
        }
        return Ok(input);
    }
    let (base, token, project_id) = deadline::coordinates(host, project).await?;
    let url = format!("{base}/app/api/projects/{project_id}/court-date-proposals");
    let client = reqwest::Client::new();
    match action {
        Action::List => {
            deadline::call(client.get(&url).bearer_auth(&token), "list proposals").await
        }
        Action::Queue { file, .. } => {
            let submissions = match read(file)? {
                Value::Array(rows) => rows,
                row => vec![row],
            };
            queue_at(&client, &url, &token, submissions).await
        }
        Action::Correct { id, revision, file } => {
            let draft = read(file)?;
            deadline::call(
                client
                    .patch(format!("{url}/{id}"))
                    .bearer_auth(&token)
                    .json(&json!({"revision":revision,"draft":draft})),
                "revise proposal",
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::ExitCode;

    use super::*;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const PROJECT: &str = "sample-matter";

    #[allow(clippy::needless_pass_by_value)]
    fn trial(due_at: Value, hearing: Value) -> Value {
        json!({"draft": {"category": "trial_day", "due_at": due_at, "hearing": hearing}})
    }

    fn appearance() -> Value {
        json!({
            "duration_minutes": 60,
            "location": "Dept. 1",
            "appearance": {"kind": "trial_day"}
        })
    }

    fn write(value: &Value) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proposals.json");
        std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        (dir, path)
    }

    async fn site() -> (MockServer, Uuid, crate::projects::test_login::Login) {
        let server = MockServer::start().await;
        let id = Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        let login = crate::projects::test_login::signed_in(&server.uri()).await;
        (server, id, login)
    }

    #[test]
    fn read_rejects_a_missing_or_invalid_court_date_file() {
        let missing = read(PathBuf::from("/tmp/navigator-no-such-court-date.json")).unwrap_err();
        assert!(
            format!("{missing:#}").contains("reading the court-date JSON file"),
            "{missing:#}"
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proposals.json");
        std::fs::write(&path, "{").unwrap();
        let invalid = read(path).unwrap_err();
        assert!(
            format!("{invalid:#}").contains("invalid court-date JSON file"),
            "{invalid:#}"
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn preview_fills_trial_preparation_and_leaves_other_rows_alone() {
        let kept = json!({"target_deadline_id": "already-set", "draft": {"category": "trial_day"}});
        let internal = json!({
            "draft": {"category": "internal", "due_at": "2026-06-01T15:00:00+00:00"}
        });
        let prepared = trial(json!("2026-06-01T15:00:00+00:00"), appearance());
        let (_dir, path) = write(&json!([kept, internal, prepared]));
        let preview = execute(
            None,
            None,
            Action::Queue {
                file: path,
                preview: true,
            },
        )
        .await
        .unwrap();
        assert!(preview[0]["draft"]["hearing"]["prep"].is_null());
        assert!(preview[1]["draft"]["hearing"].is_null());
        let titles: Vec<_> = preview[2]["draft"]["hearing"]["prep"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["title"].as_str().unwrap())
            .collect();
        assert_eq!(
            titles,
            [
                "Review pretrial requirements",
                "Prepare exhibit and witness lists",
                "Review motions in limine and disclosures",
            ]
        );

        let skipped = trial(json!(null), json!({"prep": []}));
        let (_dir, path) = write(&skipped);
        assert_eq!(
            execute(
                None,
                None,
                Action::Queue {
                    file: path,
                    preview: true
                }
            )
            .await
            .unwrap(),
            skipped
        );

        let (_dir, path) = write(&trial(Value::Null, appearance()));
        let missing_start = execute(
            None,
            None,
            Action::Queue {
                file: path,
                preview: true,
            },
        )
        .await
        .unwrap_err();
        assert!(
            missing_start
                .to_string()
                .contains("set the first trial start in due_at"),
            "{missing_start:#}"
        );

        let (_dir, path) = write(&trial(json!("tomorrow"), appearance()));
        assert!(execute(
            None,
            None,
            Action::Queue {
                file: path,
                preview: true
            }
        )
        .await
        .is_err());

        let (_dir, path) = write(&trial(
            json!("2026-06-01T15:00:00+00:00"),
            json!({"duration_minutes": 60, "location": "Dept. 1"}),
        ));
        let mismatch = execute(
            None,
            None,
            Action::Queue {
                file: path,
                preview: true,
            },
        )
        .await
        .unwrap_err();
        assert!(
            mismatch
                .to_string()
                .contains("trial and deposition details must match the deadline category"),
            "{mismatch:#}"
        );

        let code = run(
            None,
            None,
            Action::Queue {
                file: PathBuf::from("/tmp/navigator-no-such-court-date.json"),
                preview: true,
            },
        )
        .await;
        assert_eq!(code, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn queue_list_and_correct_fail_closed_without_a_project() {
        let missing = PathBuf::from("missing.json");
        for action in [
            Action::List,
            Action::Queue {
                file: missing.clone(),
                preview: false,
            },
            Action::Correct {
                id: Uuid::nil(),
                revision: 1,
                file: missing,
            },
        ] {
            let error = execute(None, None, action).await.unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("pass --project or run from a Project checkout"),
                "{error:#}"
            );
        }
        assert_eq!(run(None, None, Action::List).await, ExitCode::FAILURE);
    }

    async fn queue(host: &str, value: &Value) -> Result<Value> {
        let (_dir, path) = write(value);
        execute(
            Some(host),
            Some(PROJECT),
            Action::Queue {
                file: path,
                preview: false,
            },
        )
        .await
    }

    #[tokio::test]
    async fn queued_proposals_name_the_batch_problem_before_they_are_sent() {
        let (server, _id, _login) = site().await;
        let host = server.uri();

        let empty = queue(&host, &json!([])).await.unwrap_err();
        assert!(
            empty.to_string().contains("supply at least one proposal"),
            "{empty:#}"
        );
        let request_id = Uuid::now_v7();
        let duplicate = queue(
            &host,
            &json!([
                {"request_id": request_id, "draft": {}},
                {"request_id": request_id, "draft": {}}
            ]),
        )
        .await
        .unwrap_err();
        assert!(
            duplicate
                .to_string()
                .contains("request_id appears twice in the batch"),
            "{duplicate:#}"
        );
        let undrafted = queue(&host, &json!([{"request_id": request_id}]))
            .await
            .unwrap_err();
        assert!(
            undrafted
                .to_string()
                .contains("each submission needs a draft"),
            "{undrafted:#}"
        );
        let unstable = queue(&host, &json!([{"request_id": "nope", "draft": {}}]))
            .await
            .unwrap_err();
        assert!(
            unstable
                .to_string()
                .contains("each submission needs a stable UUID request_id"),
            "{unstable:#}"
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proposals.json");
        std::fs::write(&path, "{").unwrap();
        let invalid = execute(
            Some(&host),
            Some(PROJECT),
            Action::Queue {
                file: path,
                preview: false,
            },
        )
        .await
        .unwrap_err();
        assert!(
            format!("{invalid:#}").contains("invalid court-date JSON file"),
            "{invalid:#}"
        );
    }

    #[tokio::test]
    async fn a_batch_is_posted_and_a_bad_list_stays_closed() {
        let (server, id, _login) = site().await;
        let host = server.uri();
        let proposals = format!("/app/api/projects/{id}/court-date-proposals");
        let request_id = Uuid::now_v7();
        let one = json!({"request_id": request_id, "draft": {"category": "internal"}});
        let other = Uuid::now_v7();
        let two = json!({"request_id": other, "draft": {"category": "hearing"}});
        Mock::given(method("POST"))
            .and(path(proposals.clone()))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({"queued": true})))
            .expect(3)
            .mount(&server)
            .await;
        let queued = queue(&host, &one).await.unwrap();
        assert_eq!(queued, json!({"proposals": [{"queued": true}]}));
        let batch = queue(&host, &json!([one, two])).await.unwrap();
        assert_eq!(
            batch,
            json!({"proposals": [{"queued": true}, {"queued": true}]})
        );

        Mock::given(method("GET"))
            .and(path(proposals.clone()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"status": "pending"}])))
            .mount(&server)
            .await;
        let listed = execute(Some(&host), Some(PROJECT), Action::List)
            .await
            .unwrap();
        assert_eq!(listed, json!([{"status": "pending"}]));
    }

    #[tokio::test]
    async fn a_refused_list_and_a_correction_name_what_the_site_did() {
        let (server, id, _login) = site().await;
        let host = server.uri();
        let proposals = format!("/app/api/projects/{id}/court-date-proposals");
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(proposals.clone()))
            .respond_with(ResponseTemplate::new(409).set_body_string("closed"))
            .mount(&server)
            .await;
        let refused = execute(Some(&host), Some(PROJECT), Action::List)
            .await
            .unwrap_err();
        let message = format!("{refused:#}");
        assert!(
            message.contains("deadline list proposals refused: 409"),
            "{message}"
        );
        assert!(message.contains("closed"), "{message}");

        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(proposals.clone()))
            .respond_with(ResponseTemplate::new(200).set_body_string("not-json"))
            .mount(&server)
            .await;
        let unparsed = execute(Some(&host), Some(PROJECT), Action::List)
            .await
            .unwrap_err();
        assert!(
            format!("{unparsed:#}").contains("parse deadline response"),
            "{unparsed:#}"
        );

        let proposal = Uuid::now_v7();
        let draft = json!({"category": "hearing", "due_at": "2026-07-01T15:00:00+00:00"});
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("{proposals}/{proposal}")))
            .and(body_json(json!({"revision": 7, "draft": draft})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"revision": 8})))
            .expect(1)
            .mount(&server)
            .await;
        let (_dir, path) = write(&draft);
        let corrected = execute(
            Some(&host),
            Some(PROJECT),
            Action::Correct {
                id: proposal,
                revision: 7,
                file: path,
            },
        )
        .await
        .unwrap();
        assert_eq!(corrected, json!({"revision": 8}));
        assert_eq!(
            run(Some(&host), Some(PROJECT), Action::List).await,
            ExitCode::FAILURE
        );
    }
}
