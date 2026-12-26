use super::*;
use axum::body::to_bytes;
use axum::http::header::LOCATION;

#[test]
fn the_review_form_names_its_messages_and_attachment_kinds() {
    let conversation = Uuid::from_u128(1);
    let message = Uuid::from_u128(2);
    let mut form = HashMap::from([
        ("project_id".to_owned(), Uuid::from_u128(3).to_string()),
        ("review_revision".to_owned(), "r1".to_owned()),
        ("messages".to_owned(), message.to_string()),
        (format!("kind:{message}:0"), "exhibit".to_owned()),
        ("kind:other".to_owned(), "exhibit".to_owned()),
    ]);
    let approval = approval_from_form(conversation, &form).unwrap();
    assert_eq!(approval.messages, [message]);
    assert_eq!(
        approval.kinds,
        [AttachmentKind {
            message_id: message,
            position: 0,
            kind: "exhibit".into(),
        }]
    );
    form.insert("messages".into(), "not-an-id".into());
    assert!(approval_from_form(conversation, &form).is_none());
}

#[tokio::test]
async fn a_visitor_or_a_malformed_form_files_nothing() {
    let post = |session| {
        file_post(
            State(ApplicationStore::uninitialized()),
            session,
            Path(Uuid::from_u128(1)),
            Form(HashMap::new()),
        )
    };
    assert_eq!(post(None).await.status(), StatusCode::NOT_FOUND);
    let mut session = SessionData::fresh("synthetic@example.test", store::persons::Role::Lawyer);
    session.person_id = Some(Uuid::from_u128(2));
    let malformed = post(Some(Extension(session))).await;
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
}

#[test]
fn refusals_hide_the_thread_and_explain_a_changed_list() {
    assert!(matches!(
        refused(InboxError::Denied),
        Err(ApiError::NotFound)
    ));
    assert!(matches!(
        refused(InboxError::Db("down".into())),
        Err(ApiError::Db(_))
    ));
    let changed = refused(InboxError::Invalid("changed".into())).unwrap();
    assert_eq!(changed.status(), StatusCode::BAD_REQUEST);
}

/// The worker is unreachable, then accepts: the first confirmation reports
/// itself and files nothing, and the same list files on the next one.
#[tokio::test]
#[allow(clippy::too_many_lines)] // One thread and worker serve both doors.
async fn a_confirmed_thread_reaches_the_filing_worker_through_either_door() {
    store::test_support::with_native_application_fixture(|db, pg| async move {
        let fixture = crate::gmail_inbox_archive::tests::archive_fixture(db).await;
        let db = &fixture.state.application_store;
        let conversation = fixture.target.conversation.id;
        let mut session = SessionData::fresh("owner@example.test", store::persons::Role::Owner);
        session.person_id = Some(fixture.owner);
        let review = thread::review(db, fixture.owner, conversation, fixture.project)
            .await
            .unwrap();
        let project = store::projects::find_by_id(db, fixture.project)
            .await
            .unwrap()
            .unwrap();
        let form = |revision: &str| {
            HashMap::from([
                ("project_id".to_owned(), fixture.project.to_string()),
                ("review_revision".to_owned(), revision.to_owned()),
                (
                    "messages".to_owned(),
                    fixture.target.messages[0].id.to_string(),
                ),
            ])
        };
        let post = |form| {
            file_post(
                State(db.clone()),
                Some(Extension(session.clone())),
                Path(conversation),
                Form(form),
            )
        };
        let location =
            |response: &Response| response.headers()[LOCATION].to_str().unwrap().to_owned();
        let changed = post(form("stale")).await;
        assert!(location(&changed).contains("error=The+thread+changed"));

        std::env::set_var(
            workflows::trigger::DBOS_INGRESS_URL_ENV,
            "http://127.0.0.1:1",
        );
        std::env::set_var(workflows::trigger::DBOS_INGRESS_TOKEN_ENV, "synthetic");
        let offline = post(form(&review.revision)).await;
        assert!(location(&offline).contains("error=The+filing+workflow+is+unavailable"));

        let worker = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::path(
            "/internal/dbos/approved-inbox-filing",
        ))
        .respond_with(wiremock::ResponseTemplate::new(202))
        .expect(2)
        .mount(&worker)
        .await;
        std::env::set_var(workflows::trigger::DBOS_INGRESS_URL_ENV, worker.uri());
        let queued = post(form(&review.revision)).await;
        assert_eq!(
            location(&queued),
            format!(
                "/app/inbox/{conversation}?file_to={}&filing_queued=true",
                fixture.project
            )
        );

        let api = crate::expense_forms::tests::api_state(db.clone()).await;
        let call = |project: &str, approval| {
            file_thread(
                State(api.clone()),
                LawyerSession(session.clone()),
                Json(FileThreadRequest {
                    conversation,
                    project: project.into(),
                    approval,
                }),
            )
        };
        let list = |revision: &str| ReviewedList {
            review_revision: revision.into(),
            messages: vec![fixture.target.messages[0].id],
            kinds: Vec::new(),
        };
        let filed = call(&project.code, Some(list(&review.revision)))
            .await
            .unwrap();
        let body = to_bytes(filed.into_body(), usize::MAX).await.unwrap();
        let listed: thread::ThreadReview = serde_json::from_slice(&body).unwrap();
        assert_eq!(listed, review);
        let stale = call(&project.code, Some(list("stale"))).await.unwrap();
        assert_eq!(stale.status(), StatusCode::BAD_REQUEST);
        assert!(matches!(
            call("no-such-matter", None).await,
            Err(ApiError::NotFound)
        ));

        let mut outsider = session.clone();
        outsider.person_id = Some(Uuid::now_v7());
        let denied = file_post(
            State(db.clone()),
            Some(Extension(outsider)),
            Path(conversation),
            Form(form(&review.revision)),
        )
        .await;
        assert_eq!(denied.status(), StatusCode::NOT_FOUND);

        store::test_support::hide_table(&pg, "project").await;
        let unavailable = post(form(&review.revision)).await;
        assert!(location(&unavailable).contains("error=The+thread+could+not+be+filed."));
        assert!(matches!(
            call(&project.code, None).await,
            Err(ApiError::Db(_))
        ));
        store::test_support::restore_table(&pg, "project").await;
        let denied = LawyerSession({
            let mut outsider = session.clone();
            outsider.person_id = Some(Uuid::now_v7());
            outsider
        });
        let unseen = file_thread(
            State(api.clone()),
            denied,
            Json(FileThreadRequest {
                conversation,
                project: project.code.clone(),
                approval: None,
            }),
        )
        .await;
        assert!(matches!(unseen, Err(ApiError::NotFound)));
    })
    .await;
}
