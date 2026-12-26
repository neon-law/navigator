//! Mutations for Inbox ownership and mailbox access.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form, Json};
use serde::Deserialize;
use store::application_store::ApplicationStore;
use store::inbox::{self, mailboxes, notes, work::WorkChange, InboxError};
use uuid::Uuid;

use crate::inbox::{actor_id, redirect_error};
use crate::session::SessionData;

#[derive(Debug, Deserialize)]
pub struct CreateMailboxForm {
    firm_id: Uuid,
    address: String,
    receiving_route: String,
}

pub async fn create_mailbox(
    session: Option<Extension<SessionData>>,
    Form(form): Form<CreateMailboxForm>,
) -> Response {
    let Some(actor) = actor_id(session) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match mailboxes::create_shared_mailbox(
        actor,
        form.firm_id,
        &form.address,
        &form.receiving_route,
    )
    .await
    {
        Ok(mailbox) => Redirect::to(&format!("/app/inbox?mailbox={}", mailbox.id)).into_response(),
        Err(_) => redirect_error("/app/inbox", "The shared Inbox could not be configured."),
    }
}

#[derive(Debug, Deserialize)]
pub struct GrantForm {
    email: Option<String>,
    person_id: Option<Uuid>,
    conversation_id: Option<Uuid>,
    revoke: Option<bool>,
}

