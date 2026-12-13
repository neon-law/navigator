//! Mutations for Inbox ownership and mailbox access.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form};
use serde::Deserialize;
use store::application_store::ApplicationStore;
use store::inbox::{self, mailboxes, work::WorkChange, InboxError};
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
}

#[derive(Debug, Deserialize)]
pub struct WorkForm {
    action: WorkAction,
    email: Option<String>,
    receipt_tag: Option<String>,
    enabled: Option<bool>,
    review_revision: Option<i64>,
    needs_review: Option<bool>,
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
    };
    match inbox::work::update_work(actor, conversation, change).await {
        Ok(()) => Redirect::to(&back).into_response(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header::LOCATION;
    use store::firms::{self, FirmMembership, NewPersonFirmRole};
    use store::persons::{self, NewPerson, Role};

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
            provider_thread_ref: None,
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
        }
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
}
