use super::*;

#[tokio::test]
async fn transition_form_accepts_the_rendered_forward_action_fields() {
    use axum::extract::FromRequest;
    for state in ["in_progress", "done"] {
        let request = axum::http::Request::builder()
            .method(axum::http::Method::POST)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(axum::body::Body::from(format!(
                "_csrf=synthetic&next_state={state}"
            )))
            .unwrap();
        let Form(form) = Form::<TaskTransitionForm>::from_request(request, &())
            .await
            .unwrap();
        assert_eq!(form.next_state, state);
    }
}

#[test]
fn only_an_explicitly_empty_assignee_clears_an_assignment() {
    assert_eq!(parse_assignee(" ").unwrap(), None);
    assert_eq!(
        parse_assignee(&Uuid::nil().to_string()).unwrap(),
        Some(Uuid::nil())
    );
    assert!(parse_assignee("not-a-person-id").is_err());
}

#[test]
fn invalid_task_fields_explain_how_to_correct_the_input() {
    for (field, limit) in [("title", "300 bytes"), ("body", "2000 bytes")] {
        let message = flash_for(&store::tasks::ProjectTaskError::Invalid(field));
        assert!(message.contains(limit), "{message}");
        assert!(!message.contains("unavailable"), "{message}");
    }
}

#[tokio::test]
async fn homes_check_off_carries_finish_and_its_return_page() {
    use axum::extract::FromRequest;
    let request = axum::http::Request::builder()
        .method(axum::http::Method::POST)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(axum::body::Body::from(
            "_csrf=synthetic&next_state=done&finish=1&return_to=%2Fapp%2Fhome%3Fmode%3Ddetailed",
        ))
        .unwrap();
    let Form(form) = Form::<TaskTransitionForm>::from_request(request, &())
        .await
        .unwrap();
    assert_eq!(form.next_state, "done");
    assert!(form.finish.is_some());
    assert_eq!(form.return_to.as_deref(), Some("/app/home?mode=detailed"));
}

#[test]
fn the_tasks_page_quick_add_returns_there_with_any_refusal() {
    let location = |response: Response| {
        response
            .headers()
            .get(axum::http::header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        location(back_from_create("m", "/app/tasks?assignee=mine", None)),
        "/app/tasks?assignee=mine"
    );
    assert_eq!(
        location(back_from_create(
            "m",
            "/app/tasks",
            Some("Give the task a title.")
        )),
        "/app/tasks?error=Give%20the%20task%20a%20title."
    );
    // Another origin, or no return page, goes back to the matter's Tasks tab.
    assert_eq!(
        location(back_from_create("m", "https://evil.test/app/tasks", None)),
        location(back_to_tasks("m", None))
    );
    assert_eq!(
        location(back_from_create("m", "", None)),
        location(back_to_tasks("m", None))
    );
}