pub async fn set_grant(
    State(db): State<ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(mailbox): Path<Uuid>,
    Form(form): Form<GrantForm>,
) -> Response {
    let Some(actor) = actor_id(session) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if mailboxes::mailbox_grants(actor, mailbox).await.is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let back = form.conversation_id.map_or_else(
        || format!("/app/inbox?mailbox={mailbox}"),
        |id| format!("/app/inbox/{id}"),
    );
    let revoke = form.revoke.unwrap_or(false);
    let person = if revoke {
        form.person_id
    } else if let Some(address) = &form.email {
        store::persons::find_by_any_email(&db, address.trim())
            .await
            .ok()
            .flatten()
            .map(|person| person.id)
    } else {
        None
    };
    let Some(person) = person else {
        return redirect_error(&back, "Choose an eligible teammate.");
    };
    match mailboxes::set_mailbox_grant(actor, mailbox, person, form.conversation_id, !revoke).await
    {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(_) => redirect_error(&back, "Mailbox access could not be updated."),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkAction {
    Claim,
    Assign,
    Unassign,
    Tags,
    Review,
    Done,
    Reopen,
    Snooze,
    Unread,
}

/// A snooze preset, as hours from now. Presets keep the choice free of a
/// timezone guess: "Tomorrow" is a day from the click.
fn snooze_hours(preset: Option<&str>) -> Option<i64> {
    match preset? {
        "later" => Some(3),
        "tomorrow" => Some(24),
        "week" => Some(24 * 7),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
pub struct WorkForm {
    action: WorkAction,
    email: Option<String>,
    receipt_tag: Option<String>,
    enabled: Option<bool>,
    review_revision: Option<i64>,
    needs_review: Option<bool>,
    snooze: Option<String>,
}

pub async fn update_work(
    State(db): State<ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(conversation): Path<Uuid>,
    Form(form): Form<WorkForm>,
) -> Response {
    let Some(actor) = actor_id(session) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let back = format!("/app/inbox/{conversation}");
    if inbox::require_mailbox_access(actor, conversation)
        .await
        .is_err()
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let change = match form.action {
        WorkAction::Claim => WorkChange::Assign {
            person_id: Some(actor),
        },
        WorkAction::Unassign => WorkChange::Assign { person_id: None },
        WorkAction::Assign => {
            let person_id = match form.email {
                Some(email) => store::persons::find_by_any_email(&db, email.trim())
                    .await
                    .ok()
                    .flatten()
                    .map(|person| person.id),
                None => None,
            };
            let Some(person_id) = person_id else {
                return redirect_error(&back, "Choose an eligible teammate.");
            };
            WorkChange::Assign {
                person_id: Some(person_id),
            }
        }
        WorkAction::Tags => WorkChange::ReceiptTag {
            tag: form.receipt_tag.unwrap_or_default(),
            enabled: form.enabled.unwrap_or(false),
        },
        WorkAction::Review => WorkChange::Review {
            needs_review: form.needs_review.unwrap_or(true),
            revision: form.review_revision.unwrap_or(-1),
        },
        WorkAction::Done => WorkChange::Done { done: true },
        WorkAction::Reopen => WorkChange::Done { done: false },
        WorkAction::Unread => WorkChange::MarkUnread,
        WorkAction::Snooze => {
            let Some(hours) = snooze_hours(form.snooze.as_deref()) else {
                return redirect_error(&back, "Choose when the conversation should return.");
            };
            WorkChange::Snooze {
                until: Some(chrono::Utc::now() + chrono::Duration::hours(hours)),
            }
        }
    };
    // Done and Snooze clear the conversation from the Inbox, so the next one is on the list. Opening the
    // thread again would mark it read, so Mark unread returns to the list too.
    let leaves_inbox = matches!(
        change,
        WorkChange::Done { done: true } | WorkChange::Snooze { .. } | WorkChange::MarkUnread
    );
    let after = if leaves_inbox {
        "/app/inbox"
    } else {
        back.as_str()
    }
    .to_string();
    match inbox::work::update_work(actor, conversation, change).await {
        Ok(()) => Redirect::to(&after).into_response(),
        Err(InboxError::NotFound | InboxError::Denied) => {
            if inbox::require_mailbox_access(actor, conversation)
                .await
                .is_err()
            {
                StatusCode::NOT_FOUND.into_response()
            } else {
                redirect_error(
                    &back,
                    "Inbox work changed or the teammate is outside this mailbox. Review and retry.",
                )
            }
        }
        Err(_) => redirect_error(&back, "Inbox work could not be updated."),
    }
}

#[derive(Debug, Deserialize)]
pub struct NoteForm {
    submission_id: Uuid,
    body: String,
}

/// `POST /app/inbox/{conversation_id}/messages/{message_id}/notes`
pub async fn add_note(
    State(db): State<ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path((conversation_id, message_id)): Path<(Uuid, Uuid)>,
    Form(form): Form<NoteForm>,
) -> Response {
    let Some(actor) = actor_id(session) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let back = format!("/app/inbox/{conversation_id}");
    let note = notes::NewMessageNote {
        id: form.submission_id,
        conversation_id,
        message_id,
        body: &form.body,
    };
    match notes::add(&db, actor, &note).await {
        Ok(_) => Redirect::to(&back).into_response(),
        Err(InboxError::NotFound | InboxError::Denied) => StatusCode::NOT_FOUND.into_response(),
        Err(InboxError::Empty) => redirect_error(&back, "Write a note before saving."),
        Err(InboxError::Invalid(message)) => redirect_error(&back, &message),
        Err(_) => redirect_error(&back, "The note could not be saved."),
    }
}

/// `GET /app/inbox/{conversation_id}/notes`
pub async fn list_notes(
    State(db): State<ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(conversation_id): Path<Uuid>,
) -> Response {
    let Some(actor) = actor_id(session) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match notes::list(&db, actor, conversation_id).await {
        Ok(notes) => Json(notes).into_response(),
        Err(InboxError::NotFound | InboxError::Denied) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header::LOCATION;
    use store::firms::{self, FirmMembership, NewPersonFirmRole};
    use store::persons::{self, NewPerson, Role};

    #[tokio::test]
    async fn a_visitor_without_a_session_cannot_change_mailbox_access() {
        let form = GrantForm {
            email: Some("teammate@example.test".into()),
            person_id: None,
            conversation_id: None,
            revoke: None,
        };
        let response = set_grant(
            State(ApplicationStore::uninitialized()),
            None,
            Path(Uuid::new_v4()),
            Form(form),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    async fn teammate(db: &ApplicationStore, firm: Uuid) -> SessionData {
        let person = persons::create(
            db,
            &NewPerson::with_role("Synthetic Lawyer", "lawyer@example.test", Role::Lawyer),
        )
        .await
        .unwrap();
        firms::ensure_membership(
            db,
            &NewPersonFirmRole {
                person_id: person.id,
                firm_id: firm,
                membership: FirmMembership::Lawyer,
                is_dri: false,
            },
        )
        .await
        .unwrap();
        signed_in(person.id, Role::Lawyer)
    }

    fn signed_in(person: Uuid, role: Role) -> SessionData {
        let mut session = SessionData::fresh("synthetic@example.test", role);
        session.person_id = Some(person);
        session
    }

    async fn create_group(firm: Uuid, admin: &SessionData) -> Uuid {
        let result = create_mailbox(
            Some(Extension(admin.clone())),
            Form(CreateMailboxForm {
                firm_id: firm,
                address: "group@example.test".into(),
                receiving_route: "group-route@example.test".into(),
            }),
        )
        .await;
        assert_eq!(result.status(), StatusCode::SEE_OTHER);
        result.headers()[LOCATION]
            .to_str()
            .unwrap()
            .strip_prefix("/app/inbox?mailbox=")
            .unwrap()
            .parse()
            .unwrap()
    }

    async fn group_message(db: &ApplicationStore, firm: Uuid, mailbox: Uuid) -> Uuid {
        let inbound = inbox::IngestInbound {
            firm_id: firm,
            project_id: None,
            brand_key: None,
            channel: inbox::channel::EMAIL,
            provider_account: "group@example.test",
            provider_message_id: "workflow-receipt@example.test",
            provider_thread_ref: Some("synthetic-thread"),
            provider_post_id: None,
            interaction_type: None,
            parent_provider_message_id: None,
            visibility: None,
            external_address: "sender@example.test",
            external_name: None,
            subject: Some("Payment confirmation"),
            body: "Synthetic receipt",
            source_page: None,
            source_channel: None,
            matter_consent: false,
            promotional_opt_in: false,
            email_conversation_id: None,
            attachments: Vec::new(),
            occurred_at: "2026-09-30T11:00:00Z",
            raw_storage_key: None,
        };
        inbox::ingest_mailbox(db, &inbound, mailbox, None, &[])
            .await
            .unwrap()
            .conversation_id
    }

    #[tokio::test]
    async fn inbox_work_actions_follow_the_shared_mailbox_roster() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "group-test").await;
            let admin = signed_in(admin, Role::Admin);
            let actor = teammate(&db, firm).await;
            let person_id = actor.person_id.unwrap();
            let mailbox = create_group(firm, &admin).await;
            let conversation = group_message(&db, firm, mailbox).await;
            assert_eq!(
                claim(&db, &actor, conversation).await.status(),
                StatusCode::NOT_FOUND
            );
            let grant = change_roster(&db, &admin, mailbox, person_id, false).await;
            assert_eq!(
                grant.headers()[LOCATION],
                format!("/app/inbox?mailbox={mailbox}")
            );
            let claimed = claim(&db, &actor, conversation).await;
            assert_eq!(
                claimed.headers()[LOCATION],
                format!("/app/inbox/{conversation}")
            );
            let detail = inbox::intake_detail(&db, person_id, conversation)
                .await
                .unwrap();
            assert_eq!(detail.conversation.work.owner, Some(person_id));
            let location =
                |response: Response| response.headers()[LOCATION].to_str().unwrap().to_string();
            for email in [None, Some("nobody@example.test")] {
                let mut unknown = work_form(WorkAction::Assign);
                unknown.email = email.map(Into::into);
                assert!(location(work(&db, &actor, conversation, unknown).await)
                    .contains("?error=Choose"));
            }
            let mut assign = work_form(WorkAction::Assign);
            assign.email = Some(" lawyer@example.test ".into());
            assert_eq!(
                location(work(&db, &actor, conversation, assign).await),
                format!("/app/inbox/{conversation}")
            );
            review_with_tag(
                &db,
                &actor,
                conversation,
                detail.conversation.work.review_revision,
            )
            .await;
            let reviewed = inbox::intake_detail(&db, person_id, conversation)
                .await
                .unwrap();
            assert_eq!(
                reviewed.conversation.work.receipt_tags,
                ["Payment confirmation", "Receipt"]
            );
            assert!(!reviewed.conversation.work.needs_review);
            let nobody = set_grant(
                State(db.clone()),
                Some(Extension(admin.clone())),
                Path(mailbox),
                Form(GrantForm {
                    email: None,
                    person_id: None,
                    conversation_id: Some(conversation),
                    revoke: None,
                }),
            )
            .await;
            assert!(
                location(nobody).starts_with(&format!("/app/inbox/{conversation}?error=Choose"))
            );
            assert_eq!(
                location(work(&db, &actor, conversation, work_form(WorkAction::Unassign)).await),
                format!("/app/inbox/{conversation}")
            );
            let duplicate = create_mailbox(
                Some(Extension(admin.clone())),
                Form(CreateMailboxForm {
                    firm_id: firm,
                    address: "group@example.test".into(),
                    receiving_route: "group-route@example.test".into(),
                }),
            )
            .await;
            assert!(location(duplicate).starts_with("/app/inbox?error="));
            let revoke = change_roster(&db, &admin, mailbox, person_id, true).await;
            assert_eq!(
                revoke.headers()[LOCATION],
                format!("/app/inbox?mailbox={mailbox}")
            );
            assert_eq!(
                claim(&db, &actor, conversation).await.status(),
                StatusCode::NOT_FOUND
            );
        })
        .await;
    }

    async fn save_note(
        db: &ApplicationStore,
        actor: &SessionData,
        path: (Uuid, Uuid),
        submission: u128,
        body: &str,
    ) -> Response {
        add_note(
            State(db.clone()),
            Some(Extension(actor.clone())),
            Path(path),
            Form(NoteForm {
                submission_id: Uuid::from_u128(submission),
                body: body.into(),
            }),
        )
        .await
    }

    async fn read_notes(
        db: &ApplicationStore,
        actor: &SessionData,
        conversation: Uuid,
    ) -> Response {
        list_notes(
            State(db.clone()),
            Some(Extension(actor.clone())),
            Path(conversation),
        )
        .await
    }

    #[tokio::test]
    async fn message_notes_follow_the_shared_mailbox_roster() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "note-test").await;
            let admin = signed_in(admin, Role::Admin);
            let actor = teammate(&db, firm).await;
            let person = actor.person_id.unwrap();
            let mailbox = create_group(firm, &admin).await;
            let conversation = group_message(&db, firm, mailbox).await;
            change_roster(&db, &admin, mailbox, person, false).await;
            let message = inbox::intake_detail(&db, person, conversation)
                .await
                .unwrap()
                .messages[0]
                .id;
            let path = (conversation, message);
            let location =
                |response: Response| response.headers()[LOCATION].to_str().unwrap().to_string();
            for _ in 0..2 {
                assert_eq!(
                    location(save_note(&db, &actor, path, 1, "Synthetic note").await),
                    format!("/app/inbox/{conversation}")
                );
            }
            assert!(location(save_note(&db, &actor, path, 2, " ").await).contains("?error=Write"));
            assert!(
                location(save_note(&db, &actor, path, 1, "Other").await).contains("?error=This")
            );
            let listed = read_notes(&db, &actor, conversation).await;
            assert_eq!(listed.status(), StatusCode::OK);
            let listed = axum::body::to_bytes(listed.into_body(), 4096)
                .await
                .unwrap();
            let listed: serde_json::Value = serde_json::from_slice(&listed).unwrap();
            assert_eq!(listed.as_array().unwrap().len(), 1);
            assert_eq!(listed[0]["message_id"], message.to_string());
            assert_eq!(listed[0]["author_name"], "Synthetic Lawyer");
            change_roster(&db, &admin, mailbox, person, true).await;
            for refused in [
                save_note(&db, &actor, path, 3, "Synthetic note").await,
                read_notes(&db, &actor, conversation).await,
            ] {
                assert_eq!(refused.status(), StatusCode::NOT_FOUND);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn message_notes_refuse_a_visitor_and_report_a_store_failure() {
        let db = ApplicationStore::uninitialized();
        let form = NoteForm {
            submission_id: Uuid::nil(),
            body: "Synthetic note".into(),
        };
        let path = (Uuid::nil(), Uuid::nil());
        for refused in [
            add_note(State(db.clone()), None, Path(path), Form(form)).await,
            list_notes(State(db.clone()), None, Path(path.0)).await,
        ] {
            assert_eq!(refused.status(), StatusCode::NOT_FOUND);
        }
        let actor = signed_in(Uuid::nil(), Role::Lawyer);
        let failed = save_note(&db, &actor, path, 1, "Synthetic note").await;
        assert!(failed.headers()[LOCATION]
            .to_str()
            .unwrap()
            .contains("?error=The"));
        assert_eq!(
            read_notes(&db, &actor, path.0).await.status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[tokio::test]
    async fn a_signed_out_request_finds_nothing() {
        let db = ApplicationStore::uninitialized();
        let form = || CreateMailboxForm {
            firm_id: Uuid::nil(),
            address: "group@example.test".into(),
            receiving_route: "group-route@example.test".into(),
        };
        assert_eq!(
            create_mailbox(None, Form(form())).await.status(),
            StatusCode::NOT_FOUND
        );
        let grant = GrantForm {
            email: None,
            person_id: None,
            conversation_id: None,
            revoke: None,
        };
        assert_eq!(
            set_grant(State(db.clone()), None, Path(Uuid::nil()), Form(grant))
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            update_work(
                State(db),
                None,
                Path(Uuid::nil()),
                Form(work_form(WorkAction::Done))
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
    }

    async fn change_roster(
        db: &ApplicationStore,
        admin: &SessionData,
        mailbox: Uuid,
        person: Uuid,
        revoke: bool,
    ) -> Response {
        set_grant(
            State(db.clone()),
            Some(Extension(admin.clone())),
            Path(mailbox),
            Form(GrantForm {
                email: Some("lawyer@example.test".into()),
                person_id: Some(person),
                conversation_id: None,
                revoke: Some(revoke),
            }),
        )
        .await
    }

    fn work_form(action: WorkAction) -> WorkForm {
        WorkForm {
            action,
            email: None,
            receipt_tag: None,
            enabled: None,
            review_revision: None,
            needs_review: None,
            snooze: None,
        }
    }

    async fn work(
        db: &ApplicationStore,
        actor: &SessionData,
        conversation: Uuid,
        form: WorkForm,
    ) -> Response {
        update_work(
            State(db.clone()),
            Some(Extension(actor.clone())),
            Path(conversation),
            Form(form),
        )
        .await
    }

    async fn listed(db: &ApplicationStore, actor: Uuid, queue: Option<&str>) -> Vec<Uuid> {
        let filters = inbox::IntakeFilters {
            work_queue: queue,
            ..Default::default()
        };
        inbox::intake_page(db, actor, filters, 0, 50)
            .await
            .unwrap()
            .rows
            .iter()
            .map(|row| row.id)
            .collect()
    }

    #[tokio::test]
    async fn done_and_snooze_leave_the_inbox_until_a_reply_or_the_time() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "status-test").await;
            let admin = signed_in(admin, Role::Admin);
            let actor = teammate(&db, firm).await;
            let person = actor.person_id.unwrap();
            let mailbox = create_group(firm, &admin).await;
            let conversation = group_message(&db, firm, mailbox).await;

            // Outside the roster, neither status changes, and the row is not found.
            let refused = work(&db, &actor, conversation, work_form(WorkAction::Done)).await;
            assert_eq!(refused.status(), StatusCode::NOT_FOUND);
            change_roster(&db, &admin, mailbox, person, false).await;
            assert_eq!(listed(&db, person, None).await, [conversation]);

            let done = work(&db, &actor, conversation, work_form(WorkAction::Done)).await;
            assert_eq!(done.headers()[LOCATION], "/app/inbox");
            assert!(listed(&db, person, None).await.is_empty());
            assert!(listed(&db, person, Some("mine")).await.is_empty());
            assert_eq!(listed(&db, person, Some("done")).await, [conversation]);

            let reopened = work(&db, &actor, conversation, work_form(WorkAction::Reopen)).await;
            assert_eq!(reopened.headers()[LOCATION], format!("/app/inbox/{conversation}"));
            assert_eq!(listed(&db, person, None).await, [conversation]);

            // Mark unread returns to the list, where the row reads unread again.
            sqlx::query("UPDATE inbox_conversation SET unread = false WHERE id = $1")
                .bind(conversation)
                .execute(pg.pool())
                .await
                .unwrap();
            let unread = work(&db, &actor, conversation, work_form(WorkAction::Unread)).await;
            assert_eq!(unread.headers()[LOCATION], "/app/inbox");
            let page = inbox::intake_page(
                &db,
                person,
                inbox::IntakeFilters { unread_only: true, ..Default::default() },
                0,
                50,
            )
            .await
            .unwrap();
            assert_eq!(page.rows.iter().map(|row| row.id).collect::<Vec<_>>(), [conversation]);

            let unknown = WorkForm {
                snooze: Some("someday".into()),
                ..work_form(WorkAction::Snooze)
            };
            let unknown = work(&db, &actor, conversation, unknown).await;
            assert!(unknown.headers()[LOCATION].to_str().unwrap().starts_with(&format!(
                "/app/inbox/{conversation}"
            )));
            let snooze = WorkForm {
                snooze: Some("tomorrow".into()),
                ..work_form(WorkAction::Snooze)
            };
            assert_eq!(
                work(&db, &actor, conversation, snooze).await.headers()[LOCATION],
                "/app/inbox"
            );
            assert!(listed(&db, person, None).await.is_empty());
            assert_eq!(listed(&db, person, Some("snoozed")).await, [conversation]);
            let detail = inbox::intake_detail(&db, person, conversation).await.unwrap();
            assert!(detail.conversation.work.snoozed_at(chrono::Utc::now()));

            // The snooze time passing returns it to the Inbox on its own.
            sqlx::query("UPDATE inbox_conversation SET snoozed_until = now() - interval '1 minute' WHERE id = $1")
                .bind(conversation)
                .execute(pg.pool())
                .await
                .unwrap();
            assert_eq!(listed(&db, person, None).await, [conversation]);
            assert!(listed(&db, person, Some("snoozed")).await.is_empty());

            // A new inbound Message reopens a Done conversation.
            work(&db, &actor, conversation, work_form(WorkAction::Done)).await;
            let reply = inbox::IngestInbound {
                firm_id: firm,
                project_id: None,
                brand_key: None,
                channel: inbox::channel::EMAIL,
                provider_account: "group@example.test",
                provider_message_id: "workflow-reply@example.test",
                provider_thread_ref: Some("synthetic-thread"),
                provider_post_id: None,
                interaction_type: None,
                parent_provider_message_id: Some("workflow-receipt@example.test"),
                visibility: None,
                external_address: "sender@example.test",
                external_name: None,
                subject: Some("Re: Payment confirmation"),
                body: "Synthetic follow-up",
                source_page: None,
                source_channel: None,
                matter_consent: false,
                promotional_opt_in: false,
                email_conversation_id: None,
                attachments: Vec::new(),
                occurred_at: "2026-09-30T12:00:00Z",
                raw_storage_key: None,
            };
            let replied = inbox::ingest_mailbox(&db, &reply, mailbox, None, &[]).await.unwrap();
            assert_eq!(replied.conversation_id, conversation);
            assert_eq!(listed(&db, person, None).await, [conversation]);
            assert!(listed(&db, person, Some("done")).await.is_empty());
        })
        .await;
    }

    async fn claim(db: &ApplicationStore, actor: &SessionData, conversation: Uuid) -> Response {
        update_work(
            State(db.clone()),
            Some(Extension(actor.clone())),
            Path(conversation),
            Form(work_form(WorkAction::Claim)),
        )
        .await
    }

    async fn review_with_tag(
        db: &ApplicationStore,
        actor: &SessionData,
        conversation: Uuid,
        revision: i64,
    ) {
        for form in [
            WorkForm {
                receipt_tag: Some("Receipt".into()),
                enabled: Some(true),
                ..work_form(WorkAction::Tags)
            },
            WorkForm {
                review_revision: Some(revision),
                needs_review: Some(false),
                ..work_form(WorkAction::Review)
            },
        ] {
            let changed = update_work(
                State(db.clone()),
                Some(Extension(actor.clone())),
                Path(conversation),
                Form(form),
            )
            .await;
            assert_eq!(
                changed.headers()[LOCATION],
                format!("/app/inbox/{conversation}")
            );
        }
    }

    /// Work on a shared conversation stays with its roster: a stale review or
    /// an outside teammate is refused, and a failed write says so.
    #[tokio::test]
    async fn a_stale_or_failed_inbox_change_reports_itself_and_changes_nothing() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "group-stale").await;
            let admin = signed_in(admin, Role::Admin);
            let actor = teammate(&db, firm).await;
            let person = actor.person_id.unwrap();
            let mailbox = create_group(firm, &admin).await;
            let conversation = group_message(&db, firm, mailbox).await;
            let location =
                |response: Response| response.headers()[LOCATION].to_str().unwrap().to_string();
            let outsider = change_roster(&db, &actor, mailbox, person, false).await;
            assert_eq!(outsider.status(), StatusCode::NOT_FOUND);
            store::test_support::refuse_writes(&pg, "inbox_mailbox_grant").await;
            let unsaved = change_roster(&db, &admin, mailbox, person, false).await;
            store::test_support::accept_writes(&pg, "inbox_mailbox_grant").await;
            assert!(location(unsaved).contains("error=Mailbox%20access%20could%20not"));
            assert_eq!(
                claim(&db, &actor, conversation).await.status(),
                StatusCode::NOT_FOUND
            );

            change_roster(&db, &admin, mailbox, person, false).await;
            let mut stale = work_form(WorkAction::Review);
            stale.review_revision = Some(99);
            stale.needs_review = Some(false);
            let refused = work(&db, &actor, conversation, stale).await;
            assert!(location(refused).contains("error=Inbox%20work%20changed"));
            store::test_support::refuse_writes(&pg, "inbox_conversation").await;
            let unsaved = claim(&db, &actor, conversation).await;
            store::test_support::accept_writes(&pg, "inbox_conversation").await;
            assert!(location(unsaved).contains("error=Inbox%20work%20could%20not"));
            let detail = inbox::intake_detail(&db, person, conversation)
                .await
                .unwrap();
            assert_eq!(detail.conversation.work.owner, None);

            // Access taken away while the change is under way answers as if the conversation were not there.
            let removed = store::faulty_postgres::refused_after_interleaving(
                &pg,
                "UPDATE inbox_conversation c SET",
                "DELETE FROM inbox_mailbox_grant",
                &mut |db, _| {
                    let actor = actor.clone();
                    Box::pin(async move {
                        claim(&db, &actor, conversation).await.status() == StatusCode::NOT_FOUND
                    })
                },
            )
            .await;
            assert!(removed);
        })
        .await;
    }
}
