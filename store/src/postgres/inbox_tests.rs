//! PostgreSQL Inbox slice tests (LAW-238 D0), in the established
//! `store/src/postgres/*_tests.rs` pattern: a fresh schema per test from the
//! compiled migrations, skipped silently when no local PostgreSQL is running.
//!
//! The mem-Surreal store remains the authorization and Communication-spine
//! side of the legacy fixture tests. The six native Fi boundaries instead use
//! owned PostgreSQL and an inert Source handle. Postgres-authoritative
//! ingest is exercised through the same entry points the dispatcher uses, so
//! replay semantics (unique `inbox_ingress` key) and threading
//! (`find_open_thread`'s partition key) are proven against the real SQL.

use std::sync::Arc;

use super::inbox as pg_inbox;
use super::PostgresDb;
use crate::application_store::ApplicationStore;
use crate::firms::{self, NewFirm};
use crate::inbox::{channel, delivery, direction, notes, purpose, InboxError, IngestInbound};
use crate::inbox_triage::thread;
use crate::persons::{self, NewPerson, Role};
use crate::postgres::fixtures::{connect, fresh_schema};
use crate::projects::{self, NewProject};
use crate::test_support::{hide_table, restore_table, seed_entity};
use uuid::Uuid;

/// The `OutboundTransport` that fails the test if anything is dispatched.
struct NoTransport;

#[async_trait::async_trait]
impl crate::inbox::OutboundTransport for NoTransport {
    async fn deliver(
        &self,
        _envelope: &crate::inbox::OutboundEnvelope,
    ) -> Result<crate::inbox::TransportOutcome, String> {
        panic!("historical imports must never dispatch");
    }
}

struct Fixture {
    pg: PostgresDb,
    db: ApplicationStore,
    firm: Uuid,
    owner: Uuid,
    lawyer: Uuid,
    project: Uuid,
    /// The synthetic Entity behind the seeded Firm — reference rows for
    /// additional Projects a test creates.
    entity: Uuid,
}

#[tokio::test]
async fn personal_inbox_sharing_is_scoped_and_revocable() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        sqlx::query(
            "INSERT INTO person_firm_role (person_id, firm_id, membership)
             SELECT person_id, $1, 'lawyer' FROM unnest($2::uuid[]) AS t(person_id)
             ON CONFLICT (person_id, firm_id) DO NOTHING",
        )
        .bind(f.firm)
        .bind([f.owner, f.lawyer].as_slice())
        .execute(f.pg.pool())
        .await
        .unwrap();
        let first = pg_inbox::ingest_inbound_on(
            &f.pg,
            &f.db,
            &inbound(
                f.firm,
                channel::EMAIL,
                "owner@example.com",
                "personal-first",
                "sender@example.com",
            ),
        )
        .await
        .unwrap();
        let second = pg_inbox::ingest_inbound_on(
            &f.pg,
            &f.db,
            &inbound(
                f.firm,
                channel::EMAIL,
                "owner@example.com",
                "personal-second",
                "another@example.com",
            ),
        )
        .await
        .unwrap();
        let mailbox: Uuid = sqlx::query_scalar(
            "INSERT INTO inbox_mailbox (firm_id, address, owner_person_id)
             VALUES ($1, 'owner@example.com', $2) RETURNING id",
        )
        .bind(f.firm)
        .bind(f.owner)
        .fetch_one(f.pg.pool())
        .await
        .unwrap();
        sqlx::query("UPDATE inbox_conversation SET mailbox_id = $1 WHERE id = ANY($2)")
            .bind(mailbox)
            .bind([first.conversation_id, second.conversation_id].as_slice())
            .execute(f.pg.pool())
            .await
            .unwrap();

        let visible = |actor: Uuid, conversation: Uuid| {
            pg_inbox::intake_detail_on(&f.pg, &f.db, actor, conversation)
        };
        assert!(visible(f.owner, first.conversation_id).await.is_ok());
        assert!(matches!(
            visible(f.lawyer, first.conversation_id).await,
            Err(InboxError::Denied | InboxError::NotFound)
        ));

        sqlx::query(
            "INSERT INTO inbox_mailbox_grant (mailbox_id, person_id, conversation_id, granted_by)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(mailbox)
        .bind(f.lawyer)
        .bind(first.conversation_id)
        .bind(f.owner)
        .execute(f.pg.pool())
        .await
        .unwrap();
        assert!(visible(f.lawyer, first.conversation_id).await.is_ok());
        assert!(matches!(
            visible(f.lawyer, second.conversation_id).await,
            Err(InboxError::Denied | InboxError::NotFound)
        ));
        let rows = pg_inbox::list_intake_on(&f.pg, &f.db, f.lawyer)
            .await
            .unwrap();
        assert!(rows.iter().any(|row| row.id == first.conversation_id));
        assert!(rows.iter().all(|row| row.id != second.conversation_id));

        sqlx::query(
            "UPDATE inbox_mailbox_grant SET revoked_at = now(), revoked_by = $3
             WHERE mailbox_id = $1 AND person_id = $2",
        )
        .bind(mailbox)
        .bind(f.lawyer)
        .bind(f.owner)
        .execute(f.pg.pool())
        .await
        .unwrap();
        assert!(matches!(
            visible(f.lawyer, first.conversation_id).await,
            Err(InboxError::Denied | InboxError::NotFound)
        ));
    })
    .await;
}

/// Two teammates in one Firm and a lawyer in a second Firm, around one
/// personal mailbox: every read surface and mutation follows the mailbox
/// grant, and a receipt tag, a Project suggestion, or Project participation
/// grants none.
struct MailboxWorld {
    mailbox: Uuid,
    teammate: Uuid,
    outsider: Uuid,
    shared: crate::inbox::IngestedInbound,
    private: crate::inbox::IngestedInbound,
}

async fn seed_mailbox_world(f: &Fixture) -> MailboxWorld {
    let teammate = Uuid::new_v4();
    let outsider = Uuid::new_v4();
    let other_firm = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO person (id,name,email,role) VALUES
           ($1,'Teammate','teammate@example.com','lawyer'),
           ($2,'Outsider','outsider@example.com','lawyer')",
    )
    .bind(teammate)
    .bind(outsider)
    .execute(f.pg.pool())
    .await
    .unwrap();
    sqlx::query(
        "WITH other AS (
             INSERT INTO entity (name, entity_type_id, jurisdiction_id)
             SELECT 'Other Entity', entity_type_id, jurisdiction_id FROM entity WHERE id = $2
             RETURNING id)
         INSERT INTO firm (id,name,slug,status,entity_id)
         SELECT $1,'Other Practice','other-practice','active',id FROM other",
    )
    .bind(other_firm)
    .bind(f.entity)
    .execute(f.pg.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_firm_role (person_id, firm_id, membership, intake_access) VALUES
           ($1,$4,'lawyer',true), ($2,$4,'lawyer',true), ($3,$5,'lawyer',true), ($6,$4,'admin',true)",
    )
    .bind(f.lawyer)
    .bind(teammate)
    .bind(outsider)
    .bind(f.firm)
    .bind(other_firm)
    .bind(f.owner)
    .execute(f.pg.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE person SET email_confirmed = true WHERE id = $1")
        .bind(f.lawyer)
        .execute(f.pg.pool())
        .await
        .unwrap();
    let mailbox = crate::inbox::mailboxes::ensure_personal_mailbox(
        &f.db,
        f.lawyer,
        f.firm,
        "lawyer@example.com",
    )
    .await
    .unwrap()
    .id;
    let mut ingest = Vec::new();
    for (id, address, subject) in [
        (
            "isolation-shared",
            "first@example.com",
            "Synthetic shared subject",
        ),
        (
            "isolation-private",
            "second@example.com",
            "Synthetic private subject",
        ),
    ] {
        let mut email = inbound(f.firm, channel::EMAIL, "lawyer@example.com", id, address);
        email.brand_key = Some("neon");
        email.subject = Some(subject);
        ingest.push(
            pg_inbox::ingest_mailbox_on(&f.pg, &f.db, &email, mailbox, None, &[])
                .await
                .unwrap(),
        );
    }
    let private = ingest.pop().unwrap();
    let shared = ingest.pop().unwrap();
    assert_ne!(shared.conversation_id, private.conversation_id);
    MailboxWorld {
        mailbox,
        teammate,
        outsider,
        shared,
        private,
    }
}

/// Whether `actor` reaches `mail` through every Inbox read: the list, the
/// mailbox-scoped page count, search, Brand filters, the review and process
/// queues, the direct thread, and the attachment read. Each surface must
/// agree, so a partial leak fails the assertion that names it.
async fn assert_reach(
    f: &Fixture,
    world: &MailboxWorld,
    actor: Uuid,
    (mail, subject): (&crate::inbox::IngestedInbound, &str),
    expected: bool,
) {
    let conversation = mail.conversation_id;
    let listed = pg_inbox::list_intake_on(&f.pg, &f.db, actor)
        .await
        .is_ok_and(|rows| rows.iter().any(|row| row.id == conversation));
    assert_eq!(listed, expected, "list for {actor}");
    let page = |filters| pg_inbox::intake_page_on(&f.pg, &f.db, actor, filters, 0, 50);
    let counted = page(crate::inbox::IntakeFilters {
        mailbox: Some(world.mailbox),
        search: Some(subject),
        ..Default::default()
    })
    .await
    .map_or((0, false), |page| {
        (
            page.total,
            page.rows.iter().any(|row| row.id == conversation),
        )
    });
    assert_eq!(
        counted,
        (u64::from(expected), expected),
        "count for {actor}"
    );
    let searched = page(crate::inbox::IntakeFilters {
        search: Some(subject),
        ..Default::default()
    })
    .await
    .map_or(0, |page| page.total);
    assert_eq!(searched, u64::from(expected), "search for {actor}");
    let unprocessed = crate::inbox::unprocessed_inbox(&f.db, actor)
        .await
        .is_ok_and(|rows| rows.iter().any(|row| row.id == mail.message_id));
    assert_eq!(unprocessed, expected, "process queue for {actor}");
    let detail = pg_inbox::intake_detail_on(&f.pg, &f.db, actor, conversation).await;
    assert_eq!(detail.is_ok(), expected, "thread for {actor}");
    let attachment = pg_inbox::readable_attachment_on(&f.pg, &f.db, actor, mail.message_id).await;
    assert_eq!(attachment.is_ok(), expected, "attachment for {actor}");
    let access = crate::inbox::require_mailbox_access(actor, conversation).await;
    assert_eq!(access.is_ok(), expected, "mailbox access for {actor}");
    if !expected {
        assert!(matches!(access, Err(InboxError::NotFound)));
        assert!(matches!(
            detail,
            Err(InboxError::NotFound | InboxError::Denied)
        ));
    }
}

/// A receipt tag, a Project suggestion, and the teammate's participation on
/// the suggested Project grant no mailbox access.
async fn tags_and_suggestions_grant_nothing(f: &Fixture, world: &MailboxWorld) {
    use crate::inbox::work;
    for change in [
        work::WorkChange::ReceiptTag {
            tag: "Invented tag".into(),
            enabled: true,
        },
        work::WorkChange::Snooze {
            until: Some(chrono::Utc::now() - chrono::Duration::hours(1)),
        },
    ] {
        let refused = work::update_work(f.lawyer, world.private.conversation_id, change).await;
        assert!(matches!(refused, Err(InboxError::Invalid(_))));
    }
    let review = async || -> (bool, Option<chrono::DateTime<chrono::Utc>>) {
        sqlx::query_as(
            "SELECT done_at IS NOT NULL, snoozed_until FROM inbox_conversation WHERE id = $1",
        )
        .bind(world.private.conversation_id)
        .fetch_one(f.pg.pool())
        .await
        .unwrap()
    };
    let until = "2999-01-01T00:00:00Z".parse().unwrap();
    for (change, expected) in [
        (work::WorkChange::Done { done: true }, (true, None)),
        (
            work::WorkChange::Snooze { until: Some(until) },
            (false, Some(until)),
        ),
        (work::WorkChange::Done { done: false }, (false, None)),
    ] {
        work::update_work(f.lawyer, world.private.conversation_id, change)
            .await
            .unwrap();
        assert_eq!(review().await, expected);
    }
    let private = (&world.private, "Synthetic private subject");
    work::update_work(
        f.lawyer,
        world.private.conversation_id,
        work::WorkChange::ReceiptTag {
            tag: "Receipt".into(),
            enabled: true,
        },
    )
    .await
    .unwrap();
    crate::inbox_triage::record(
        &f.db,
        &crate::inbox_triage::NewInboxTriage {
            message_id: world.private.message_id,
            firm_id: f.firm,
            suggested_project_id: Some(f.project),
            project_confidence: Some(0.99),
            privilege: crate::inbox_triage::PrivilegeLabel::NotPrivileged,
            privilege_confidence: Some(0.99),
            rationale: Some("Synthetic suggestion.".into()),
            model_id: None,
            prompt_version: crate::inbox_triage::RULES_ONLY_PROMPT.into(),
            raw_output: None,
            disposition: crate::inbox_triage::TriageDisposition::Suggested,
            labeled_example: false,
        },
    )
    .await
    .unwrap();
    projects::add_participation(
        &f.db,
        f.project,
        world.teammate,
        projects::participation_for_role(Role::Lawyer),
    )
    .await
    .unwrap();
    assert_reach(f, world, world.teammate, private, false).await;
    let queued = |actor| crate::inbox_triage::list_for_review(&f.db, actor);
    assert!(queued(f.lawyer)
        .await
        .unwrap()
        .iter()
        .any(|row| row.conversation_id == world.private.conversation_id));
    assert!(queued(world.teammate).await.unwrap().is_empty());
    assert!(work::update_work(
        world.teammate,
        world.private.conversation_id,
        work::WorkChange::Assign {
            person_id: Some(world.teammate),
        },
    )
    .await
    .is_err());
}

#[tokio::test]
async fn a_draft_submission_is_claimed_once_by_its_mailbox_owner_and_then_records_its_draft() {
    use crate::inbox_draft_submissions::{begin, cancel, claim, complete, find, Scope, Submission};
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let world = seed_mailbox_world(&f).await;
        sqlx::query(
            "UPDATE inbox_conversation SET provider_thread_ref = 'gmail:thread-1' WHERE id = $1",
        )
        .bind(world.private.conversation_id)
        .execute(f.pg.pool())
        .await
        .unwrap();
        let scope = |submission, actor| Scope {
            submission,
            actor,
            conversation: world.private.conversation_id,
            mailbox: world.mailbox,
            message: world.private.message_id,
            thread: "thread-1",
        };
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());

        // A teammate without the mailbox opens no submission on its mail.
        let denied = begin(scope(Uuid::new_v4(), world.teammate), "Synthetic reply.").await;
        assert!(matches!(denied, Err(InboxError::NotFound)));
        let unknown = find(scope(first, f.lawyer)).await.unwrap();
        assert!(unknown.is_none());

        for _ in 0..2 {
            let begun = begin(scope(first, f.lawyer), "Synthetic reply.")
                .await
                .unwrap();
            assert!(matches!(begun, Submission::Pending));
        }
        assert!(matches!(
            complete(scope(first, f.lawyer), "draft-1").await,
            Err(InboxError::NotFound)
        ));
        let body = claim(scope(first, f.lawyer)).await.unwrap();
        assert_eq!(body.as_deref(), Some("Synthetic reply."));
        assert_eq!(claim(scope(first, f.lawyer)).await.unwrap(), None);
        let claimed = find(scope(first, f.lawyer)).await.unwrap();
        assert!(matches!(claimed, Some(Submission::Claimed)));
        complete(scope(first, f.lawyer), "draft-1").await.unwrap();
        let created = begin(scope(first, f.lawyer), "Synthetic reply.")
            .await
            .unwrap();
        assert!(matches!(created, Submission::Created(id) if id == "draft-1"));

        begin(scope(second, f.lawyer), "Withdrawn reply.")
            .await
            .unwrap();
        cancel(scope(second, f.lawyer)).await.unwrap();
        assert_eq!(claim(scope(second, f.lawyer)).await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one mailbox scenario walks visibility, grants, and revocation in order"
)]
async fn personal_mail_reaches_only_its_owner_and_explicit_grants() {
    use crate::inbox::{mailboxes, work};
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let world = seed_mailbox_world(&f).await;
        let shared = (&world.shared, "Synthetic shared subject");
        let private = (&world.private, "Synthetic private subject");

        // Owner-only import: the mailbox owner alone reaches the mail. The
        // teammate, a system Owner in the same Firm, and the other Firm's
        // lawyer get not-found on every read.
        for mail in [shared, private] {
            assert_reach(&f, &world, f.lawyer, mail, true).await;
            for denied in [world.teammate, f.owner, world.outsider] {
                assert_reach(&f, &world, denied, mail, false).await;
            }
        }
        assert!(pg_inbox::intake_brands_on(&f.pg, &f.db, world.teammate)
            .await
            .unwrap()
            .is_empty());

        let visible = |actor: Uuid| async move {
            mailboxes::visible_mailboxes(actor)
                .await
                .unwrap()
                .into_iter()
                .map(|mailbox| mailbox.id)
                .collect::<Vec<_>>()
        };
        assert!(visible(f.lawyer).await.contains(&world.mailbox));
        for denied in [world.teammate, world.outsider] {
            assert!(!visible(denied).await.contains(&world.mailbox));
        }

        tags_and_suggestions_grant_nothing(&f, &world).await;

        // A one-Conversation share exposes only that Conversation; it can
        // name no one outside the mailbox's Firm.
        mailboxes::set_mailbox_grant(
            f.lawyer,
            world.mailbox,
            world.teammate,
            Some(world.shared.conversation_id),
            true,
        )
        .await
        .unwrap();
        assert!(mailboxes::set_mailbox_grant(
            f.lawyer,
            world.mailbox,
            world.outsider,
            Some(world.shared.conversation_id),
            true,
        )
        .await
        .is_err());
        assert_reach(&f, &world, world.teammate, shared, true).await;
        assert_reach(&f, &world, world.teammate, private, false).await;
        assert_reach(&f, &world, world.outsider, shared, false).await;
        assert!(mailboxes::mailbox_grants(world.teammate, world.mailbox)
            .await
            .is_err());
        assert_eq!(
            mailboxes::mailbox_grants(f.lawyer, world.mailbox)
                .await
                .unwrap()
                .iter()
                .map(|grant| (grant.person_id, grant.conversation_id))
                .collect::<Vec<_>>(),
            [(world.teammate, Some(world.shared.conversation_id))]
        );

        // Revoking the share closes the direct reads by known IDs.
        mailboxes::set_mailbox_grant(
            f.lawyer,
            world.mailbox,
            world.teammate,
            Some(world.shared.conversation_id),
            false,
        )
        .await
        .unwrap();
        assert_reach(&f, &world, world.teammate, shared, false).await;

        // A whole-mailbox delegation exposes the mailbox, and nothing to
        // the other Firm.
        mailboxes::set_mailbox_grant(f.lawyer, world.mailbox, world.teammate, None, true)
            .await
            .unwrap();
        assert!(
            mailboxes::set_mailbox_grant(f.lawyer, world.mailbox, world.outsider, None, true)
                .await
                .is_err()
        );
        for mail in [shared, private] {
            assert_reach(&f, &world, world.teammate, mail, true).await;
            assert_reach(&f, &world, world.outsider, mail, false).await;
        }

        // Revoking the delegation closes every read and mutation again.
        mailboxes::set_mailbox_grant(f.lawyer, world.mailbox, world.teammate, None, false)
            .await
            .unwrap();
        for mail in [shared, private] {
            assert_reach(&f, &world, world.teammate, mail, false).await;
            assert_reach(&f, &world, f.lawyer, mail, true).await;
        }
        assert!(mailboxes::mailbox_grants(f.lawyer, world.mailbox)
            .await
            .unwrap()
            .is_empty());
        assert!(work::update_work(
            world.teammate,
            world.shared.conversation_id,
            work::WorkChange::ReceiptTag {
                tag: "Invoice".into(),
                enabled: true,
            },
        )
        .await
        .is_err());
    })
    .await;
}

#[tokio::test]
async fn inbox_case_evidence_suggests_a_project_without_attributing_the_message() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let case = crate::cases::NewCase {
            project_id: f.project,
            caption: "Synthetic notice",
            forum: None,
            jurisdiction: None,
            docket_number: Some("2:26-cv-01234"),
            judge: None,
            posture: "pending",
        };
        crate::cases::open_case(&f.db, &case).await.unwrap();
        let mut mail = inbound(
            f.firm,
            channel::EMAIL,
            "intake",
            "case-evidence",
            "other@example.test",
        );
        mail.body = "Case No. 2:26-cv-01234\nSee the notice.";
        let message = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &mail)
            .await
            .unwrap();
        crate::inbox_triage::stage_mailbox_review(
            &f.db,
            f.firm,
            message.message_id,
            Some(mail.external_address),
        )
        .await
        .unwrap();
        let proposal = crate::inbox_triage::find_for_message(&f.db, message.message_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(proposal.suggested_project_id, Some(f.project));
        assert_eq!(
            proposal.disposition,
            crate::inbox_triage::TriageDisposition::NeedsHuman
        );
        let conversation =
            pg_inbox::intake_detail_on(&f.pg, &f.db, f.owner, message.conversation_id)
                .await
                .unwrap()
                .conversation;
        assert_eq!(conversation.project_id, None);
    })
    .await;
}

#[tokio::test]
async fn an_exact_project_code_is_proposed_and_conflicting_evidence_is_not() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let other = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO project (id,code,name,status,brand,entity_id,firm_id)
             SELECT $1,'beta-matter','Beta Matter','open',brand,entity_id,firm_id
             FROM project WHERE id = $2",
        )
        .bind(other)
        .bind(f.project)
        .execute(f.pg.pool())
        .await
        .unwrap();
        let case = crate::cases::NewCase {
            project_id: other,
            caption: "Synthetic notice",
            forum: None,
            jurisdiction: None,
            docket_number: Some("2:26-cv-01234"),
            judge: None,
            posture: "pending",
        };
        crate::cases::open_case(&f.db, &case).await.unwrap();
        for (id, subject, body, expected, reason) in [
            (
                "subject",
                "Re: alpha-matter",
                "Hello.",
                Some(f.project),
                "exact code of one",
            ),
            (
                "tag",
                "Hello",
                "PROJECT: beta-matter",
                Some(other),
                "exact code of one",
            ),
            (
                "typo",
                "Hello",
                "PROJECT: beta-mater",
                None,
                "PROJECT tag is not",
            ),
            (
                "both",
                "alpha-matter, beta-matter",
                "Hello.",
                None,
                "several Project codes",
            ),
            (
                "conflict",
                "alpha-matter",
                "Case No. 2:26-cv-01234",
                None,
                "name different Projects",
            ),
        ] {
            let address = format!("{id}@example.test");
            let mut mail = inbound(f.firm, channel::EMAIL, "intake", id, &address);
            mail.subject = Some(subject);
            mail.body = body;
            let message = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &mail)
                .await
                .unwrap();
            crate::inbox_triage::stage_mailbox_review(
                &f.db,
                f.firm,
                message.message_id,
                Some(&address),
            )
            .await
            .unwrap();
            let proposal = crate::inbox_triage::find_for_message(&f.db, message.message_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(proposal.suggested_project_id, expected, "{id}");
            assert!(proposal.rationale.unwrap().contains(reason), "{id}");
            assert_eq!(
                proposal.disposition,
                crate::inbox_triage::TriageDisposition::NeedsHuman
            );
        }
    })
    .await;
}

#[tokio::test]
async fn firm_inbox_work_requires_the_teammate_to_have_intake_access() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        use crate::inbox::work::{update_work, WorkChange};

        sqlx::query(
            "INSERT INTO person_firm_role
                 (person_id, firm_id, membership, is_principal, intake_access)
             VALUES ($1, $2, 'lawyer', false, false)
             ON CONFLICT (person_id, firm_id) DO UPDATE
             SET membership = 'lawyer', is_principal = false, intake_access = false",
        )
        .bind(f.lawyer)
        .bind(f.firm)
        .execute(f.pg.pool())
        .await
        .unwrap();
        let mail = inbound(f.firm, channel::EMAIL, "intake", "work-owner", "sender@example.test");
        let message = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &mail).await.unwrap();
        let assign = || WorkChange::Assign { person_id: Some(f.lawyer) };
        assert!(matches!(
            update_work(f.owner, message.conversation_id, assign()).await,
            Err(InboxError::NotFound)
        ));
        sqlx::query(
            "UPDATE person_firm_role SET intake_access = true WHERE person_id = $1 AND firm_id = $2",
        )
        .bind(f.lawyer)
        .bind(f.firm)
        .execute(f.pg.pool())
        .await
        .unwrap();
        update_work(f.owner, message.conversation_id, assign()).await.unwrap();
        let detail = pg_inbox::intake_detail_on(&f.pg, &f.db, f.lawyer, message.conversation_id)
            .await
            .unwrap();
        assert_eq!(detail.conversation.work.owner, Some(f.lawyer));
    }).await;
}

#[tokio::test]
async fn inbox_copies_and_review_state_follow_the_receiving_mailbox() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        use crate::inbox::{mailboxes, work};
        sqlx::query(
            "INSERT INTO person_firm_role (person_id, firm_id, membership)
             SELECT person_id, $1, 'lawyer' FROM unnest($2::uuid[]) AS t(person_id)
             ON CONFLICT (person_id, firm_id) DO NOTHING",
        )
        .bind(f.firm)
        .bind([f.owner, f.lawyer].as_slice())
        .execute(f.pg.pool())
        .await
        .unwrap();
        sqlx::query("UPDATE person SET email_confirmed = true WHERE id = $1")
            .bind(f.owner)
            .execute(f.pg.pool())
            .await
            .unwrap();
        let personal =
            mailboxes::ensure_personal_mailbox(&f.db, f.owner, f.firm, "owner@example.com")
                .await
                .unwrap();
        let shared = create_and_check_group_route(&f).await;
        let mut email = inbound(
            f.firm,
            channel::EMAIL,
            "group@example.com",
            "same-original",
            "sender@example.com",
        );
        email.subject = Some("Payment confirmation");
        let (mine, group) = tokio::join!(
            pg_inbox::ingest_mailbox_on(&f.pg, &f.db, &email, personal.id, None, &[]),
            pg_inbox::ingest_mailbox_on(&f.pg, &f.db, &email, shared.id, None, &[]),
        );
        let mine = mine.unwrap();
        let group = group.unwrap();
        assert_ne!(mine.message_id, group.message_id);
        let group_replay = pg_inbox::ingest_mailbox_on(&f.pg, &f.db, &email, shared.id, None, &[])
            .await
            .unwrap();
        assert!(group_replay.deduped);
        assert_eq!(group.message_id, group_replay.message_id);
        assert!(
            pg_inbox::intake_detail_on(&f.pg, &f.db, f.lawyer, group.conversation_id)
                .await
                .is_err()
        );
        mailboxes::set_mailbox_grant(f.owner, shared.id, f.lawyer, None, true)
            .await
            .unwrap();
        let detail = pg_inbox::intake_detail_on(&f.pg, &f.db, f.lawyer, group.conversation_id)
            .await
            .unwrap();
        assert_eq!(
            detail.conversation.work.receipt_tags,
            ["Payment confirmation"]
        );
        assert!(detail.conversation.work.needs_review);
        assert!(
            pg_inbox::intake_detail_on(&f.pg, &f.db, f.lawyer, mine.conversation_id)
                .await
                .is_err()
        );

        let review_revision = check_shared_inbox_review(
            &f,
            &email,
            shared.id,
            group.conversation_id,
            detail.conversation.work.review_revision,
        )
        .await;

        mailboxes::set_mailbox_grant(f.owner, shared.id, f.lawyer, None, false)
            .await
            .unwrap();
        assert!(
            pg_inbox::readable_attachment_on(&f.pg, &f.db, f.lawyer, group.message_id)
                .await
                .is_err()
        );
        assert!(work::update_work(
            f.lawyer,
            group.conversation_id,
            work::WorkChange::Review {
                needs_review: false,
                revision: review_revision,
            }
        )
        .await
        .is_err());
    })
    .await;
}

async fn create_and_check_group_route(f: &Fixture) -> crate::inbox::mailboxes::Mailbox {
    use crate::inbox::mailboxes;

    let shared = mailboxes::create_shared_mailbox(
        f.owner,
        f.firm,
        "group@example.com",
        "group-inbound@example.test",
    )
    .await
    .unwrap();
    assert_eq!(
        mailboxes::shared_mailbox_for_envelope(&["group@example.com".into()])
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        mailboxes::shared_mailbox_for_envelope(&["group-inbound@example.test".into()])
            .await
            .unwrap(),
        Some(shared.clone())
    );
    shared
}

async fn check_shared_inbox_review(
    f: &Fixture,
    email: &IngestInbound<'_>,
    mailbox: Uuid,
    conversation: Uuid,
    initial_revision: i64,
) -> i64 {
    use crate::inbox::work;

    work::update_work(
        f.lawyer,
        conversation,
        work::WorkChange::Assign {
            person_id: Some(f.lawyer),
        },
    )
    .await
    .unwrap();
    work::update_work(
        f.lawyer,
        conversation,
        work::WorkChange::ReceiptTag {
            tag: "Payment confirmation".into(),
            enabled: false,
        },
    )
    .await
    .unwrap();
    work::update_work(
        f.lawyer,
        conversation,
        work::WorkChange::ReceiptTag {
            tag: "Receipt".into(),
            enabled: true,
        },
    )
    .await
    .unwrap();
    work::update_work(
        f.lawyer,
        conversation,
        work::WorkChange::Review {
            needs_review: false,
            revision: initial_revision,
        },
    )
    .await
    .unwrap();
    pg_inbox::ingest_mailbox_on(&f.pg, &f.db, email, mailbox, None, &[])
        .await
        .unwrap();
    let reviewed = pg_inbox::intake_detail_on(&f.pg, &f.db, f.lawyer, conversation)
        .await
        .unwrap();
    assert!(!reviewed.conversation.work.needs_review);
    let reply = inbound(
        f.firm,
        channel::EMAIL,
        "group@example.com",
        "late-reply",
        "sender@example.com",
    );
    let late = pg_inbox::ingest_mailbox_on(
        &f.pg,
        &f.db,
        &reply,
        mailbox,
        None,
        &["same-original".into()],
    )
    .await
    .unwrap();
    assert_eq!(late.conversation_id, conversation);
    let reviewed = pg_inbox::intake_detail_on(&f.pg, &f.db, f.lawyer, conversation)
        .await
        .unwrap();
    assert!(reviewed.conversation.work.needs_review);
    assert_eq!(reviewed.conversation.work.receipt_tags, ["Receipt"]);
    assert_eq!(reviewed.conversation.work.owner, Some(f.lawyer));
    assert!(work::update_work(
        f.lawyer,
        conversation,
        work::WorkChange::Review {
            needs_review: false,
            revision: initial_revision,
        },
    )
    .await
    .is_err());
    reviewed.conversation.work.review_revision
}

#[tokio::test]
async fn native_triage_assignment_respects_source_and_target_scope() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let saved = pg_inbox::ingest_inbound_on(
            &f.pg,
            &f.db,
            &inbound(
                f.firm,
                channel::EMAIL,
                "scope@example.com",
                "native-review-scope",
                "sender@example.com",
            ),
        )
        .await
        .unwrap();
        pg_inbox::assign_on(&f.pg, &f.db, f.owner, saved.conversation_id, f.project)
            .await
            .unwrap();
        let target = seed_project(
            &f.pg,
            &f.db,
            f.entity,
            f.firm,
            "review-target",
            "Synthetic Review Project",
        )
        .await;
        assert!(matches!(
            pg_inbox::assign_for_triage_review_on(
                &f.pg,
                &f.db,
                f.lawyer,
                saved.conversation_id,
                target
            )
            .await,
            Err(InboxError::Denied)
        ));
        projects::add_participation(
            &f.db,
            target,
            f.lawyer,
            projects::participation_for_role(Role::Lawyer),
        )
        .await
        .unwrap();
        projects::designate_dri(&f.db, f.project, f.owner, projects::DriSide::Lawyer)
            .await
            .unwrap();
        let source = projects::participation_for_person(&f.db, f.lawyer, f.project)
            .await
            .unwrap()
            .unwrap();
        projects::remove_participation(&f.db, source.id)
            .await
            .unwrap();
        assert!(matches!(
            pg_inbox::assign_for_triage_review_on(
                &f.pg,
                &f.db,
                f.lawyer,
                saved.conversation_id,
                target
            )
            .await,
            Err(InboxError::Denied)
        ));
        assert_eq!(
            pg_inbox::conversation_by_id_on(&f.pg, saved.conversation_id)
                .await
                .unwrap()
                .unwrap()
                .project_id,
            Some(f.project)
        );
        let admin = native_review_admin(&f).await;
        let assigned = pg_inbox::assign_for_triage_review_on(
            &f.pg,
            &f.db,
            admin,
            saved.conversation_id,
            target,
        )
        .await
        .unwrap();
        assert_eq!(assigned.to_project_id, target);
        assert!(matches!(
            pg_inbox::assign_on(&f.pg, &f.db, admin, saved.conversation_id, target).await,
            Err(InboxError::Denied)
        ));
        let detail = pg_inbox::intake_detail_on(&f.pg, &f.db, admin, saved.conversation_id)
            .await
            .unwrap();
        assert!(!detail.bodies_visible && detail.messages.is_empty());
    })
    .await;
}

async fn native_review_admin(f: &Fixture) -> Uuid {
    let admin = persons::create(
        &f.db,
        &NewPerson::with_role("synthetic reviewer", "reviewer@example.com", Role::Admin),
    )
    .await
    .unwrap();
    firms::add_membership(
        &f.db,
        &firms::NewPersonFirmRole {
            person_id: admin.id,
            firm_id: f.firm,
            membership: firms::FirmMembership::Admin,
            is_dri: false,
        },
    )
    .await
    .unwrap();
    admin.id
}

#[tokio::test]
async fn native_contact_link_preserves_a_persons_existing_number() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let original = format!("+{}", 15_555_550_125_u64);
        let incoming = format!("+{}", 15_555_550_126_u64);
        let account = format!("+{}", 15_550_100_000_u64);
        let contact = persons::create(
            &f.db,
            &NewPerson::with_role(
                "synthetic contact",
                "existing.contact@example.com",
                Role::Client,
            ),
        )
        .await
        .unwrap();
        persons::set_phone(&f.db, contact.id, Some(&original))
            .await
            .unwrap();
        let sms = pg_inbox::ingest_inbound_on(
            &f.pg,
            &f.db,
            &inbound(
                f.firm,
                channel::SMS,
                &account,
                "existing-contact-number",
                &incoming,
            ),
        )
        .await
        .unwrap();
        pg_inbox::link_contact_phone_on(&f.pg, &f.db, f.owner, sms.conversation_id, &contact.email)
            .await
            .unwrap();
        let saved = persons::find_by_id(&f.db, contact.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.phone.as_deref(), Some(original.as_str()));
        let phones = crate::person_phones::list_phones(&f.db, contact.id)
            .await
            .unwrap();
        assert_eq!(phones.len(), 2);
        assert!(phones.iter().any(|phone| phone.e164 == incoming));
        assert_eq!(
            persons::find_by_phone(&f.db, &incoming)
                .await
                .unwrap()
                .unwrap()
                .id,
            contact.id
        );
    })
    .await;
}

#[tokio::test]
async fn native_contact_link_records_confirmed_phone_and_conversation_identity() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let account = format!("+{}", 15_550_100_001_u64);
        let number = format!("+{}", 15_555_550_127_u64);
        let sms = pg_inbox::ingest_inbound_on(
            &f.pg,
            &f.db,
            &inbound(
                f.firm,
                channel::SMS,
                &account,
                "confirmed-contact-link",
                &number,
            ),
        )
        .await
        .unwrap();
        let contact = persons::create(
            &f.db,
            &NewPerson::with_role("synthetic contact", "confirmed@example.test", Role::Client),
        )
        .await
        .unwrap();
        pg_inbox::link_contact_phone_on(&f.pg, &f.db, f.owner, sms.conversation_id, &contact.email)
            .await
            .unwrap();
        assert_eq!(
            crate::person_phones::list_phones(&f.db, contact.id)
                .await
                .unwrap()
                .iter()
                .map(|phone| phone.e164.as_str())
                .collect::<Vec<_>>(),
            [number.as_str()]
        );
        assert_eq!(
            pg_inbox::conversation_by_id_on(&f.pg, sms.conversation_id)
                .await
                .unwrap()
                .unwrap()
                .person_id,
            Some(contact.id)
        );
    })
    .await;
}

#[tokio::test]
async fn native_voice_ingest_preserves_transcripts_and_provider_replay() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let provider_id = format!("synthetic-call-{}", Uuid::now_v7());
        let mut input = inbound(
            f.firm,
            channel::VOICE,
            "synthetic-receiving-account",
            &provider_id,
            "synthetic-caller",
        );
        input.visibility = Some("private");
        input.body = "Synthetic voice transcript.";
        let first = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &input)
            .await
            .unwrap();
        let replay = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &input)
            .await
            .unwrap();
        assert!(!first.deduped);
        assert!(replay.deduped);
        assert_eq!(first.conversation_id, replay.conversation_id);
        assert_eq!(first.message_id, replay.message_id);
        let saved_channel: String =
            sqlx::query_scalar("SELECT channel FROM inbox_conversation WHERE id=$1")
                .bind(first.conversation_id)
                .fetch_one(f.pg.pool())
                .await
                .unwrap();
        assert_eq!(saved_channel, channel::VOICE);
        let body: String = sqlx::query_scalar("SELECT body FROM message WHERE id=$1")
            .bind(first.message_id)
            .fetch_one(f.pg.pool())
            .await
            .unwrap();
        assert_eq!(body, input.body);
        assert_eq!(message_count(&f.pg).await, 1);
        assert_eq!(ingress_count(&f.pg).await, 1);
    })
    .await;
}

#[tokio::test]
async fn native_sms_requires_consent_and_reuses_the_private_thread() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let account = format!("+{}", 15_550_100_000_u64);
        let recipient = format!("+{}", 15_555_550_123_u64);
        let open = |actor, consent, body: &'static str| {
            let account = account.clone();
            let recipient = recipient.clone();
            let f = &f;
            async move {
                pg_inbox::open_sms_conversation_on(
                    &f.pg, &f.db, actor, f.firm, None, &account, &recipient, body, consent,
                )
                .await
            }
        };
        assert!(matches!(
            open(f.owner, false, "hello").await,
            Err(InboxError::Denied)
        ));
        assert!(matches!(
            open(f.lawyer, true, "hello").await,
            Err(InboxError::Denied)
        ));
        assert!(matches!(
            open(f.owner, true, "  ").await,
            Err(InboxError::Empty)
        ));
        assert_eq!(conversation_count(&f.pg).await, 0);
        let (conversation, first) = open(f.owner, true, " first text ").await.unwrap();
        let (again, second) = open(f.owner, true, "second text").await.unwrap();
        assert_eq!(again, conversation);
        assert_ne!(first, second);
        let row = pg_inbox::conversation_by_id_on(&f.pg, conversation)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.channel, channel::SMS);
        assert_eq!(row.external_address, recipient);
        assert!(row.matter_consent);
        let reply = pg_inbox::queue_sms_reply_on(&f.pg, &f.db, f.owner, conversation, " reply ")
            .await
            .unwrap();
        let message = pg_inbox::message_by_id_on(&f.pg, reply)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.body, "reply");
        assert_eq!(message.delivery_state, delivery::QUEUED);
        assert_eq!(message.direction, direction::OUTBOUND);
        assert!(matches!(
            pg_inbox::queue_sms_reply_on(&f.pg, &f.db, f.lawyer, conversation, "denied").await,
            Err(InboxError::Denied)
        ));
        for body in [String::new(), "x".repeat(crate::inbox::SMS_BODY_LIMIT + 1)] {
            assert!(matches!(
                pg_inbox::queue_sms_reply_on(&f.pg, &f.db, f.owner, conversation, &body).await,
                Err(InboxError::Empty)
            ));
        }
        let detail = pg_inbox::intake_detail_on(&f.pg, &f.db, f.owner, conversation)
            .await
            .unwrap();
        assert!(detail.can_sms_reply && detail.bodies_visible);
        assert_eq!(detail.messages.len(), 3);
        let listed = pg_inbox::list_intake_on(&f.pg, &f.db, f.owner)
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, conversation);
    })
    .await;
}

#[tokio::test]
async fn native_contact_link_is_idempotent_and_refuses_number_takeover() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let account = format!("+{}", 15_550_100_000_u64);
        let number = format!("+{}", 15_555_550_124_u64);
        let sms = pg_inbox::ingest_inbound_on(
            &f.pg,
            &f.db,
            &inbound(f.firm, channel::SMS, &account, "contact-link", &number),
        )
        .await
        .unwrap();
        let email = "synthetic.contact@example.com";
        let contact = persons::create(
            &f.db,
            &NewPerson::with_role("synthetic contact", email, Role::Client),
        )
        .await
        .unwrap();
        assert!(matches!(
            pg_inbox::link_contact_phone_on(&f.pg, &f.db, f.lawyer, sms.conversation_id, email)
                .await,
            Err(InboxError::Denied)
        ));
        assert!(matches!(
            pg_inbox::link_contact_phone_on(
                &f.pg,
                &f.db,
                f.owner,
                sms.conversation_id,
                "missing@example.com"
            )
            .await,
            Err(InboxError::Contact(_))
        ));
        let linked = pg_inbox::link_contact_phone_on(
            &f.pg,
            &f.db,
            f.owner,
            sms.conversation_id,
            " SYNTHETIC.CONTACT@example.com ",
        )
        .await
        .unwrap();
        assert_eq!(linked.person_id, contact.id);
        assert_eq!(
            crate::person_phones::list_phones(&f.db, contact.id)
                .await
                .unwrap()
                .iter()
                .map(|phone| phone.e164.as_str())
                .collect::<Vec<_>>(),
            [number.as_str()]
        );
        assert_eq!(
            pg_inbox::conversation_by_id_on(&f.pg, sms.conversation_id)
                .await
                .unwrap()
                .unwrap()
                .person_id,
            Some(contact.id)
        );
        let again =
            pg_inbox::link_contact_phone_on(&f.pg, &f.db, f.owner, sms.conversation_id, email)
                .await
                .unwrap();
        assert_eq!(again.person_id, contact.id);
        let rival = persons::create(
            &f.db,
            &NewPerson::with_role("synthetic rival", "rival@example.com", Role::Client),
        )
        .await
        .unwrap();
        assert!(matches!(
            pg_inbox::link_contact_phone_on(
                &f.pg,
                &f.db,
                f.owner,
                sms.conversation_id,
                &rival.email
            )
            .await,
            Err(InboxError::Contact(_))
        ));
        assert_eq!(
            persons::find_by_id(&f.db, contact.id)
                .await
                .unwrap()
                .unwrap()
                .phone
                .as_deref(),
            Some(number.as_str())
        );
        let detail = pg_inbox::intake_detail_on(&f.pg, &f.db, f.owner, sms.conversation_id)
            .await
            .unwrap();
        assert_eq!(detail.contact.unwrap().person_id, contact.id);
        assert_held_numbers_refuse_the_link(&f, &account, rival.id, email).await;
        assert_email_conversation_cannot_be_linked_as_phone(&f, email).await;
    })
    .await;
}

async fn assert_held_numbers_refuse_the_link(f: &Fixture, account: &str, rival: Uuid, email: &str) {
    for (suffix, structured) in [(125_u64, true), (126_u64, false)] {
        let held = format!("+{}", 15_555_550_000_u64 + suffix);
        let other = pg_inbox::ingest_inbound_on(
            &f.pg,
            &f.db,
            &inbound(
                f.firm,
                channel::SMS,
                account,
                &format!("held-{suffix}"),
                &held,
            ),
        )
        .await
        .unwrap();
        if structured {
            crate::person_phones::set_phone(
                &f.db,
                rival,
                &held,
                crate::person_phones::PhoneLabel::Mobile,
                false,
            )
            .await
            .unwrap();
        } else {
            persons::set_phone(&f.db, rival, Some(&held)).await.unwrap();
        }
        assert!(matches!(
            pg_inbox::link_contact_phone_on(&f.pg, &f.db, f.owner, other.conversation_id, email)
                .await,
            Err(InboxError::Contact(_))
        ));
    }
}

async fn assert_email_conversation_cannot_be_linked_as_phone(f: &Fixture, email: &str) {
    let email_thread = pg_inbox::ingest_inbound_on(
        &f.pg,
        &f.db,
        &inbound(f.firm, channel::EMAIL, "mailbox", "email-not-sms", email),
    )
    .await
    .unwrap();
    assert!(matches!(
        pg_inbox::link_contact_phone_on(&f.pg, &f.db, f.owner, email_thread.conversation_id, email)
            .await,
        Err(InboxError::Denied)
    ));
    assert!(matches!(
        pg_inbox::queue_sms_reply_on(&f.pg, &f.db, f.owner, email_thread.conversation_id, "text")
            .await,
        Err(InboxError::Denied)
    ));
}

// Builds the full cross-store world: PostgreSQL schema plus reference rows
// and the mem-Surreal firm/project/participation graph.
#[allow(clippy::too_many_lines)]
async fn fixture() -> Fixture {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    crate::postgres::fixtures::activate_application(&pg).await;
    let db = ApplicationStore::from(pg.clone());
    let owner = Uuid::new_v4();
    let lawyer = Uuid::new_v4();
    let firm = Uuid::new_v4();
    let project = Uuid::new_v4();

    let jurisdiction = Uuid::new_v4();
    let entity_type = Uuid::new_v4();
    let entity = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO jurisdiction (id,name,code) VALUES ($1,'Synthetic Jurisdiction','TST')",
    )
    .bind(jurisdiction)
    .execute(&pg.0)
    .await
    .unwrap();
    sqlx::query("INSERT INTO entity_type (id,name) VALUES ($1,'Synthetic Entity')")
        .bind(entity_type)
        .execute(&pg.0)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO entity (id,name,entity_type_id,jurisdiction_id) VALUES ($1,'Synthetic Entity',$2,$3)",
    )
    .bind(entity)
    .bind(entity_type)
    .bind(jurisdiction)
    .execute(&pg.0)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO firm (id,name,slug,status,entity_id) VALUES ($1,'Practice','practice','active',$2)",
    )
    .bind(firm)
    .bind(entity)
    .execute(&pg.0)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person (id,name,email,role) VALUES ($1,'Owner','owner@example.com','owner')",
    )
    .bind(owner)
    .execute(&pg.0)
    .await
    .unwrap();
    sqlx::query("INSERT INTO person (id,name,email,role) VALUES ($1,'Lawyer','lawyer@example.com','lawyer')")
        .bind(lawyer)
        .execute(&pg.0)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO brand (name, brand_key, firm_id) VALUES ('Synthetic Firm Brand', 'neon', $1)",
    )
    .bind(firm)
    .execute(pg.pool())
    .await
    .unwrap();
    sqlx::query("INSERT INTO firm_brand (firm_id, brand_key) VALUES ($1, 'neon')")
        .bind(firm)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO project (id,code,name,status,brand,entity_id,firm_id) VALUES ($1,'alpha-matter','Alpha Matter','open','neon',$2,$3)",
    )
    .bind(project)
    .bind(entity)
    .bind(firm)
    .execute(&pg.0)
    .await
    .unwrap();

    PostgresDb::with_test_db(pg.clone(), async {
        projects::designate_dri(&db, project, lawyer, projects::DriSide::Lawyer)
            .await
            .unwrap();
    })
    .await;

    Fixture {
        pg,
        db,
        firm,
        owner,
        lawyer,
        project,
        entity,
    }
}

/// A second Project under the fixture's Firm for re-attribution.
async fn seed_project(
    pg: &PostgresDb,
    _db: &ApplicationStore,
    entity: Uuid,
    firm: Uuid,
    code: &str,
    name: &str,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO project (code,name,status,brand,entity_id,firm_id)
         VALUES ($1,$2,'open','neon',$3,$4) RETURNING id",
    )
    .bind(code)
    .bind(name)
    .bind(entity)
    .bind(firm)
    .fetch_one(pg.pool())
    .await
    .unwrap()
}

fn inbound<'a>(
    firm: Uuid,
    channel_name: &'a str,
    account: &'a str,
    provider_message_id: &'a str,
    address: &'a str,
) -> IngestInbound<'a> {
    IngestInbound {
        firm_id: firm,
        project_id: None,
        brand_key: None,
        interaction_type: None,
        provider_post_id: None,
        parent_provider_message_id: None,
        visibility: None,
        channel: channel_name,
        provider_account: account,
        provider_message_id,
        provider_thread_ref: None,
        external_address: address,
        external_name: Some("Sender"),
        subject: Some("Question"),
        body: "Hello from outside.",
        source_page: Some("mailbox"),
        source_channel: Some(channel_name),
        matter_consent: true,
        promotional_opt_in: false,
        email_conversation_id: None,
        attachments: Vec::new(),
        occurred_at: "2026-09-27T00:00:00Z",
        raw_storage_key: None,
    }
}

async fn seed_mailbox_preview(f: &Fixture) -> (Vec<Uuid>, Option<Uuid>) {
    sqlx::query(
        "INSERT INTO brand (name,brand_key,firm_id) VALUES ('Preview Brand','preview-brand',$1)",
    )
    .bind(f.firm)
    .execute(f.pg.pool())
    .await
    .unwrap();
    sqlx::query("INSERT INTO firm_brand (firm_id,brand_key) VALUES ($1,'preview-brand')")
        .bind(f.firm)
        .execute(f.pg.pool())
        .await
        .unwrap();
    let mut selected = Vec::new();
    let mut unbranded = None;
    for (message, brand, account, channel_name) in [
        (
            "first",
            Some("preview-brand"),
            "bound-mailbox",
            channel::EMAIL,
        ),
        (
            "second",
            Some("preview-brand"),
            "bound-mailbox",
            channel::EMAIL,
        ),
        (
            "trashed",
            Some("preview-brand"),
            "bound-mailbox",
            channel::EMAIL,
        ),
        (
            "other-mailbox",
            Some("preview-brand"),
            "other-mailbox",
            channel::EMAIL,
        ),
        (
            "other-brand",
            Some("other-brand"),
            "bound-mailbox",
            channel::EMAIL,
        ),
        ("unknown-brand", None, "bound-mailbox", channel::EMAIL),
        ("lawyer-intake", None, "bound-mailbox", channel::EMAIL),
        (
            "other-channel",
            Some("preview-brand"),
            "bound-mailbox",
            channel::SMS,
        ),
    ] {
        let address = format!("{message}@example.test");
        let mut input = inbound(f.firm, channel_name, account, message, &address);
        input.brand_key = brand;
        if message == "unknown-brand" {
            input.source_channel = None;
        }
        let ingested = pg_inbox::ingest_message_on(&f.pg, direction::INBOUND, None, None, &input)
            .await
            .unwrap();
        match message {
            "first" | "second" => selected.push(ingested.message_id),
            "lawyer-intake" => unbranded = Some(ingested.message_id),
            "trashed" => {
                sqlx::query("UPDATE inbox_conversation SET trashed_at = now() WHERE id = $1")
                    .bind(ingested.conversation_id)
                    .execute(f.pg.pool())
                    .await
                    .unwrap();
            }
            _ => {}
        }
    }
    sqlx::query("UPDATE message SET inserted_at = now() WHERE id = ANY($1)")
        .bind(&selected)
        .execute(f.pg.pool())
        .await
        .unwrap();
    selected.sort_unstable();

    (selected, unbranded)
}

#[tokio::test]
async fn mailbox_preview_reads_only_its_configured_firm_brand_and_account() {
    with_native_fi_fixture(assert_mailbox_preview_scope).await;
}

async fn assert_mailbox_preview_scope(f: Fixture) {
    let (selected, unbranded) = seed_mailbox_preview(&f).await;
    let page = |actor_id, firm_id, after| {
        pg_inbox::unprocessed_inbox_scoped_on(
            &f.pg,
            actor_id,
            None,
            Some(pg_inbox::MailboxPreviewPage {
                actor_id,
                firm_id,
                brand_key: "preview-brand",
                provider_account: "bound-mailbox",
                includes_unbranded_intake: false,
                page: pg_inbox::AssignmentPreviewPage { after, limit: 1 },
            }),
            None,
        )
    };
    let first = page(f.owner, f.firm, None).await.unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].id, selected[0]);
    let second = page(f.owner, f.firm, Some((first[0].inserted_at, first[0].id)))
        .await
        .unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].id, selected[1]);
    assert_eq!(first[0].inserted_at, second[0].inserted_at);
    let last = page(f.owner, f.firm, Some((second[0].inserted_at, second[0].id)))
        .await
        .unwrap();
    assert!(last.is_empty());
    assert!(page(f.owner, Uuid::new_v4(), None)
        .await
        .unwrap()
        .is_empty());

    assert!(page(f.lawyer, f.firm, None).await.unwrap().is_empty());
    sqlx::query(
        "INSERT INTO person_firm_role (person_id,firm_id,membership) VALUES ($1,$2,'lawyer')",
    )
    .bind(f.lawyer)
    .bind(f.firm)
    .execute(f.pg.pool())
    .await
    .unwrap();
    // Membership alone reaches no intake; a firm admin's grant does (security review S9/S11).
    assert!(page(f.lawyer, f.firm, None).await.unwrap().is_empty());
    crate::firm_membership_records::grant_intake_for_test(f.lawyer, f.firm, true).await;
    assert_eq!(
        page(f.lawyer, f.firm, None).await.unwrap()[0].id,
        selected[0]
    );

    sqlx::query("DELETE FROM firm_brand WHERE firm_id = $1 AND brand_key = 'preview-brand'")
        .bind(f.firm)
        .execute(f.pg.pool())
        .await
        .unwrap();
    assert!(page(f.owner, f.firm, None).await.unwrap().is_empty());

    sqlx::query("INSERT INTO firm_brand (firm_id,brand_key) VALUES ($1,'preview-brand')")
        .bind(f.firm)
        .execute(f.pg.pool())
        .await
        .unwrap();
    let mailbox_scope = crate::inbox::MailboxPreviewScope::new(
        f.firm,
        "preview-brand".into(),
        "bound-mailbox".into(),
        Some((f.firm, "bound-mailbox")),
    );
    let linked_intake = pg_inbox::unprocessed_inbox_scoped_on(
        &f.pg,
        f.owner,
        None,
        Some(pg_inbox::MailboxPreviewPage {
            actor_id: f.owner,
            firm_id: mailbox_scope.firm_id,
            brand_key: &mailbox_scope.brand_key,
            provider_account: &mailbox_scope.provider_account,
            includes_unbranded_intake: mailbox_scope.includes_unbranded_intake,
            page: pg_inbox::AssignmentPreviewPage {
                after: None,
                limit: 10,
            },
        }),
        None,
    )
    .await
    .unwrap();
    assert_eq!(linked_intake.len(), 3);
    assert!(linked_intake.iter().any(|row| Some(row.id) == unbranded));
    let through_scope = mailbox_scope.unprocessed(f.owner, None, 10).await.unwrap();
    assert_eq!(
        through_scope.iter().map(|row| row.id).collect::<Vec<_>>(),
        linked_intake.iter().map(|row| row.id).collect::<Vec<_>>()
    );

    let regular_queue = pg_inbox::unprocessed_inbox_on(&f.pg, f.owner, Some(&[f.firm]))
        .await
        .unwrap();
    assert_eq!(regular_queue.len(), 8);
}

#[tokio::test]
async fn interactive_assignment_preview_pages_unassigned_email_in_visible_firms() {
    with_native_fi_fixture(assert_interactive_preview_page).await;
}

async fn assert_interactive_preview_page(f: Fixture) {
    let (selected, _) = seed_mailbox_preview(&f).await;
    let time = chrono::Utc::now();
    // Put excluded rows before the cursor boundary so applying LIMIT before
    // the channel and assignment predicates would give a different page.
    sqlx::query("UPDATE message SET inserted_at = $1::timestamptz - interval '1 second'")
        .bind(time)
        .execute(f.pg.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE message SET inserted_at = $1 WHERE id = ANY($2)")
        .bind(time)
        .bind(&selected)
        .execute(f.pg.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE inbox_conversation SET project_id = $1
         WHERE id IN (SELECT conversation_id FROM message WHERE id <> ALL($2))
           AND channel = 'email'",
    )
    .bind(f.project)
    .bind(&selected)
    .execute(f.pg.pool())
    .await
    .unwrap();
    let page = |actor, after| crate::inbox::unprocessed_assignment_page(&f.db, actor, after, 1);
    let first = page(f.owner, None).await.unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].id, selected[0]);
    let second = page(f.owner, Some((first[0].inserted_at, first[0].id)))
        .await
        .unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].id, selected[1]);
    assert_eq!(second[0].inserted_at, first[0].inserted_at);
    assert!(page(f.owner, Some((second[0].inserted_at, second[0].id)))
        .await
        .unwrap()
        .is_empty());
    assert!(page(f.lawyer, None).await.unwrap().is_empty());
    sqlx::query(
        "INSERT INTO person_firm_role (person_id,firm_id,membership) VALUES ($1,$2,'lawyer')",
    )
    .bind(f.lawyer)
    .bind(f.firm)
    .execute(f.pg.pool())
    .await
    .unwrap();
    // Membership alone reaches no intake; a firm admin's grant does (security review S9/S11).
    assert!(page(f.lawyer, None).await.unwrap().is_empty());
    crate::firm_membership_records::grant_intake_for_test(f.lawyer, f.firm, true).await;
    assert_eq!(page(f.lawyer, None).await.unwrap()[0].id, selected[0]);
}

fn inbound_with<'a>(
    base: &IngestInbound<'a>,
    thread_ref: Option<&'a str>,
    address: &'a str,
    provider_message_id: &'a str,
) -> IngestInbound<'a> {
    IngestInbound {
        provider_thread_ref: thread_ref,
        external_address: address,
        provider_message_id,
        ..base.clone()
    }
}

async fn message_count(pg: &PostgresDb) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM message")
        .fetch_one(&pg.0)
        .await
        .unwrap()
}

async fn conversation_count(pg: &PostgresDb) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM inbox_conversation")
        .fetch_one(&pg.0)
        .await
        .unwrap()
}

async fn ingress_count(pg: &PostgresDb) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM inbox_ingress")
        .fetch_one(&pg.0)
        .await
        .unwrap()
}

/// AC: the PostgreSQL ingest door persists the alias-resolved sender
/// Person — primary first, then any `person_mailbox` claim — with the
/// lawyer-tier guard applied on both legs.
#[tokio::test]
async fn ingest_persists_the_alias_resolved_sender_person() {
    with_native_fi_fixture(assert_alias_resolved_sender_person).await;
}

async fn assert_alias_resolved_sender_person(f: Fixture) {
    let client = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO person (id,name,email,role) VALUES ($1,'Client','client@example.com','client')",
    )
    .bind(client)
    .execute(&f.pg.0)
    .await
    .unwrap();
    sqlx::query("INSERT INTO person_mailbox (id,person_id) VALUES ('client-alias@example.com',$1)")
        .bind(client)
        .execute(&f.pg.0)
        .await
        .unwrap();

    let alias_mail = inbound(
        f.firm,
        channel::EMAIL,
        "fixture-account",
        "pg-alias-sender",
        "client-alias@example.com",
    );
    let saved = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &alias_mail)
        .await
        .unwrap();
    // The PG ingest persists the association in PostgreSQL; the direct PG
    // read asserts that persistence without depending on the deployment's
    // inbox-authority switch (unset here, so the surreal surface reads a
    // lane this ingest never writes).
    let conversation = pg_inbox::conversation_by_id_on(&f.pg, saved.conversation_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(conversation.person_id, Some(client));

    // A lawyer-tier sender never links, even when the address resolves.
    let lawyer_mail = inbound(
        f.firm,
        channel::EMAIL,
        "fixture-account",
        "pg-lawyer-sender",
        "lawyer@example.test",
    );
    let saved = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &lawyer_mail)
        .await
        .unwrap();
    let conversation = pg_inbox::conversation_by_id_on(&f.pg, saved.conversation_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(conversation.person_id, None);

    let clerk = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO person (id,name,email,role) VALUES ($1,'Clerk','clerk@example.com','clerk')",
    )
    .bind(clerk)
    .execute(&f.pg.0)
    .await
    .unwrap();
    let clerk_mail = inbound(
        f.firm,
        channel::EMAIL,
        "fixture-account",
        "pg-clerk-sender",
        "clerk@example.com",
    );
    let saved = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &clerk_mail)
        .await
        .unwrap();
    let conversation = pg_inbox::conversation_by_id_on(&f.pg, saved.conversation_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(conversation.person_id, None);
}

/// AC2: concurrent deliveries of the same provider id converge on one
/// message; the losers report the winner's ids as deduped, and no orphan
/// conversation or second ingress row survives.
#[tokio::test]
async fn concurrent_replays_dedup_race_safely() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let pg = Arc::new(fixture.pg);
        let db = fixture.db;
        let inbound = inbound(
            fixture.firm,
            channel::EMAIL,
            "nick@neonlaw.com",
            "msg-1",
            "sender@example.com",
        );

        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..8 {
            let pg = pg.clone();
            let db = db.clone();
            let inbound = inbound.clone();
            tasks.spawn(async move {
                pg_inbox::ingest_inbound_on(&pg, &db, &inbound)
                    .await
                    .expect("ingest")
            });
        }
        let mut results = Vec::new();
        while let Some(result) = tasks.join_next().await {
            results.push(result.unwrap());
        }

        let deduped = results.iter().filter(|ingested| ingested.deduped).count();
        assert_eq!(deduped, 7, "exactly one delivery wins; others dedup");
        let first = &results[0];
        assert!(results
            .iter()
            .all(|ingested| ingested.message_id == first.message_id));
        assert!(results
            .iter()
            .all(|ingested| ingested.conversation_id == first.conversation_id));
        assert_eq!(message_count(&pg).await, 1);
        assert_eq!(conversation_count(&pg).await, 1);
        assert_eq!(ingress_count(&pg).await, 1);
    })
    .await;
}

/// AC2: threading follows the partition key exactly — the counterparty
/// address and provider thread reference split conversations; nothing else
/// does.
#[tokio::test]
async fn threading_partitions_by_the_surreal_key() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let base = inbound(
            fixture.firm,
            channel::EMAIL,
            "nick@neonlaw.com",
            "msg-1",
            "sender@example.com",
        );

        let first = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &base)
            .await
            .unwrap();
        let replay = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &base)
            .await
            .unwrap();
        assert!(replay.deduped);
        assert_eq!(replay.conversation_id, first.conversation_id);

        // Same account and thread, different counterparty: a new conversation.
        let other_party = inbound_with(&base, None, "someone-else@example.com", "msg-2");
        let second = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &other_party)
            .await
            .unwrap();
        assert!(!second.deduped);
        assert_ne!(second.conversation_id, first.conversation_id);

        // Same counterparty, different thread reference: a new conversation.
        let other_thread = inbound_with(&base, Some("thread-9"), "sender@example.com", "msg-3");
        let third = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &other_thread)
            .await
            .unwrap();
        assert!(!third.deduped);
        assert_ne!(third.conversation_id, first.conversation_id);

        // Same counterparty and thread reference: threaded together.
        let same_thread = inbound_with(&base, Some("thread-9"), "sender@example.com", "msg-4");
        let fourth = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &same_thread)
            .await
            .unwrap();
        assert_eq!(fourth.conversation_id, third.conversation_id);
        assert_eq!(conversation_count(&fixture.pg).await, 3);
        assert_eq!(message_count(&fixture.pg).await, 4);

        // A reply names its parent message, and the first delivery to carry an email conversation links it.
        let email_conversation = Uuid::new_v4();
        sqlx::query("INSERT INTO email_conversation (id,token,external_email,subject,status,firm_id,inserted_at,updated_at) VALUES ($1,$2,'sender@example.com','Question','open',$3,now(),now())")
            .bind(email_conversation)
            .bind(format!("token-{email_conversation}"))
            .bind(fixture.firm)
            .execute(&fixture.pg.0)
            .await
            .unwrap();
        let threaded_reply = IngestInbound {
            parent_provider_message_id: Some("msg-3"),
            email_conversation_id: Some(email_conversation),
            ..inbound_with(&base, Some("thread-9"), "sender@example.com", "msg-5")
        };
        let fifth = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &threaded_reply)
            .await
            .unwrap();
        assert_eq!(fifth.conversation_id, third.conversation_id);
        let parent: Option<Uuid> =
            sqlx::query_scalar("SELECT parent_message_id FROM message WHERE id=$1")
                .bind(fifth.message_id)
                .fetch_one(&fixture.pg.0)
                .await
                .unwrap();
        assert_eq!(parent, Some(third.message_id));
        let linked: Option<Uuid> =
            sqlx::query_scalar("SELECT email_conversation_id FROM inbox_conversation WHERE id=$1")
                .bind(third.conversation_id)
                .fetch_one(&fixture.pg.0)
                .await
                .unwrap();
        assert_eq!(linked, Some(email_conversation));

        // A later reply finds the link in place, and may name a parent never received.
        let orphan_reply = IngestInbound {
            parent_provider_message_id: Some("msg-never-received"),
            email_conversation_id: Some(email_conversation),
            ..inbound_with(&base, Some("thread-9"), "sender@example.com", "msg-6")
        };
        let sixth = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &orphan_reply)
            .await
            .unwrap();
        assert_eq!(sixth.conversation_id, third.conversation_id);
        let parent: Option<Uuid> =
            sqlx::query_scalar("SELECT parent_message_id FROM message WHERE id=$1")
                .bind(sixth.message_id)
                .fetch_one(&fixture.pg.0)
                .await
                .unwrap();
        assert_eq!(parent, None);
    })
    .await;
}

/// LAW-262: email threading follows the RFC 5322 reference chain and the
/// provider thread id across senders, within one Project only.
#[tokio::test]
async fn threaded_ingest_joins_referenced_conversations_within_the_project() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let other_project = seed_project(
            &fixture.pg,
            &fixture.db,
            fixture.entity,
            fixture.firm,
            "beta-matter",
            "Beta Matter",
        )
        .await;
        let mut root = inbound(
            fixture.firm,
            channel::EMAIL,
            "nick@neonlaw.com",
            "root@example.com",
            "client@example.com",
        );
        root.project_id = Some(fixture.project);
        let first = pg_inbox::ingest_threaded_on(&fixture.pg, &fixture.db, &root, Some(&[]))
            .await
            .unwrap();

        // The Firm's reply: another sender, In-Reply-To names the root.
        let reply = inbound_with(&root, None, "lawyer@firm.example", "reply@firm.example");
        let refs = ["root@example.com".to_string()];
        let joined = pg_inbox::ingest_threaded_on(&fixture.pg, &fixture.db, &reply, Some(&refs))
            .await
            .unwrap();
        assert!(!joined.deduped);
        assert_eq!(joined.conversation_id, first.conversation_id);
        let redelivered =
            pg_inbox::ingest_threaded_on(&fixture.pg, &fixture.db, &reply, Some(&refs))
                .await
                .unwrap();
        assert!(redelivered.deduped);
        assert_eq!(redelivered.message_id, joined.message_id);

        // An unknown nearest ancestor falls through to an older known one.
        let later = inbound_with(
            &root,
            None,
            "cocounsel@other.example",
            "later@other.example",
        );
        let chain = [
            "never-ingested@other.example".to_string(),
            "reply@firm.example".to_string(),
        ];
        let chained = pg_inbox::ingest_threaded_on(&fixture.pg, &fixture.db, &later, Some(&chain))
            .await
            .unwrap();
        assert_eq!(chained.conversation_id, first.conversation_id);

        // The same reference from another Project starts its own Conversation.
        let mut elsewhere =
            inbound_with(&root, None, "lawyer@firm.example", "elsewhere@firm.example");
        elsewhere.project_id = Some(other_project);
        let scoped =
            pg_inbox::ingest_threaded_on(&fixture.pg, &fixture.db, &elsewhere, Some(&refs))
                .await
                .unwrap();
        assert_ne!(scoped.conversation_id, first.conversation_id);

        // No matching reference and a new sender: a new Conversation.
        let unrelated = inbound_with(&root, None, "stranger@example.com", "unrelated@example.com");
        let unknown = ["other-thread@example.com".to_string()];
        let fresh =
            pg_inbox::ingest_threaded_on(&fixture.pg, &fixture.db, &unrelated, Some(&unknown))
                .await
                .unwrap();
        assert_ne!(fresh.conversation_id, first.conversation_id);

        // A shared provider thread id joins across senders without references.
        let gmail_one = inbound_with(
            &root,
            Some("gmail:179"),
            "a@example.com",
            "gm-1@example.com",
        );
        let gmail_two = inbound_with(
            &root,
            Some("gmail:179"),
            "b@example.com",
            "gm-2@example.com",
        );
        let one = pg_inbox::ingest_threaded_on(&fixture.pg, &fixture.db, &gmail_one, Some(&[]))
            .await
            .unwrap();
        let two = pg_inbox::ingest_threaded_on(&fixture.pg, &fixture.db, &gmail_two, Some(&[]))
            .await
            .unwrap();
        assert_eq!(one.conversation_id, two.conversation_id);
    })
    .await;
}

/// Sequential replay of an imported payload is a no-op that reports the
/// existing ids — LAW-238's idempotent import contract.
#[tokio::test]
async fn replay_reports_existing_ids_and_exits_clean() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let inbound = inbound(
            fixture.firm,
            channel::EMAIL,
            "nick@neonlaw.com",
            "msg-1",
            "sender@example.com",
        );
        let first = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &inbound)
            .await
            .unwrap();
        let second = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &inbound)
            .await
            .unwrap();
        assert!(second.deduped);
        assert_eq!(second.message_id, first.message_id);
        assert_eq!(second.conversation_id, first.conversation_id);
        assert_eq!(message_count(&fixture.pg).await, 1);
    })
    .await;
}

/// AC4 seed: a lawyer-sent import ingests as `outbound` with the author set,
/// and historical outbound mail is never dispatched.
#[tokio::test]
async fn lawyer_sent_imports_ingest_outbound_with_author() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let ingested = pg_inbox::ingest_message_on(
            &fixture.pg,
            direction::OUTBOUND,
            Some(fixture.owner),
            None,
            &inbound(
                fixture.firm,
                channel::EMAIL,
                "nick@neonlaw.com",
                "sent-1",
                "client@example.com",
            ),
        )
        .await
        .unwrap();
        let message = crate::postgres::inbox::message_by_id_on(&fixture.pg, ingested.message_id)
            .await
            .unwrap()
            .expect("message row");
        assert_eq!(message.direction, direction::OUTBOUND);
        assert_eq!(message.author_person_id, Some(fixture.owner));
        assert_eq!(message.delivery_state, delivery::RECEIVED);

        // Dispatching the queue does not resend historical imports.
        let report = crate::postgres::inbox::dispatch_queued_on(
            &fixture.pg,
            &fixture.db,
            &NoTransport,
            None,
        )
        .await
        .unwrap();
        assert_eq!(report.submitted, 0);
        assert_eq!(report.failed, 0);
        assert_eq!(report.suppressed, 0);
    })
    .await;
}

/// AC7 seed: attribution projects each message as an email Communication with
/// `source_ref = inbox:{message-id}`, re-attribution moves the rows, and a
/// second projection is a dedup no-op.
#[tokio::test]
async fn attribution_projects_moves_and_dedups() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let ingested = pg_inbox::ingest_inbound_on(
            &fixture.pg,
            &fixture.db,
            &inbound(
                fixture.firm,
                channel::EMAIL,
                "nick@neonlaw.com",
                "msg-1",
                "sender@example.com",
            ),
        )
        .await
        .unwrap();

        let assignment = pg_inbox::assign_on(
            &fixture.pg,
            &fixture.db,
            fixture.owner,
            ingested.conversation_id,
            fixture.project,
        )
        .await
        .unwrap();
        assert_eq!(assignment.to_project_id, fixture.project);

        let communications = crate::communications::for_project(&fixture.db, fixture.project)
            .await
            .unwrap();
        assert_eq!(communications.len(), 1, "one projected Communication");
        assert_eq!(
            communications[0].channel,
            crate::communications::channel::EMAIL_INBOUND
        );
        assert_eq!(
            communications[0].source_ref.as_deref(),
            Some(format!("inbox:{}", ingested.message_id).as_str())
        );

        // Re-attribution moves the row; a repeated projection does not duplicate.
        let other_project = seed_project(
            &fixture.pg,
            &fixture.db,
            fixture.entity,
            fixture.firm,
            "beta-matter",
            "Beta Matter",
        )
        .await;
        pg_inbox::assign_on(
            &fixture.pg,
            &fixture.db,
            fixture.owner,
            ingested.conversation_id,
            other_project,
        )
        .await
        .unwrap();
        let moved = crate::communications::for_project(&fixture.db, other_project)
            .await
            .unwrap();
        assert_eq!(moved.len(), 1);
        assert!(
            crate::communications::for_project(&fixture.db, fixture.project)
                .await
                .unwrap()
                .is_empty()
        );
    })
    .await;
}

/// AC3 + AC5 seed: a token-less .eml walks the real adapter → ingest seam,
/// replays deduped via the scoped digest, and leaves one row. The digest
/// identity — not a native Message-ID — is what carries idempotency here.
#[tokio::test]
async fn email_import_survives_replay_without_a_message_id() {
    use crate::inbox_import::{EmailAdapter, ImportSource as _};

    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        // No Message-ID header: the digest fallback is the only identity.
        let raw = b"From: Clerk <clerk@court.example>\r\n\
                To: nick@neonlaw.com\r\n\
                Subject: Re: discovery schedule\r\n\
                Date: Tue, 28 Oct 2026 14:03:00 +0000\r\n\
                \r\n\
                The schedule is entered.";

        let mut first = None::<crate::inbox::IngestedInbound>;
        for _ in 0..2 {
            let parsed = EmailAdapter
                .parse("nick@neonlaw.com", raw)
                .expect("token-less email parses");
            assert_eq!(parsed.len(), 1);
            let ingest = crate::inbox_import::import_message_to_ingest(
                &parsed[0],
                fixture.firm,
                "nick@neonlaw.com",
            );
            let ingested =
                pg_inbox::ingest_message_on(&fixture.pg, direction::INBOUND, None, None, &ingest)
                    .await
                    .unwrap();
            if let Some(first) = first {
                assert!(ingested.deduped, "the replay dedups");
                assert_eq!(ingested.message_id, first.message_id);
                assert_eq!(ingested.conversation_id, first.conversation_id);
            }
            first = Some(ingested);
        }
        assert_eq!(message_count(&fixture.pg).await, 1);
        assert_eq!(conversation_count(&fixture.pg).await, 1);
    })
    .await;
}

/// AC3 (CSV) + AC9 store half: a LinkedIn export threads into one
/// Conversation per CONVERSATION ID, replaying the same export dedups every
/// row, and the member's own row lands `outbound` with the author set.
#[tokio::test]
async fn linkedin_import_threads_one_conversation_per_export_thread() {
    use crate::inbox_import::{ImportSource as _, LinkedInAdapter};

    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
    let csv = "CONVERSATION ID,FROM,SENDER PROFILE URL,TO,DATE,SUBJECT,CONTENT\r\n\
               conv-1,Jordan Cliente,https://linkedin.com/in/jordan,Me,2026-10-29 10:00:00 UTC,,Can we talk about the retainer?\r\n\
               conv-1,Me,https://linkedin.com/in/me,Jordan Cliente,2026-10-29 11:00:00 UTC,,Of course - Tuesday works.\r\n\
               conv-2,Payee Recruiter,https://linkedin.com/in/recruiter,Me,2026-10-28 09:30:00 UTC,,Role opening\r\n";
    let mailbox = "https://linkedin.com/in/me";

    let mut thread_conversation_id = None;
    let mut replay_ids = None::<Vec<crate::inbox::IngestedInbound>>;
    for _ in 0..2 {
        let parsed = LinkedInAdapter
            .parse(mailbox, csv.as_bytes())
            .expect("export parses");
        assert_eq!(parsed.len(), 3);
        let mut pass = Vec::new();
        for message in &parsed {
            // The member's own rows are lawyer-sent; the door resolves the
            // mailbox owner's Person for them.
            let (direction_value, author) =
                if message.direction == crate::inbox_import::Direction::Outbound {
                    (direction::OUTBOUND, Some(fixture.owner))
                } else {
                    (direction::INBOUND, None)
                };
            let ingest =
                crate::inbox_import::import_message_to_ingest(message, fixture.firm, mailbox);
            let ingested =
                pg_inbox::ingest_message_on(&fixture.pg, direction_value, author, None, &ingest)
                    .await
                    .unwrap();
            pass.push(ingested);
            // The conv-1 thread holds the pair this test projects later; the
            // inbound member of the pair is the first row of the thread.
            if message.provider_thread_ref.as_deref() == Some("conv-1")
                && message.direction == crate::inbox_import::Direction::Inbound
            {
                thread_conversation_id = Some(ingested.conversation_id);
            }
        }
        if let Some(first) = &replay_ids {
            for (first, replayed) in first.iter().zip(&pass) {
                assert!(replayed.deduped, "replayed export dedups");
                assert_eq!(replayed.message_id, first.message_id);
            }
        }
        replay_ids = Some(pass);
    }
    // Two CONVERSATION IDs → exactly two Conversations, three Messages.
    assert_eq!(conversation_count(&fixture.pg).await, 2);
    assert_eq!(message_count(&fixture.pg).await, 3);

    // AC7 (linkedin): attributing the conv-1 thread projects a
    // linkedin_inbound/linkedin_outbound Communication pair.
    let thread = thread_conversation_id.expect("conv-1 thread ingested");
    pg_inbox::assign_on(
        &fixture.pg,
        &fixture.db,
        fixture.owner,
        thread,
        fixture.project,
    )
    .await
    .unwrap();
    let communications = crate::communications::for_project(&fixture.db, fixture.project)
        .await
        .unwrap();
    assert_eq!(communications.len(), 2, "one Communication per message");
    let mut channels = communications
        .iter()
        .map(|communication| communication.channel.as_str())
        .collect::<Vec<_>>();
    channels.sort_unstable();
    assert_eq!(
        channels,
        vec![
            crate::communications::channel::LINKEDIN_INBOUND,
            crate::communications::channel::LINKEDIN_OUTBOUND,
        ]
    );
    }).await;
}

/// AC6 seed: the verbatim payload's object-storage key recorded on ingest
/// survives the read path — bytes never live in a row, only the key.
#[tokio::test]
async fn raw_storage_key_persists_on_imported_messages() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let mut ingest = inbound(
            fixture.firm,
            channel::EMAIL,
            "nick@neonlaw.com",
            "msg-1",
            "sender@example.com",
        );
        ingest.raw_storage_key = Some("mail/1761800000-notice.eml");
        let ingested = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &ingest)
            .await
            .unwrap();
        let message = pg_inbox::message_by_id_on(&fixture.pg, ingested.message_id)
            .await
            .unwrap()
            .expect("message row");
        assert_eq!(
            message.raw_storage_key.as_deref(),
            Some("mail/1761800000-notice.eml")
        );
    })
    .await;
}

/// AC8 store half: the attachment slot is first-wins — re-running the import
/// never re-points the Message, and the remaining attachments of the same
/// message resolve through MailProvenance, not this slot.
#[tokio::test]
async fn attachment_slot_is_first_wins() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let ingested = pg_inbox::ingest_inbound_on(
            &fixture.pg,
            &fixture.db,
            &inbound(
                fixture.firm,
                channel::EMAIL,
                "nick@neonlaw.com",
                "msg-1",
                "sender@example.com",
            ),
        )
        .await
        .unwrap();
        let seed_asset = |id: Uuid, sha: &str| {
            sqlx::query(
            "INSERT INTO asset (id, storage_key, content_type, byte_size, sha256_hex,project_id) \
             VALUES ($1, 'projects/x/documents/' || $1::text, 'application/pdf', 3, $2,$3)",
        )
        .bind(id)
        .bind(sha)
        .bind(fixture.project)
        };
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        seed_asset(first, "aa")
            .execute(fixture.pg.pool())
            .await
            .unwrap();
        seed_asset(second, "bb")
            .execute(fixture.pg.pool())
            .await
            .unwrap();
        pg_inbox::set_attachment_asset_on(&fixture.pg, ingested.message_id, first)
            .await
            .unwrap();
        pg_inbox::set_attachment_asset_on(&fixture.pg, ingested.message_id, second)
            .await
            .unwrap();
        let message = pg_inbox::message_by_id_on(&fixture.pg, ingested.message_id)
            .await
            .unwrap()
            .expect("message row");
        assert_eq!(message.attachment_asset_id, Some(first));
    })
    .await;
}

/// Promotional opt-out suppresses the queued promotional send for that
/// address.
#[tokio::test]
async fn promotional_opt_out_suppresses_queued_sends() {
    with_native_fi_fixture(assert_promotional_opt_out_suppresses_only_promotional).await;
}

#[expect(
    clippy::too_many_lines,
    reason = "one dispatch scenario covers opt-out before queueing and between queueing and sending"
)]
async fn assert_promotional_opt_out_suppresses_only_promotional(fixture: Fixture) {
    let ingested = pg_inbox::ingest_inbound_on(
        &fixture.pg,
        &fixture.db,
        &inbound(
            fixture.firm,
            channel::EMAIL,
            "nick@neonlaw.com",
            "msg-1",
            "sender@example.com",
        ),
    )
    .await
    .unwrap();

    // Replies require the conversation to sit on a Project the actor
    // participates in — Owners may attribute, a participating Lawyer replies.
    pg_inbox::assign_on(
        &fixture.pg,
        &fixture.db,
        fixture.owner,
        ingested.conversation_id,
        fixture.project,
    )
    .await
    .unwrap();
    let message_id = pg_inbox::queue_reply_on(
        &fixture.pg,
        &fixture.db,
        fixture.lawyer,
        ingested.conversation_id,
        "Join our webinar",
        purpose::PROMOTIONAL,
    )
    .await
    .unwrap();

    let suppressed = pg_inbox::record_promotional_opt_out_on(
        &fixture.pg,
        fixture.firm,
        channel::EMAIL,
        "sender@example.com",
    )
    .await
    .unwrap();
    assert_eq!(suppressed, 1);

    assert!(pg_inbox::queue_reply_on(
        &fixture.pg,
        &fixture.db,
        fixture.lawyer,
        ingested.conversation_id,
        "Another webinar",
        purpose::PROMOTIONAL,
    )
    .await
    .is_err());
    let matter = pg_inbox::queue_reply_on(
        &fixture.pg,
        &fixture.db,
        fixture.lawyer,
        ingested.conversation_id,
        "A matter update",
        purpose::MATTER,
    )
    .await
    .unwrap();
    let transport = CapturingTransport::default();
    let report = pg_inbox::dispatch_queued_on(&fixture.pg, &fixture.db, &transport, None)
        .await
        .unwrap();
    assert_eq!(report.suppressed, 0, "opt-out suppresses before dispatch");
    assert_eq!(report.submitted, 1);
    assert_eq!(transport.0.lock().unwrap().len(), 1);
    let message = crate::postgres::inbox::message_by_id_on(&fixture.pg, message_id)
        .await
        .unwrap()
        .expect("message row");
    assert_eq!(message.delivery_state, delivery::SUPPRESSED);
    assert_eq!(
        crate::postgres::inbox::message_by_id_on(&fixture.pg, matter)
            .await
            .unwrap()
            .unwrap()
            .delivery_state,
        delivery::SUBMITTED
    );

    // An opt-out that lands between queueing and sending still stops the send at dispatch.
    let late = pg_inbox::ingest_inbound_on(
        &fixture.pg,
        &fixture.db,
        &inbound(
            fixture.firm,
            channel::EMAIL,
            "nick@neonlaw.com",
            "msg-late",
            "late@example.com",
        ),
    )
    .await
    .unwrap();
    pg_inbox::assign_on(
        &fixture.pg,
        &fixture.db,
        fixture.owner,
        late.conversation_id,
        fixture.project,
    )
    .await
    .unwrap();
    let late_message = pg_inbox::queue_reply_on(
        &fixture.pg,
        &fixture.db,
        fixture.lawyer,
        late.conversation_id,
        "Join our webinar",
        purpose::PROMOTIONAL,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE inbox_conversation SET promotional_opt_out = true WHERE id = $1")
        .bind(late.conversation_id)
        .execute(fixture.pg.pool())
        .await
        .unwrap();
    let report =
        pg_inbox::dispatch_queued_on(&fixture.pg, &fixture.db, &transport, Some(late_message))
            .await
            .unwrap();
    assert_eq!((report.suppressed, report.submitted), (1, 0));
    assert_eq!(
        transport.0.lock().unwrap().len(),
        1,
        "nothing more was sent"
    );
}

/// The Slack notice lifecycle: one reserve wins, the second loses, a recorded
/// result never regresses, and reconciliation only surfaces unresolved rows.
#[tokio::test]
async fn alert_lifecycle_reserves_once_and_never_regresses() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let ingested = pg_inbox::ingest_inbound_on(
            &fixture.pg,
            &fixture.db,
            &inbound(
                fixture.firm,
                channel::EMAIL,
                "nick@neonlaw.com",
                "msg-1",
                "sender@example.com",
            ),
        )
        .await
        .unwrap();

        assert!(
            pg_inbox::reserve_alert_on(&fixture.pg, ingested.message_id, "slack-channel")
                .await
                .unwrap()
        );
        assert!(
            !pg_inbox::reserve_alert_on(&fixture.pg, ingested.message_id, "slack-channel")
                .await
                .unwrap()
        );

        pg_inbox::record_alert_on(
            &fixture.pg,
            ingested.message_id,
            "notified",
            Some("2026-10-30T00:00:00Z"),
        )
        .await
        .unwrap();
        let receipt = pg_inbox::alert_receipt_on(&fixture.pg, ingested.message_id)
            .await
            .unwrap();
        assert_eq!(receipt.state.as_deref(), Some("notified"));
        assert_eq!(receipt.channel_id.as_deref(), Some("slack-channel"));

        // Notified rows are never re-reconciled; a fresh ingest re-enters the queue.
        assert!(pg_inbox::awaiting_alert_reconciliation_on(&fixture.pg, 10)
            .await
            .unwrap()
            .is_empty());
    })
    .await;
}

/// An unsupported channel is refused before any row is written.
#[tokio::test]
async fn unsupported_channels_are_refused() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let error = pg_inbox::ingest_inbound_on(
            &fixture.pg,
            &fixture.db,
            &inbound(
                fixture.firm,
                "carrier_pigeon",
                "nick@neonlaw.com",
                "msg-1",
                "sender@example.com",
            ),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, InboxError::Denied));
        assert_eq!(message_count(&fixture.pg).await, 0);
        assert_eq!(conversation_count(&fixture.pg).await, 0);
    })
    .await;
}

#[tokio::test]
async fn targeted_ingest_preserves_project_scope_and_all_attachments() {
    with_native_fi_fixture(assert_targeted_ingest_preserves_project_attachments).await;
}

async fn assert_targeted_ingest_preserves_project_attachments(fixture: Fixture) {
    let mut input = inbound(
        fixture.firm,
        channel::SCRAPER,
        "court.example.test",
        "scraper-seed",
        "clerk@example.test",
    );
    input.project_id = Some(fixture.project);
    for index in 0..2 {
        let id = Uuid::now_v7();
        let sha = format!("{index:064x}");
        sqlx::query("INSERT INTO asset (id, storage_key, content_type, byte_size, sha256_hex,project_id) VALUES ($1, $2, 'application/pdf', 3, $3,$4)")
            .bind(id).bind(format!("synthetic/{id}")).bind(&sha).bind(fixture.project).execute(fixture.pg.pool()).await.unwrap();
        input.attachments.push(crate::inbox::IngestAttachment {
            asset_id: id,
            filename: format!("notice-{index}.pdf"),
            sha256: sha,
        });
    }
    let first = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &input)
        .await
        .unwrap();
    let conversation = pg_inbox::conversation_by_id_on(&fixture.pg, first.conversation_id)
        .await
        .unwrap()
        .unwrap();
    let links: i64 =
        sqlx::query_scalar("SELECT count(*) FROM inbox_message_asset WHERE message_id = $1")
            .bind(first.message_id)
            .fetch_one(fixture.pg.pool())
            .await
            .unwrap();
    assert_eq!(
        (conversation.project_id, links),
        (Some(fixture.project), 2),
        "targeted ingest retains its Project and every provider attachment"
    );
    pg_inbox::link_message_assets_on(
        &fixture.pg,
        fixture.firm,
        first.message_id,
        &input.attachments,
    )
    .await
    .unwrap();
    let linked = pg_inbox::message_assets_on(&fixture.pg, fixture.firm, first.message_id)
        .await
        .unwrap();
    assert_eq!(
        linked
            .iter()
            .map(|asset| asset.position)
            .collect::<Vec<_>>(),
        vec![0, 1],
        "relinking the same attachments is idempotent and keeps order"
    );
    let replay = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &input)
        .await
        .unwrap();
    assert_eq!(replay.message_id, first.message_id);
    let links: i64 =
        sqlx::query_scalar("SELECT count(*) FROM inbox_message_asset WHERE message_id = $1")
            .bind(first.message_id)
            .fetch_one(fixture.pg.pool())
            .await
            .unwrap();
    assert_eq!(links, 2, "replay must not duplicate attachment links");
    input.project_id = None;
    input.provider_message_id = "unassigned-seed";
    let unassigned = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &input)
        .await
        .unwrap();
    assert_ne!(
        unassigned.conversation_id, first.conversation_id,
        "unassigned intake cannot join a matter-scoped thread"
    );
}

async fn assigned_email(fixture: &Fixture, provider_id: &str) -> crate::inbox::IngestedInbound {
    let input = inbound(
        fixture.firm,
        channel::EMAIL,
        "inbox@example.com",
        provider_id,
        "sender@example.com",
    );
    let ingested = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &input)
        .await
        .unwrap();
    pg_inbox::assign_on(
        &fixture.pg,
        &fixture.db,
        fixture.owner,
        ingested.conversation_id,
        fixture.project,
    )
    .await
    .unwrap();
    ingested
}

async fn unfiled_email(
    f: &Fixture,
    provider_id: &str,
    sender: &str,
) -> crate::inbox::IngestedInbound {
    let input = inbound(
        f.firm,
        channel::EMAIL,
        "inbox@example.com",
        provider_id,
        sender,
    );
    pg_inbox::ingest_inbound_on(&f.pg, &f.db, &input)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_message_note_survives_filing_and_stays_out_of_messages_and_communications() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let first = unfiled_email(&f, "note-anchor", "first@example.com").await;
        let other = unfiled_email(&f, "note-other", "second@example.com").await;
        let body = "Synthetic private note";
        let note = |message_id, body| notes::NewMessageNote {
            id: Uuid::from_u128(7),
            conversation_id: first.conversation_id,
            message_id,
            body,
        };
        assert!(matches!(
            notes::add(&f.db, f.owner, &note(first.message_id, "  ")).await,
            Err(InboxError::Empty)
        ));
        assert_ne!(other.conversation_id, first.conversation_id);
        assert!(matches!(
            notes::add(&f.db, f.owner, &note(other.message_id, body)).await,
            Err(InboxError::NotFound)
        ));
        let saved = notes::add(&f.db, f.owner, &note(first.message_id, body))
            .await
            .unwrap();
        assert_eq!(saved.author_person_id, f.owner);
        assert_eq!(
            notes::add(&f.db, f.owner, &note(first.message_id, body))
                .await
                .unwrap(),
            saved
        );
        assert!(matches!(
            notes::add(&f.db, f.owner, &note(first.message_id, "Changed")).await,
            Err(InboxError::Invalid(_))
        ));
        pg_inbox::assign_on(&f.pg, &f.db, f.owner, first.conversation_id, f.project)
            .await
            .unwrap();
        let listed = notes::list(&f.db, f.lawyer, first.conversation_id)
            .await
            .unwrap();
        assert_eq!(listed, [saved]);
        let client = persons::create(
            &f.db,
            &NewPerson::with_role("Synthetic Client", "note-client@example.test", Role::Client),
        )
        .await
        .unwrap()
        .id;
        assert!(matches!(
            notes::list(&f.db, client, first.conversation_id).await,
            Err(InboxError::Denied)
        ));
        let copies: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM message WHERE body = $1)
                  + (SELECT count(*) FROM communication WHERE body = $1)",
        )
        .bind(body)
        .fetch_one(f.pg.pool())
        .await
        .unwrap();
        assert_eq!(copies, 0);
        sqlx::query(
            "UPDATE person_project_role SET participation = 'client', is_lawyer_dri = false
             WHERE person_id = $1 AND project_id = $2",
        )
        .bind(f.lawyer)
        .bind(f.project)
        .execute(f.pg.pool())
        .await
        .unwrap();
        assert!(matches!(
            notes::list(&f.db, f.lawyer, first.conversation_id).await,
            Err(InboxError::Denied)
        ));
        assert!(matches!(
            notes::add(&f.db, f.lawyer, &note(first.message_id, body)).await,
            Err(InboxError::Denied)
        ));
    })
    .await;
}

#[tokio::test]
async fn a_message_note_on_an_unfiled_firm_conversation_needs_intake_access() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let unfiled = unfiled_email(&f, "note-intake", "first@example.com").await;
        let outsider = persons::create(
            &f.db,
            &NewPerson::with_role("Synthetic Clerk", "note-clerk@example.test", Role::Clerk),
        )
        .await
        .unwrap()
        .id;
        assert!(matches!(
            notes::list(&f.db, outsider, unfiled.conversation_id).await,
            Err(InboxError::Denied)
        ));
    })
    .await;
}

#[tokio::test]
async fn message_note_storage_failures_are_errors_and_never_an_empty_list() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let email = unfiled_email(&f, "note-storage", "first@example.com").await;
        let note = notes::NewMessageNote {
            id: Uuid::from_u128(7),
            conversation_id: email.conversation_id,
            message_id: email.message_id,
            body: "Synthetic private note",
        };
        for (table, reader) in [
            ("inbox_message_note", f.owner),
            ("person_firm_role", f.lawyer),
        ] {
            hide_table(&f.pg, table).await;
            assert!(matches!(
                notes::list(&f.db, reader, email.conversation_id).await,
                Err(InboxError::Db(_))
            ));
            assert!(matches!(
                notes::add(&f.db, reader, &note).await,
                Err(InboxError::Db(_))
            ));
            restore_table(&f.pg, table).await;
        }
    })
    .await;
}

#[tokio::test]
async fn native_email_relay_loses_authority_when_participation_is_removed() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
    let ingested = assigned_email(&f, "relay-authority").await;
    let email_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO email_conversation (id,token,external_email,subject,status,firm_id,project_id,inserted_at,updated_at) \
         VALUES ($1,$2,'sender@example.com','Synthetic thread','open',$3,$4,now(),now())",
    ).bind(email_id).bind(email_id.to_string()).bind(f.firm).bind(f.project)
        .execute(f.pg.pool()).await.unwrap();
    sqlx::query("UPDATE inbox_conversation SET email_conversation_id=$2 WHERE id=$1")
        .bind(ingested.conversation_id)
        .bind(email_id)
        .execute(f.pg.pool())
        .await
        .unwrap();
    let clerk = persons::create(
        &f.db,
        &NewPerson::with_role("synthetic clerk", "clerk@example.com", Role::Clerk),
    )
    .await
    .unwrap();
    assert!(
        !pg_inbox::clerk_may_relay_email_thread_on(&f.pg, &f.db, clerk.id, email_id)
            .await
            .unwrap()
    );
    let participation = projects::add_participation(
        &f.db,
        f.project,
        clerk.id,
        projects::participation_for_role(Role::Clerk),
    )
    .await
    .unwrap();
    assert!(
        pg_inbox::clerk_may_relay_email_thread_on(&f.pg, &f.db, clerk.id, email_id)
            .await
            .unwrap()
    );
    assert!(
        pg_inbox::clerk_may_relay_email_thread_on(&f.pg, &f.db, f.lawyer, email_id)
            .await
            .unwrap()
    );
    assert!(
        !pg_inbox::clerk_may_relay_email_thread_on(&f.pg, &f.db, f.owner, email_id)
            .await
            .unwrap()
    );
    assert!(
        !pg_inbox::clerk_may_relay_email_thread_on(&f.pg, &f.db, Uuid::now_v7(), email_id)
            .await
            .unwrap()
    );
    assert!(
        !pg_inbox::clerk_may_relay_email_thread_on(&f.pg, &f.db, f.lawyer, Uuid::now_v7())
            .await
            .unwrap()
    );
    projects::remove_participation(&f.db, participation.id)
        .await
        .unwrap();
    assert!(
        !pg_inbox::clerk_may_relay_email_thread_on(&f.pg, &f.db, clerk.id, email_id)
            .await
            .unwrap()
    );
    }).await;
}

#[derive(Default)]
struct CapturingTransport(std::sync::Mutex<Vec<crate::inbox::OutboundEnvelope>>);

#[async_trait::async_trait]
impl crate::inbox::OutboundTransport for CapturingTransport {
    async fn deliver(
        &self,
        envelope: &crate::inbox::OutboundEnvelope,
    ) -> Result<crate::inbox::TransportOutcome, String> {
        self.0.lock().unwrap().push(envelope.clone());
        match envelope.body.as_str() {
            "unknown" => Ok(crate::inbox::TransportOutcome::Unknown),
            "rejected" => Ok(crate::inbox::TransportOutcome::Rejected {
                detail: "synthetic rejection".into(),
            }),
            "transport-error" => Err("synthetic transport failure".into()),
            _ => Ok(crate::inbox::TransportOutcome::Submitted {
                provider_ref: "synthetic-receipt".into(),
            }),
        }
    }
}

async fn assert_native_receipts(fixture: &Fixture, message_id: Uuid) {
    for (firm, channel_name, account) in [
        (Uuid::now_v7(), channel::EMAIL, "inbox@example.com"),
        (fixture.firm, channel::FACEBOOK, "inbox@example.com"),
        (fixture.firm, channel::EMAIL, "other@example.com"),
    ] {
        assert_eq!(
            pg_inbox::apply_delivery_on(
                &fixture.pg,
                &fixture.db,
                firm,
                channel_name,
                account,
                "synthetic-receipt",
                delivery::DELIVERED
            )
            .await
            .unwrap(),
            None
        );
    }
    assert_eq!(
        pg_inbox::apply_delivery_on(
            &fixture.pg,
            &fixture.db,
            fixture.firm,
            channel::EMAIL,
            "inbox@example.com",
            "synthetic-receipt",
            delivery::DELIVERED
        )
        .await
        .unwrap(),
        Some(message_id)
    );
    pg_inbox::apply_delivery_on(
        &fixture.pg,
        &fixture.db,
        fixture.firm,
        channel::EMAIL,
        "inbox@example.com",
        "synthetic-receipt",
        delivery::SUBMITTED,
    )
    .await
    .unwrap();
    assert_eq!(
        pg_inbox::message_by_id_on(&fixture.pg, message_id)
            .await
            .unwrap()
            .unwrap()
            .delivery_state,
        delivery::DELIVERED
    );
    assert_eq!(
        pg_inbox::apply_delivery_on(
            &fixture.pg,
            &fixture.db,
            fixture.firm,
            channel::EMAIL,
            "inbox@example.com",
            "missing-receipt",
            delivery::DELIVERED
        )
        .await
        .unwrap(),
        None
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM inbox_delivery_attempt")
        .fetch_one(fixture.pg.pool())
        .await
        .unwrap();
    assert_eq!(count, 5, "four provider outcomes and one advancing receipt");
}

#[tokio::test]
async fn native_dispatch_retains_each_outcome_and_never_resends_uncertain_messages() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let ingested = assigned_email(&fixture, "native-dispatch").await;
        let note = pg_inbox::post_note_on(
            &fixture.pg,
            &fixture.db,
            fixture.lawyer,
            ingested.conversation_id,
            " internal note ",
        )
        .await
        .unwrap();
        assert_eq!(
            pg_inbox::message_by_id_on(&fixture.pg, note)
                .await
                .unwrap()
                .unwrap()
                .direction,
            direction::INTERNAL
        );
        let mut ids = Vec::new();
        for body in ["submitted", "unknown", "rejected", "transport-error"] {
            ids.push(
                pg_inbox::queue_reply_on(
                    &fixture.pg,
                    &fixture.db,
                    fixture.lawyer,
                    ingested.conversation_id,
                    body,
                    purpose::MATTER,
                )
                .await
                .unwrap(),
            );
        }
        let transport = CapturingTransport::default();
        let report = pg_inbox::dispatch_queued_on(&fixture.pg, &fixture.db, &transport, None)
            .await
            .unwrap();
        assert_eq!(
            (
                report.submitted,
                report.unknown,
                report.failed,
                report.suppressed
            ),
            (1, 1, 2, 0)
        );
        assert_eq!(transport.0.lock().unwrap().len(), 4);
        for (id, expected) in ids.iter().zip([
            delivery::SUBMITTED,
            delivery::UNKNOWN,
            delivery::FAILED,
            delivery::FAILED,
        ]) {
            assert_eq!(
                pg_inbox::message_by_id_on(&fixture.pg, *id)
                    .await
                    .unwrap()
                    .unwrap()
                    .delivery_state,
                expected
            );
        }
        let again = pg_inbox::dispatch_queued_on(&fixture.pg, &fixture.db, &transport, None)
            .await
            .unwrap();
        assert_eq!(again, crate::inbox::DispatchReport::default());
        assert_eq!(transport.0.lock().unwrap().len(), 4);
        assert_native_receipts(&fixture, ids[0]).await;
    })
    .await;
}

#[tokio::test]
async fn native_concurrent_dispatchers_send_one_provider_request() {
    with_native_fi_fixture(assert_native_concurrent_dispatchers_send_one_provider_request).await;
}

async fn assert_native_concurrent_dispatchers_send_one_provider_request(fixture: Fixture) {
    let ingested = assigned_email(&fixture, "native-concurrent-dispatch").await;
    let message_id = pg_inbox::queue_reply_on(
        &fixture.pg,
        &fixture.db,
        fixture.lawyer,
        ingested.conversation_id,
        "Synthetic reply",
        purpose::MATTER,
    )
    .await
    .unwrap();
    let transport = CapturingTransport::default();
    let (first, second) = tokio::join!(
        pg_inbox::dispatch_queued_on(&fixture.pg, &fixture.db, &transport, None),
        pg_inbox::dispatch_queued_on(&fixture.pg, &fixture.db, &transport, None),
    );
    assert_eq!(
        first.unwrap().submitted + second.unwrap().submitted,
        1,
        "one dispatcher reserves and submits the queued message"
    );
    assert_eq!(transport.0.lock().unwrap().len(), 1);
    assert_eq!(
        pg_inbox::message_by_id_on(&fixture.pg, message_id)
            .await
            .unwrap()
            .unwrap()
            .delivery_state,
        delivery::SUBMITTED
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // The same inbox fixture verifies privacy and read markers.
async fn native_project_queries_preserve_scope_and_read_markers() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let ingested = assigned_email(&fixture, "native-thread").await;
        let listed = pg_inbox::list_intake_on(&fixture.pg, &fixture.db, fixture.owner)
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].unread);
        let project =
            pg_inbox::list_project_on(&fixture.pg, &fixture.db, fixture.lawyer, fixture.project)
                .await
                .unwrap();
        assert_eq!(project[0].direction, direction::INBOUND);
        let thread = pg_inbox::project_thread_on(
            &fixture.pg,
            &fixture.db,
            fixture.lawyer,
            fixture.project,
            ingested.conversation_id,
        )
        .await
        .unwrap();
        assert!(thread.can_note && thread.can_send);
        assert_eq!(thread.messages.len(), 1);
        assert!(
            !pg_inbox::conversation_by_id_on(&fixture.pg, ingested.conversation_id)
                .await
                .unwrap()
                .unwrap()
                .unread
        );
        let assignments = pg_inbox::assignments_on(&fixture.pg, ingested.conversation_id)
            .await
            .unwrap();
        assert_eq!(assignments.len(), 1);
        assert_eq!(assignments[0].to_project_id, fixture.project);
        let outsider = persons::create(
            &fixture.db,
            &NewPerson::with_role("Outside Lawyer", "outside@example.com", Role::Lawyer),
        )
        .await
        .unwrap();
        assert!(matches!(
            pg_inbox::list_project_on(&fixture.pg, &fixture.db, outsider.id, fixture.project).await,
            Err(InboxError::Denied)
        ));
        assert!(matches!(
            pg_inbox::project_thread_on(
                &fixture.pg,
                &fixture.db,
                outsider.id,
                fixture.project,
                ingested.conversation_id
            )
            .await,
            Err(InboxError::Denied)
        ));
        assert!(matches!(
            pg_inbox::readable_attachment_on(
                &fixture.pg,
                &fixture.db,
                outsider.id,
                ingested.message_id
            )
            .await,
            Err(InboxError::Denied)
        ));
        assert!(matches!(
            pg_inbox::post_note_on(
                &fixture.pg,
                &fixture.db,
                outsider.id,
                ingested.conversation_id,
                "private note"
            )
            .await,
            Err(InboxError::Denied)
        ));
        let detail = pg_inbox::intake_detail_on(
            &fixture.pg,
            &fixture.db,
            fixture.owner,
            ingested.conversation_id,
        )
        .await
        .unwrap();
        assert!(
            !detail.bodies_visible,
            "global intake admission does not grant matter participation"
        );
        assert!(detail.messages.is_empty());
        assert!(!pg_inbox::clerk_may_relay_email_thread_on(
            &fixture.pg,
            &fixture.db,
            outsider.id,
            Uuid::now_v7()
        )
        .await
        .unwrap());
    })
    .await;
}

#[tokio::test]
async fn native_processing_and_acknowledgment_lifecycles_are_replay_safe() {
    with_native_fi_fixture(assert_native_processing_and_acknowledgment_lifecycles).await;
}

async fn assert_native_processing_and_acknowledgment_lifecycles(fixture: Fixture) {
    let ingested = assigned_email(&fixture, "native-processing").await;
    assert!(pg_inbox::process_state_on(&fixture.pg, Uuid::now_v7())
        .await
        .unwrap()
        .is_none());
    let initial = pg_inbox::process_state_on(&fixture.pg, ingested.message_id)
        .await
        .unwrap()
        .unwrap();
    assert!(initial.route.is_none() && initial.processed_at.is_none());
    assert_eq!(
        pg_inbox::unprocessed_inbox_on(&fixture.pg, fixture.owner, Some(&[fixture.firm]))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        pg_inbox::unprocessed_inbox_on(&fixture.pg, fixture.owner, Some(&[Uuid::now_v7()]))
            .await
            .unwrap()
            .is_empty()
    );
    let now = chrono::Utc::now();
    pg_inbox::mark_processed_on(&fixture.pg, ingested.message_id, "other", now, None)
        .await
        .unwrap();
    let processed = pg_inbox::process_state_on(&fixture.pg, ingested.message_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(processed.route.as_deref(), Some("other"));
    assert_eq!(processed.processed_at, Some(now));
    assert!(matches!(
        crate::inbox::mark_processed(&fixture.db, ingested.message_id, "garbage", now, None).await,
        Err(InboxError::InvalidRoute(_))
    ));
    assert!(
        pg_inbox::unprocessed_inbox_on(&fixture.pg, fixture.owner, None)
            .await
            .unwrap()
            .is_empty()
    );
    pg_inbox::mark_processed_on(
        &fixture.pg,
        ingested.message_id,
        "nef",
        now,
        Some(crate::inbox::nef_outcome::NO_PROJECT),
    )
    .await
    .unwrap();
    assert_eq!(
        pg_inbox::process_state_on(&fixture.pg, ingested.message_id)
            .await
            .unwrap()
            .unwrap()
            .nef_outcome
            .as_deref(),
        Some(crate::inbox::nef_outcome::NO_PROJECT),
    );
    assert_eq!(
        pg_inbox::unprocessed_inbox_on(&fixture.pg, fixture.owner, None)
            .await
            .unwrap()
            .len(),
        1,
        "triage outcomes remain in the native backlog"
    );
    pg_inbox::mark_processed_on(
        &fixture.pg,
        ingested.message_id,
        "nef",
        now,
        Some(crate::inbox::nef_outcome::FILED),
    )
    .await
    .unwrap();
    assert!(
        pg_inbox::unprocessed_inbox_on(&fixture.pg, fixture.owner, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert_acknowledgment_lifecycle(&fixture, &ingested).await;
}

async fn assert_acknowledgment_lifecycle(
    fixture: &Fixture,
    ingested: &crate::inbox::IngestedInbound,
) {
    let acknowledgment =
        pg_inbox::reserve_acknowledgment_on(&fixture.pg, ingested, "Synthetic acknowledgment")
            .await
            .unwrap()
            .unwrap();
    assert!(
        pg_inbox::reserve_acknowledgment_on(&fixture.pg, ingested, "Synthetic acknowledgment")
            .await
            .unwrap()
            .is_none()
    );
    pg_inbox::acknowledgment_submitted_on(
        &fixture.pg,
        acknowledgment,
        Some("synthetic-ack".into()),
    )
    .await
    .unwrap();
    let message = pg_inbox::message_by_id_on(&fixture.pg, acknowledgment)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(message.delivery_state, delivery::SUBMITTED);
    assert_eq!(message.provider_ref.as_deref(), Some("synthetic-ack"));
}

#[tokio::test]
async fn native_social_replies_keep_private_threads_private_through_dispatch() {
    let fixture = fixture().await;
    PostgresDb::with_test_db(fixture.pg.clone(), async {
        let mut input = inbound(
            fixture.firm,
            channel::FACEBOOK,
            "synthetic-page",
            "private-comment",
            "synthetic-sender",
        );
        input.interaction_type = Some("comment");
        input.provider_post_id = Some("synthetic-post");
        input.visibility = Some("private");
        let ingested = pg_inbox::ingest_inbound_on(&fixture.pg, &fixture.db, &input)
            .await
            .unwrap();
        assert!(matches!(
            pg_inbox::queue_social_reply_on(
                &fixture.pg,
                &fixture.db,
                fixture.owner,
                ingested.conversation_id,
                "public reply",
                "public"
            )
            .await,
            Err(InboxError::Denied)
        ));
        assert!(matches!(
            pg_inbox::queue_social_reply_on(
                &fixture.pg,
                &fixture.db,
                fixture.owner,
                ingested.conversation_id,
                " ",
                "private"
            )
            .await,
            Err(InboxError::Empty)
        ));
        let reply = pg_inbox::queue_social_reply_on(
            &fixture.pg,
            &fixture.db,
            fixture.owner,
            ingested.conversation_id,
            "private reply",
            "private",
        )
        .await
        .unwrap();
        let transport = CapturingTransport::default();
        let report = pg_inbox::dispatch_queued_on(&fixture.pg, &fixture.db, &transport, None)
            .await
            .unwrap();
        assert_eq!(report.submitted, 1);
        let sent = transport.0.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].visibility.as_deref(), Some("private"));
        assert_eq!(
            sent[0].reply_to_provider_message_id.as_deref(),
            Some("private-comment")
        );
        drop(sent);
        assert_eq!(
            pg_inbox::message_by_id_on(&fixture.pg, reply)
                .await
                .unwrap()
                .unwrap()
                .delivery_state,
            delivery::SUBMITTED
        );
        // Even a corrupted queued public reply is refused by the final send check.
        let unsafe_reply = pg_inbox::queue_social_reply_on(
            &fixture.pg,
            &fixture.db,
            fixture.owner,
            ingested.conversation_id,
            "unsafe reply",
            "private",
        )
        .await
        .unwrap();
        sqlx::query("UPDATE message SET visibility = 'public' WHERE id = $1")
            .bind(unsafe_reply)
            .execute(fixture.pg.pool())
            .await
            .unwrap();
        let refused = pg_inbox::dispatch_queued_on(&fixture.pg, &fixture.db, &transport, None)
            .await
            .unwrap();
        assert_eq!(refused.suppressed, 1);
        assert_eq!(transport.0.lock().unwrap().len(), 1);
    })
    .await;
}

async fn seed_native_attachment(
    fixture: &Fixture,
    message_id: Uuid,
) -> crate::inbox::IngestAttachment {
    let asset = Uuid::now_v7();
    sqlx::query("INSERT INTO asset (id, storage_key, content_type, byte_size, sha256_hex,project_id) VALUES ($1, 'synthetic/notice.pdf', 'application/pdf', 3, 'synthetic-digest',$2)")
        .bind(asset).bind(fixture.project).execute(fixture.pg.pool()).await.unwrap();
    pg_inbox::set_attachment_asset_on(&fixture.pg, message_id, asset)
        .await
        .unwrap();
    let attachment = crate::inbox::IngestAttachment {
        asset_id: asset,
        filename: "notice.pdf".into(),
        sha256: "synthetic-digest".into(),
    };
    for _ in 0..2 {
        pg_inbox::link_message_assets_on(
            &fixture.pg,
            fixture.firm,
            message_id,
            std::slice::from_ref(&attachment),
        )
        .await
        .unwrap();
    }
    attachment
}

#[tokio::test]
async fn native_attachments_and_intake_details_follow_firm_and_project_scope() {
    with_native_fi_fixture(assert_native_attachment_scope).await;
}

async fn assert_native_attachment_scope(fixture: Fixture) {
    let ingested = assigned_email(&fixture, "native-attachment-scope").await;
    firms::add_membership(
        &fixture.db,
        &firms::NewPersonFirmRole {
            person_id: fixture.lawyer,
            firm_id: fixture.firm,
            membership: firms::FirmMembership::Lawyer,
            is_dri: false,
        },
    )
    .await
    .unwrap();
    crate::firm_membership_records::grant_intake_for_test(fixture.lawyer, fixture.firm, true).await;
    let attachment = seed_native_attachment(&fixture, ingested.message_id).await;
    let asset = attachment.asset_id;
    let attached = pg_inbox::message_assets_on(&fixture.pg, fixture.firm, ingested.message_id)
        .await
        .unwrap();
    assert_eq!(attached.len(), 1);
    assert_eq!(
        (
            attached[0].asset_id,
            attached[0].filename.as_str(),
            attached[0].position
        ),
        (asset, "notice.pdf", 0)
    );
    assert!(
        pg_inbox::message_assets_on(&fixture.pg, Uuid::now_v7(), ingested.message_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        pg_inbox::link_message_assets_on(
            &fixture.pg,
            Uuid::now_v7(),
            ingested.message_id,
            &[attachment]
        )
        .await,
        Err(InboxError::NotFound)
    ));
    assert_eq!(
        pg_inbox::readable_attachment_on(
            &fixture.pg,
            &fixture.db,
            fixture.lawyer,
            ingested.message_id
        )
        .await
        .unwrap(),
        Some(asset)
    );
    let detail = pg_inbox::intake_detail_on(
        &fixture.pg,
        &fixture.db,
        fixture.lawyer,
        ingested.conversation_id,
    )
    .await
    .unwrap();
    assert!(detail.bodies_visible);
    assert_eq!(detail.messages.len(), 1);
    let listed = pg_inbox::list_intake_on(&fixture.pg, &fixture.db, fixture.lawyer)
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].has_attachments);
    assert!(!listed[0].unread);
    let client = persons::create(
        &fixture.db,
        &NewPerson::new("Synthetic Client", "client@example.com"),
    )
    .await
    .unwrap();
    assert!(matches!(
        pg_inbox::list_intake_on(&fixture.pg, &fixture.db, client.id).await,
        Err(InboxError::Denied)
    ));
    assert!(matches!(
        pg_inbox::intake_detail_on(
            &fixture.pg,
            &fixture.db,
            client.id,
            ingested.conversation_id
        )
        .await,
        Err(InboxError::Denied)
    ));
    assert!(matches!(
        pg_inbox::readable_attachment_on(&fixture.pg, &fixture.db, client.id, ingested.message_id)
            .await,
        Err(InboxError::Denied)
    ));
}

#[tokio::test]
async fn bare_attachment_ids_and_metadata_are_not_firm_receipt_evidence() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
    let asset = Uuid::now_v7();
    let sha = crate::assets::sha256_hex(b"synthetic bytes received elsewhere");
    sqlx::query("INSERT INTO asset(id,storage_key,content_type,byte_size,sha256_hex,metadata) VALUES ($1,'synthetic/unclaimed','text/plain',1,$2,$3)")
        .bind(asset).bind(&sha).bind(serde_json::json!({"firm_id":f.firm.to_string()})).execute(f.pg.pool()).await.unwrap();
    let attachment = crate::inbox::IngestAttachment {
        asset_id: asset,
        filename: "supplied.txt".into(),
        sha256: sha,
    };
    let mut input = inbound(
        f.firm,
        channel::EMAIL,
        "receipt@example.com",
        "unclaimed-proof",
        "sender@example.com",
    );
    input.attachments = vec![attachment.clone()];
    assert!(
        matches!(
            pg_inbox::ingest_inbound_on(&f.pg, &f.db, &input).await,
            Err(InboxError::Denied)
        ),
        "an arbitrary bare Asset ID and caller metadata must not grant attachment access"
    );
    assert_eq!(
        message_count(&f.pg).await,
        0,
        "refusal rolls back Message, Conversation and links"
    );
    input.attachments.clear();
    input.provider_message_id = "empty-message";
    let saved = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &input)
        .await
        .unwrap();
    assert!(matches!(
        pg_inbox::link_message_assets_on(
            &f.pg,
            f.firm,
            saved.message_id,
            std::slice::from_ref(&attachment)
        )
        .await,
        Err(InboxError::Denied)
    ));
    assert!(matches!(
        pg_inbox::set_attachment_asset_on(&f.pg, saved.message_id, asset).await,
        Err(InboxError::Denied)
    ));
    assert!(pg_inbox::message_assets_on(&f.pg, f.firm, saved.message_id)
        .await
        .unwrap()
        .is_empty());
    }).await;
}

#[tokio::test]
async fn project_inbox_attachment_has_an_internal_pointer_after_replay() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let directory = tempfile::tempdir().unwrap();
        let storage: Arc<dyn cloud::StorageService> =
            Arc::new(cloud::FsStorage::new(directory.path()).await.unwrap());
        let first = crate::inbox::ingest_attachment_on(
            &f.pg,
            &f.db,
            &storage,
            f.firm,
            Some(f.project),
            "notice.TXT",
            "text/plain",
            b"synthetic filing notice",
        )
        .await
        .unwrap();
        let retry = crate::inbox::ingest_attachment_on(
            &f.pg,
            &f.db,
            &storage,
            f.firm,
            Some(f.project),
            "notice.TXT",
            "text/plain",
            b"synthetic filing notice",
        )
        .await
        .unwrap();
        assert_eq!(first.asset_id, retry.asset_id);
        let asset = crate::assets::find_by_id(&f.db, first.asset_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(asset.project_id, Some(f.project));
        assert_eq!(asset.visibility, crate::documents::visibility::INTERNAL);
        let slug = format!("mail/inbox/{}.txt", first.sha256);
        assert_eq!(asset.slug.as_deref(), Some(slug.as_str()));
        let revisions = crate::assets::revisions(&f.db, f.project, &slug)
            .await
            .unwrap();
        assert_eq!(revisions.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn trusted_clean_bytes_claims_are_firm_scoped_and_do_not_bypass_exact_project() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
    ensure_receipt_firm_entity(&f).await;
    let directory = tempfile::tempdir().unwrap();
    let storage: Arc<dyn cloud::StorageService> =
        Arc::new(cloud::FsStorage::new(directory.path()).await.unwrap());
    let first = crate::inbox::ingest_attachment_on(
        &f.pg,
        &f.db,
        &storage,
        f.firm,
        None,
        "first.txt",
        "text/plain",
        b"shared synthetic bytes",
    )
    .await
    .unwrap();
    let repeat = crate::inbox::ingest_attachment_on(
        &f.pg,
        &f.db,
        &storage,
        f.firm,
        None,
        "repeat.txt",
        "text/plain",
        b"shared synthetic bytes",
    )
    .await
    .unwrap();
    assert_eq!(first.asset_id, repeat.asset_id);
    let other = crate::firms::create(
        &f.db,
        &NewFirm {
            name: "Second synthetic Firm".into(),
            status: "active".into(),
            entity_id: seed_entity(&f.db).await,
            admin_dri_person_id: f.owner,
        },
    )
    .await
    .unwrap();
    let entity = other.entity_id.unwrap();
    sqlx::query("INSERT INTO entity(id,name,entity_type_id,jurisdiction_id) SELECT $1,'Second synthetic Source Firm',entity_type_id,jurisdiction_id FROM entity WHERE id=$2 ON CONFLICT(id) DO NOTHING").bind(entity).bind(f.entity).execute(f.pg.pool()).await.unwrap();
    let independent = crate::inbox::ingest_attachment_on(
        &f.pg,
        &f.db,
        &storage,
        other.id,
        None,
        "independent.txt",
        "text/plain",
        b"shared synthetic bytes",
    )
    .await
    .unwrap();
    assert_eq!(
        independent.asset_id, first.asset_id,
        "global bytes dedup remains legitimate across Firms"
    );
    assert_independent_firm_receipts(&f, first.asset_id).await;
    let mut input = inbound(
        f.firm,
        channel::EMAIL,
        "receipt@example.com",
        "received-proof",
        "sender@example.com",
    );
    input.attachments = vec![first.clone()];
    let saved = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &input)
        .await
        .unwrap();
    assert_eq!(
        pg_inbox::message_assets_on(&f.pg, f.firm, saved.message_id)
            .await
            .unwrap()
            .len(),
        1
    );
    input.provider_message_id = "wrong-project-proof";
    input.project_id = Some(f.project);
    assert!(
        matches!(
            pg_inbox::ingest_inbound_on(&f.pg, &f.db, &input).await,
            Err(InboxError::Denied)
        ),
        "a staging receipt cannot authorize a bare Asset in an attributed Project"
    );
    assert_eq!(message_count(&f.pg).await, 1);
    let wrong_hash = crate::inbox::IngestAttachment {
        sha256: crate::assets::sha256_hex(b"other bytes"),
        ..first
    };
    assert!(matches!(
        pg_inbox::link_message_assets_on(&f.pg, f.firm, saved.message_id, &[wrong_hash]).await,
        Err(InboxError::Denied)
    ));
    }).await;
}

async fn assert_independent_firm_receipts(f: &Fixture, asset_id: Uuid) {
    let firms: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM inbox_attachment_receipt WHERE asset_id=$1")
            .bind(asset_id)
            .fetch_one(f.pg.pool())
            .await
            .unwrap();
    assert_eq!(
        firms, 2,
        "each Firm has an independent durable byte receipt"
    );

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM inbox_attachment_receipt WHERE firm_id=$1 AND asset_id=$2",
    )
    .bind(f.firm)
    .bind(asset_id)
    .fetch_one(f.pg.pool())
    .await
    .unwrap();
    assert_eq!(count, 1, "retry preserves one durable Firm receipt");
}

async fn ensure_receipt_firm_entity(f: &Fixture) {
    let entity = crate::firms::find_by_id(&f.db, f.firm)
        .await
        .unwrap()
        .unwrap()
        .entity_id
        .unwrap();
    sqlx::query("INSERT INTO entity(id,name,entity_type_id,jurisdiction_id) SELECT $1,'Synthetic Source Firm',entity_type_id,jurisdiction_id FROM entity WHERE id=$2 ON CONFLICT(id) DO NOTHING")
        .bind(entity).bind(f.entity).execute(f.pg.pool()).await.unwrap();
}

#[tokio::test]
async fn existing_x_rows_survive_the_linkedin_import_migration() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let input = inbound(
            f.firm,
            channel::X,
            "synthetic-x-account",
            "x-before-linkedin",
            "synthetic-x-sender",
        );
        let before = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &input)
            .await
            .unwrap();
        // Model the deployed X schema before the new import column exists.
        sqlx::query("ALTER TABLE message DROP COLUMN raw_storage_key")
            .execute(f.pg.pool())
            .await
            .unwrap();
        sqlx::raw_sql(include_str!(
            "../../postgres/migrations/20261102020000_linkedin_channel_and_raw_storage.sql"
        ))
        .execute(f.pg.pool())
        .await
        .expect("the import migration must preserve existing X history");
        let stored = pg_inbox::conversation_by_id_on(&f.pg, before.conversation_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.channel, channel::X);
        let mut linkedin = input;
        linkedin.channel = channel::LINKEDIN;
        linkedin.provider_message_id = "linkedin-after-migration";
        linkedin.provider_account = "synthetic-linkedin-account";
        linkedin.external_address = "synthetic-linkedin-sender";
        let imported = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &linkedin)
            .await
            .unwrap();
        assert!(pg_inbox::message_by_id_on(&f.pg, imported.message_id)
            .await
            .unwrap()
            .unwrap()
            .raw_storage_key
            .is_none());
    })
    .await;
}

#[tokio::test]
async fn native_voice_ingest_deduplicates_and_projects_to_the_call_spine() {
    with_native_fi_fixture(assert_native_voice_ingest_deduplicates_and_projects).await;
}

async fn assert_native_voice_ingest_deduplicates_and_projects(f: Fixture) {
    let mut input = inbound(
        f.firm,
        channel::VOICE,
        "+15555550123",
        "CAnative-voice",
        "+15555550456",
    );
    input.brand_key = Some("neon");
    let first = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &input)
        .await
        .unwrap();
    assert!(!first.deduped);
    let repeated = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &input)
        .await
        .unwrap();
    assert_eq!(first.message_id, repeated.message_id);
    assert!(repeated.deduped);
    let mut later_call = input.clone();
    later_call.provider_message_id = "CAnative-voice-follow-up";
    let follow_up = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &later_call)
        .await
        .unwrap();
    assert!(!follow_up.deduped);
    assert_eq!(follow_up.conversation_id, first.conversation_id);
    let row = pg_inbox::list_intake_on(&f.pg, &f.db, f.owner)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == first.conversation_id)
        .expect("the call appears in native intake");
    assert_eq!(row.channel, channel::VOICE);
    assert_eq!(row.brand_key.as_deref(), Some("neon"));
    pg_inbox::assign_on(&f.pg, &f.db, f.owner, first.conversation_id, f.project)
        .await
        .unwrap();
    let source_ref = format!("inbox:{}", first.message_id);
    let projected = crate::communications::find_by_source(
        &f.db,
        crate::communications::channel::CALL,
        &source_ref,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(projected.project_id, f.project);
}

fn fi_mapping() -> crate::fi_import::Mapping {
    serde_json::from_value(serde_json::json!({
        "columns":{"kind":"type","direction":"way","counterparty":"phone","timestamp":["at"],"duration":"length","identity":"id","status":null},
        "kinds":{"C":"call","S":"sms"},"directions":{"I":"inbound","O":"outbound"},
        "timestamp_format":"%+","timestamp_separator":" ","timezone":{"mode":"embedded_offset"},"duration_unit":"seconds"
    })).unwrap()
}

async fn fi_scope(f: &Fixture) -> crate::fi_import::Scope {
    sqlx::query("INSERT INTO brand(name,brand_key,firm_id) VALUES('Fi Synthetic','fi-synthetic',$1) ON CONFLICT(brand_key) DO NOTHING")
        .bind(f.firm).execute(f.pg.pool()).await.unwrap();
    crate::fi_import::Scope {
        actor: f.owner,
        firm: f.firm,
        brand: "fi-synthetic".into(),
        account: crate::fi_import::account("+15555550123").unwrap(),
        project: None,
    }
}

fn fi_rows(rows: &str) -> Vec<crate::fi_import::Row> {
    let Ok(parsed) = crate::fi_import::parse(
        &fi_mapping(),
        "+15555550123",
        format!("type,way,phone,at,length,id\n{rows}\n").as_bytes(),
    ) else {
        panic!("the synthetic Fi CSV fixture must parse");
    };
    parsed
}

#[tokio::test]
async fn fi_history_is_native_idempotent_metadata_and_cannot_queue_or_dispatch() {
    with_native_fi_fixture(|f| async move {
    let scope = fi_scope(&f).await;
    let rows=fi_rows("S,O,+15555550456,2026-10-30T18:00:00Z,,sms-one\nC,I,+15555550789,2026-10-30T14:01:00.123456-04:00,61,call-one");
    let mut saved = Vec::new();
    for row in &rows {
        assert_eq!(
            crate::fi_import::preview_on(&f.pg, &scope, row)
                .await
                .unwrap(),
            crate::fi_import::Existing::New
        );
        let first = crate::test_support::ingest_fi_message_on(&f.pg, &scope, row)
            .await
            .unwrap();
        let replay = crate::test_support::ingest_fi_message_on(&f.pg, &scope, row)
            .await
            .unwrap();
        assert_eq!(first.message_id, replay.message_id);
        assert!(replay.deduped);
        let message = pg_inbox::message_by_id_on(&f.pg, first.message_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.delivery_state, delivery::RECEIVED);
        assert!(message.raw_storage_key.is_none());
        assert!(message.attachment_asset_id.is_none());
        assert_eq!(message.direction, row.metadata.direction.as_str());
        assert!(
            message.author_person_id.is_none(),
            "direction does not prove a historical human author"
        );
        pg_inbox::assign_on(&f.pg, &f.db, f.owner, first.conversation_id, f.project)
            .await
            .unwrap();
        let view =
            pg_inbox::project_thread_on(&f.pg, &f.db, f.lawyer, f.project, first.conversation_id)
                .await
                .unwrap();
        assert!(!view.can_send);
        assert!(view.can_note);
        assert!(matches!(
            pg_inbox::queue_reply_on(
                &f.pg,
                &f.db,
                f.lawyer,
                first.conversation_id,
                "must not send",
                purpose::MATTER
            )
            .await,
            Err(InboxError::Denied)
        ));
        saved.push(first);
    }
    assert!(matches!(
        pg_inbox::queue_sms_reply_on(
            &f.pg,
            &f.db,
            f.lawyer,
            saved[0].conversation_id,
            "must not send"
        )
        .await,
        Err(InboxError::Denied)
    ));
    let report = pg_inbox::dispatch_queued_on(&f.pg, &f.db, &NoTransport, None)
        .await
        .unwrap();
    assert_eq!(report.submitted, 0);
    // Even an accidentally queued historical row cannot escape the source guard.
    sqlx::query("UPDATE message SET delivery_state='queued',author_person_id=$2 WHERE id=$1")
        .bind(saved[0].message_id)
        .bind(f.lawyer)
        .execute(f.pg.pool())
        .await
        .unwrap();
    let report = pg_inbox::dispatch_queued_on(&f.pg, &f.db, &NoTransport, None)
        .await
        .unwrap();
    assert_eq!(report.suppressed, 1);
    let bills: i64 = sqlx::query_scalar("SELECT count(*) FROM billed_call")
        .fetch_one(f.pg.pool())
        .await
        .unwrap();
    assert_eq!(bills, 0);
    let links: i64 = sqlx::query_scalar("SELECT count(*) FROM inbox_message_asset")
        .fetch_one(f.pg.pool())
        .await
        .unwrap();
    assert_eq!(links, 0);
    }).await;
}

#[tokio::test]
async fn raced_fi_native_id_payloads_cannot_split_across_channels_or_replace_the_winner() {
    with_native_fi_fixture(|f| async move {
    let scope = fi_scope(&f).await;
    let Some(first) = fi_rows("C,I,+15555550456,2026-10-30T18:00:00Z,61,same-native-id")
        .into_iter()
        .next()
    else {
        panic!("the synthetic call fixture must contain a row");
    };
    let Some(second) = fi_rows("S,O,+15555550456,2026-10-30T18:00:00Z,,same-native-id")
        .into_iter()
        .next()
    else {
        panic!("the synthetic SMS fixture must contain a row");
    };
    assert!(
        first.provider_message_id == second.provider_message_id,
        "the native ID must identify the same imported event across channels"
    );
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(8));
    let mut tasks = Vec::new();
    for index in 0..8 {
        let pg = f.pg.clone();
        let scope = scope.clone();
        let barrier = barrier.clone();
        let row = if index % 2 == 0 {
            first.clone()
        } else {
            second.clone()
        };
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            crate::fi_import::ingest_on(&pg, &scope, &row).await
        }));
    }
    let mut successes = 0;
    for task in tasks {
        match task.await.unwrap() {
            Ok(_) => successes += 1,
            Err(
                crate::fi_import::FiImportError::Busy | crate::fi_import::FiImportError::Conflict,
            ) => {}
            Err(error) => panic!("unexpected ingest error: {error}"),
        }
    }
    assert!(successes > 0);
    let a = crate::fi_import::preview_on(&f.pg, &scope, &first)
        .await
        .unwrap();
    let b = crate::fi_import::preview_on(&f.pg, &scope, &second)
        .await
        .unwrap();
    assert!(matches!(
        (a, b),
        (
            crate::fi_import::Existing::Identical,
            crate::fi_import::Existing::Conflict
        ) | (
            crate::fi_import::Existing::Conflict,
            crate::fi_import::Existing::Identical
        )
    ));
    let losing = if a == crate::fi_import::Existing::Conflict {
        &first
    } else {
        &second
    };
    assert_eq!(
        crate::test_support::ingest_fi_message_on(&f.pg, &scope, losing)
            .await
            .unwrap_err(),
        crate::fi_import::FiImportError::Conflict
    );
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM inbox_ingress WHERE firm_id=$1 AND provider_account=$2 AND provider_message_id=$3")
        .bind(f.firm).bind(&scope.account).bind(&first.provider_message_id).fetch_one(f.pg.pool()).await.unwrap();
    assert_eq!(count, 1);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM message")
        .fetch_one(f.pg.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);
    }).await;
}

#[tokio::test]
async fn identical_fi_replays_preserve_reviewed_history_and_new_events_reopen_it() {
    with_native_fi_fixture(|f| async move {
    for kind in ["C", "S"] {
        let mut scope = fi_scope(&f).await;
        let duration = if kind == "C" { "61" } else { "" };
        let rows = fi_rows(&format!("{kind},I,+15555550456,2026-10-30T18:00:00Z,{duration},read-{kind}-one\n{kind},I,+15555550456,2026-10-30T18:01:00Z,{duration},read-{kind}-two"));
        let saved = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
            .await
            .unwrap();
        for project in [None, Some(f.project)] {
            scope.project = project;
            if project.is_some() {
                crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
                    .await
                    .unwrap();
                let assigned = pg_inbox::conversation_by_id_on(&f.pg, saved.conversation_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(assigned.unread, "new Project attribution requires review");
                assert_eq!(assigned.project_id, project);
            }
            sqlx::query("UPDATE inbox_conversation SET unread=false,updated_at=now() WHERE id=$1")
                .bind(saved.conversation_id)
                .execute(f.pg.pool())
                .await
                .unwrap();
            let before = pg_inbox::conversation_by_id_on(&f.pg, saved.conversation_id)
                .await
                .unwrap()
                .unwrap();
            let replay = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
                .await
                .unwrap();
            assert!(replay.deduped);
            assert_eq!(replay.message_id, saved.message_id);
            if let Some(project) = project {
                pg_inbox::assign_on(&f.pg, &f.db, f.owner, saved.conversation_id, project)
                    .await
                    .unwrap();
            }
            let after = pg_inbox::conversation_by_id_on(&f.pg, saved.conversation_id)
                .await
                .unwrap()
                .unwrap();
            assert!(
                !after.unread,
                "identical replay must preserve reviewed history"
            );
            assert_eq!(
                after.updated_at, before.updated_at,
                "identical replay must preserve Inbox ordering"
            );
        }
        let new_event = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[1])
            .await
            .unwrap();
        assert!(!new_event.deduped);
        assert_eq!(new_event.conversation_id, saved.conversation_id);
        let changed = pg_inbox::conversation_by_id_on(&f.pg, saved.conversation_id)
            .await
            .unwrap()
            .unwrap();
        assert!(
            changed.unread,
            "a new event must reopen its thread for review"
        );
    }
    }).await;
}

#[tokio::test]
async fn fi_import_lock_prevents_assignment_until_destination_verification_finishes() {
    with_native_fi_fixture(|f| async move {
    let mut scope = fi_scope(&f).await;
    let rows = fi_rows("S,I,+15555550456,2026-10-30T18:00:00Z,,before-assignment\nS,I,+15555550456,2026-10-30T18:01:00Z,,during-import");
    let first = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
        .await
        .unwrap();
    scope.project = Some(f.project);
    let mut import_guard = f.pg.pool().begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('google_fi:import:v1',168))")
        .execute(&mut *import_guard)
        .await
        .unwrap();
    for result in [
        pg_inbox::assign_on(&f.pg, &f.db, f.owner, first.conversation_id, f.project).await,
        pg_inbox::assign_for_triage_review_on(
            &f.pg,
            &f.db,
            f.owner,
            first.conversation_id,
            f.project,
        )
        .await,
    ] {
        assert!(
            matches!(result, Err(InboxError::Invalid(_))),
            "assignment must yield while an import is checking its destination"
        );
    }
    let conversation = pg_inbox::conversation_by_id_on(&f.pg, first.conversation_id)
        .await
        .unwrap()
        .unwrap();
    assert!(conversation.project_id.is_none());
    import_guard.rollback().await.unwrap();
    let saved = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[1])
        .await
        .unwrap();
    assert_eq!(saved.conversation_id, first.conversation_id);
    pg_inbox::assign_on(&f.pg, &f.db, f.owner, saved.conversation_id, f.project)
        .await
        .unwrap();
    assert_eq!(
        crate::fi_import::preview_on(&f.pg, &scope, &rows[1])
            .await
            .unwrap(),
        crate::fi_import::Existing::Identical
    );
    }).await;
}

/// Assigning a conversation scopes the email thread it carries.
#[tokio::test]
async fn an_assignment_scopes_the_linked_email_thread_to_its_matter() {
    with_native_fi_fixture(|f| async move {
        let scope = fi_scope(&f).await;
        let rows = fi_rows("S,I,+15555550456,2026-10-30T18:00:00Z,,synthetic");
        let saved = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
            .await
            .unwrap();
        let thread = crate::email_conversations::open(
            &f.db,
            &crate::email_conversations::NewConversation {
                firm_id: None,
                token: "synthetic-thread",
                external_email: "sender@example.test",
                external_name: None,
                subject: "Synthetic thread",
                person_id: None,
                notation_id: None,
            },
        )
        .await
        .unwrap();
        sqlx::query("UPDATE inbox_conversation SET email_conversation_id=$2 WHERE id=$1")
            .bind(saved.conversation_id)
            .bind(thread)
            .execute(f.pg.pool())
            .await
            .unwrap();
        let assigned =
            pg_inbox::assign_on(&f.pg, &f.db, f.owner, saved.conversation_id, f.project).await;
        assert_eq!(assigned.unwrap().to_project_id, f.project);
        let thread = crate::email_conversations::by_id(&f.db, thread)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (thread.firm_id, thread.project_id),
            (Some(f.firm), Some(f.project))
        );
    })
    .await;
}

#[tokio::test]
async fn native_relay_requires_a_current_person_eligible_role_and_native_thread() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let missing_thread = Uuid::now_v7();
        assert!(
            !pg_inbox::clerk_may_relay_email_thread_on(
                &f.pg,
                &f.db,
                Uuid::now_v7(),
                missing_thread
            )
            .await
            .unwrap(),
            "a missing Person cannot obtain relay authority"
        );
        assert!(
            !pg_inbox::clerk_may_relay_email_thread_on(&f.pg, &f.db, f.owner, missing_thread)
                .await
                .unwrap(),
            "Owner role alone is not Lawyer or Clerk relay participation"
        );
        assert!(
            !pg_inbox::clerk_may_relay_email_thread_on(&f.pg, &f.db, f.lawyer, missing_thread)
                .await
                .unwrap(),
            "Project participation cannot manufacture a native email thread"
        );
        assert_eq!(
            conversation_count(&f.pg).await,
            0,
            "denied reads cannot create a thread"
        );
    })
    .await;
}

/// The review door uses its own canonical Admin/participation admission, but
/// cannot bypass initial call attribution or leave a completed bill parked.
async fn assert_public_native_call_and_fi_triage_coordination(f: &Fixture) {
    let admin = persons::create(
        &f.db,
        &NewPerson::with_role(
            "Review Admin",
            "voice-review-admin@example.test",
            Role::Admin,
        ),
    )
    .await
    .unwrap()
    .id;
    sqlx::query("INSERT INTO person (id,name,email,role) VALUES ($1,'Review Admin','voice-review-admin@example.test','admin') ON CONFLICT (id) DO NOTHING")
        .bind(admin).execute(f.pg.pool()).await.unwrap();
    firms::ensure_membership(
        &f.db,
        &firms::NewPersonFirmRole {
            person_id: admin,
            firm_id: f.firm,
            membership: firms::FirmMembership::Admin,
            is_dri: false,
        },
    )
    .await
    .unwrap();
    let outsider = persons::create(
        &f.db,
        &NewPerson::with_role(
            "Other Admin",
            "voice-review-other@example.test",
            Role::Admin,
        ),
    )
    .await
    .unwrap()
    .id;
    let other = seed_fi_project(
        &f.pg,
        &f.db,
        f.entity,
        f.firm,
        "voice-review-other",
        "Other review matter",
    )
    .await;
    assert_native_voice_review_attribution(f, admin, outsider, other).await;
    assert_native_fi_review_attribution(f, admin, other).await;
    assert_native_live_sms_review_moves(f, admin, other).await;
}

async fn assert_native_voice_review_attribution(
    f: &Fixture,
    admin: Uuid,
    outsider: Uuid,
    other: Uuid,
) {
    use crate::billed_calls::{self, NewBilledCall};
    let voice = inbound(
        f.firm,
        channel::VOICE,
        "+15555550144",
        "CAreview-native",
        "+15555550145",
    );
    let saved = crate::inbox::ingest_inbound(&f.db, &voice).await.unwrap();
    let input = NewBilledCall {
        call_sid: "CAreview-native".into(),
        conversation_id: saved.conversation_id,
        firm_id: f.firm,
        duration_seconds: 361,
        call_started_at: "2026-10-30T18:00:00Z".parse().unwrap(),
    };
    let before = billed_calls::record(&f.pg, &input).await.unwrap();
    assert!(matches!(
        crate::inbox::assign_for_triage_review(&f.db, outsider, saved.conversation_id, f.project)
            .await,
        Err(InboxError::Denied)
    ));
    assert!(billed_calls::find_by_call_sid(&f.pg, &input.call_sid)
        .await
        .unwrap()
        .unwrap()
        .project_id
        .is_none());
    let first =
        crate::inbox::assign_for_triage_review(&f.db, admin, saved.conversation_id, f.project)
            .await
            .unwrap();
    let again =
        crate::inbox::assign_for_triage_review(&f.db, admin, saved.conversation_id, f.project)
            .await
            .unwrap();
    assert_eq!(first.id, again.id);
    assert!(matches!(
        crate::inbox::assign_for_triage_review(&f.db, admin, saved.conversation_id, other).await,
        Err(InboxError::Denied)
    ));
    let bill = billed_calls::find_by_call_sid(&f.pg, &input.call_sid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bill.project_id, Some(f.project));
    assert_eq!(
        (bill.duration_seconds, bill.tenths, bill.call_started_at),
        (
            before.duration_seconds,
            before.tenths,
            before.call_started_at
        )
    );
    assert_eq!(
        crate::inbox::conversation_by_id(&f.db, saved.conversation_id)
            .await
            .unwrap()
            .unwrap()
            .project_id,
        Some(f.project)
    );
}

async fn assert_native_fi_review_attribution(f: &Fixture, admin: Uuid, other: Uuid) {
    let scope = fi_scope(f).await;
    let rows = fi_rows("S,O,+15555550456,2026-10-30T18:00:00Z,,review-fi-sms");
    let history = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
        .await
        .unwrap();
    let assignment =
        crate::inbox::assign_for_triage_review(&f.db, admin, history.conversation_id, f.project)
            .await
            .unwrap();
    assert_eq!(
        crate::inbox::assign_for_triage_review(&f.db, admin, history.conversation_id, f.project)
            .await
            .unwrap()
            .id,
        assignment.id
    );
    assert!(matches!(
        crate::inbox::assign_for_triage_review(&f.db, admin, history.conversation_id, other).await,
        Err(InboxError::Denied)
    ));
    let bills: i64 =
        sqlx::query_scalar("SELECT count(*) FROM billed_call WHERE conversation_id=$1")
            .bind(history.conversation_id)
            .fetch_one(f.pg.pool())
            .await
            .unwrap();
    assert_eq!(
        bills, 0,
        "Fi history never fabricates billable provider calls"
    );
    assert!(crate::inbox::message_by_id(&f.db, history.message_id)
        .await
        .unwrap()
        .unwrap()
        .author_person_id
        .is_none());
}

async fn assert_native_live_sms_review_moves(f: &Fixture, admin: Uuid, other: Uuid) {
    // Candidate behavior remains unchanged for ordinary live SMS review moves.
    let sms = inbound(
        f.firm,
        channel::SMS,
        "+15555550144",
        "SMreview-live",
        "+15555550146",
    );
    let live = crate::inbox::ingest_inbound(&f.db, &sms).await.unwrap();
    crate::inbox::assign_for_triage_review(&f.db, admin, live.conversation_id, f.project)
        .await
        .unwrap();
    crate::inbox::assign_for_triage_review(&f.db, admin, live.conversation_id, other)
        .await
        .unwrap();
    assert_eq!(
        crate::inbox::conversation_by_id(&f.db, live.conversation_id)
            .await
            .unwrap()
            .unwrap()
            .project_id,
        Some(other)
    );
}

async fn native_voice_reply_fixture(f: &Fixture) -> (Uuid, Uuid) {
    let clerk = persons::create(
        &f.db,
        &NewPerson::with_role("Voice Clerk", "voice-clerk@example.com", Role::Clerk),
    )
    .await
    .unwrap()
    .id;
    projects::add_participation(
        &f.db,
        f.project,
        clerk,
        projects::participation_for_role(Role::Clerk),
    )
    .await
    .unwrap();
    sqlx::query("INSERT INTO person(id,name,email,role) VALUES($1,'Voice Clerk','voice-clerk@example.com','clerk') ON CONFLICT (id) DO NOTHING").bind(clerk).execute(f.pg.pool()).await.unwrap();
    let mut input = inbound(
        f.firm,
        channel::VOICE,
        "+12025550100",
        "CAvoice-reply-guard",
        "+12025550101",
    );
    input.project_id = Some(f.project);
    let saved = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &input)
        .await
        .unwrap();
    (clerk, saved.conversation_id)
}

#[tokio::test]
async fn native_voice_threads_allow_internal_notes_without_offering_replies() {
    with_native_fi_fixture(assert_native_voice_threads_allow_internal_notes).await;
}

async fn assert_native_voice_threads_allow_internal_notes(f: Fixture) {
    let (clerk, conversation) = native_voice_reply_fixture(&f).await;
    for actor in [f.lawyer, clerk] {
        let view = pg_inbox::project_thread_on(&f.pg, &f.db, actor, f.project, conversation)
            .await
            .unwrap();
        assert!(view.can_note, "participating firm people may note a call");
        assert!(!view.can_send, "VOICE has no outbound reply transport");
        assert_eq!(view.next_action, "Leave an internal note");
        let rows = pg_inbox::list_project_on(&f.pg, &f.db, actor, f.project)
            .await
            .unwrap();
        assert_eq!(
            rows.iter()
                .find(|r| r.id == conversation)
                .unwrap()
                .next_action,
            "Leave an internal note"
        );
        let note = pg_inbox::post_note_on(
            &f.pg,
            &f.db,
            actor,
            conversation,
            "Synthetic call follow-up",
        )
        .await
        .unwrap();
        assert_eq!(
            pg_inbox::message_by_id_on(&f.pg, note)
                .await
                .unwrap()
                .unwrap()
                .direction,
            direction::INTERNAL
        );
    }
}

#[tokio::test]
async fn native_voice_reply_refusal_creates_no_pending_outbound_message() {
    with_native_fi_fixture(assert_native_voice_reply_refusal).await;
}

async fn assert_native_voice_reply_refusal(f: Fixture) {
    let (clerk, conversation) = native_voice_reply_fixture(&f).await;
    for actor in [f.lawyer, clerk] {
        assert!(
            matches!(
                pg_inbox::queue_reply_on(
                    &f.pg,
                    &f.db,
                    actor,
                    conversation,
                    "Synthetic reply",
                    purpose::MATTER
                )
                .await,
                Err(InboxError::Denied)
            ),
            "VOICE replies must be refused before queue creation"
        );
    }
    let outbound: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM message WHERE conversation_id=$1 AND direction='outbound'",
    )
    .bind(conversation)
    .fetch_one(f.pg.pool())
    .await
    .unwrap();
    assert_eq!(
        outbound, 0,
        "refused call replies leave no pending outbound Messages"
    );
}

#[tokio::test]
async fn native_existing_voice_outbound_rows_never_reach_the_transport() {
    with_native_fi_fixture(assert_native_existing_voice_outbound_rows).await;
}

async fn assert_native_existing_voice_outbound_rows(f: Fixture) {
    let (_, conversation) = native_voice_reply_fixture(&f).await;
    let mut ids = Vec::new();
    for state in [delivery::FAILED, delivery::QUEUED] {
        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO message(id,conversation_id,direction,body,author_person_id,delivery_state,purpose,occurred_at,inserted_at,updated_at) VALUES($1,$2,'outbound','Synthetic prior reply',$3,$4,'matter','2026-11-02T00:00:00Z',now(),now())")
            .bind(id).bind(conversation).bind(f.lawyer).bind(state).execute(f.pg.pool()).await.unwrap();
        ids.push(id);
    }
    let report = pg_inbox::dispatch_queued_on(&f.pg, &f.db, &NoTransport, None)
        .await
        .unwrap();
    assert_eq!(report.suppressed, 1);
    for (id, state) in ids
        .into_iter()
        .zip([delivery::FAILED, delivery::SUPPRESSED])
    {
        assert_eq!(
            pg_inbox::message_by_id_on(&f.pg, id)
                .await
                .unwrap()
                .unwrap()
                .delivery_state,
            state
        );
    }
}

#[tokio::test]
async fn fi_project_destination_is_reserved_before_any_history_commit() {
    const CHILD: &str = "NAVIGATOR_TEST_FI_ATOMIC_DESTINATION_CHILD";
    let Ok(case) = std::env::var(CHILD) else {
        let name = format!(
            "{}::fi_project_destination_is_reserved_before_any_history_commit",
            module_path!().split_once("::").unwrap().1
        );
        for case in [
            "new_call",
            "new_sms",
            "replay_call",
            "replay_sms",
            "race_call",
            "race_sms",
            "group_call",
            "group_sms",
            "reviewed_call",
            "reviewed_sms",
        ] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &name, "--nocapture"])
                .env(CHILD, case)
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "Fi destination {case}: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    };
    with_native_fi_fixture(|f| async move {
        let kind = if case.ends_with("sms") { "S" } else { "C" };
        if case.starts_with("reviewed") {
            assert_fi_identical_replay_preserves_reviewed_state(&f, kind).await;
        } else if case.starts_with("group") {
            assert_fi_project_batches_reuse_the_selected_thread(&f, kind).await;
        } else if case.starts_with("race") {
            assert_fi_assignment_cannot_cross_commit(&f, kind).await;
        } else {
            assert_fi_project_is_pinned_before_return(&f, kind, case.starts_with("replay")).await;
        }
    })
    .await;
}

async fn assert_fi_project_is_pinned_before_return(f: &Fixture, kind: &str, parked: bool) {
    let mut scope = fi_scope(f).await;
    scope.project = Some(f.project);
    let duration = if kind == "C" { "61" } else { "" };
    let Some(row) = fi_rows(&format!(
        "{kind},I,+15555550456,2026-10-30T18:00:00Z,{duration},pin-one"
    ))
    .into_iter()
    .next() else {
        panic!("the synthetic Fi fixture must contain a row");
    };
    if parked {
        scope.project = None;
        crate::test_support::ingest_fi_message_on(&f.pg, &scope, &row)
            .await
            .unwrap();
        scope.project = Some(f.project);
    }
    let saved = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &row)
        .await
        .unwrap();
    let conversation = pg_inbox::conversation_by_id_on(&f.pg, saved.conversation_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        conversation.project_id,
        Some(f.project),
        "requested Project must already be pinned before the API's later attribution call"
    );
    let audit:(Option<Uuid>,Uuid)=sqlx::query_as("SELECT from_project_id,actor_person_id FROM inbox_assignment WHERE conversation_id=$1 AND to_project_id=$2")
        .bind(saved.conversation_id).bind(f.project).fetch_one(f.pg.pool()).await.unwrap();
    assert_eq!(
        audit,
        (None, f.owner),
        "initial attribution keeps its authenticated actor and unassigned origin"
    );
    let replay = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &row)
        .await
        .unwrap();
    assert_eq!(saved.message_id, replay.message_id);
    assert!(replay.deduped);
    let other = seed_fi_project(&f.pg, &f.db, f.entity, f.firm, "fi-other", "Fi other").await;
    let mut wrong = scope.clone();
    wrong.project = Some(other);
    assert!(
        matches!(
            crate::test_support::ingest_fi_message_on(&f.pg, &wrong, &row).await,
            Err(crate::fi_import::FiImportError::Conflict)
        ),
        "a conflicting replay must leave history and its Project unchanged"
    );
    let mut unscoped = scope.clone();
    unscoped.project = None;
    assert!(
        crate::test_support::ingest_fi_message_on(&f.pg, &unscoped, &row)
            .await
            .unwrap()
            .deduped
    );
    assert_eq!(
        pg_inbox::conversation_by_id_on(&f.pg, saved.conversation_id)
            .await
            .unwrap()
            .unwrap()
            .project_id,
        Some(f.project),
        "unscoped replay must not unassign history"
    );
    assert!(
        crate::inbox::assign(&f.db, f.owner, saved.conversation_id, other)
            .await
            .is_err(),
        "a later competing destination cannot move committed Fi history"
    );
    let repaired = crate::inbox::assign(&f.db, f.owner, saved.conversation_id, f.project)
        .await
        .unwrap();
    assert_eq!(repaired.from_project_id, None);
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM inbox_assignment WHERE conversation_id=$1")
            .bind(saved.conversation_id)
            .fetch_one(f.pg.pool())
            .await
            .unwrap();
    assert_eq!(
        count, 1,
        "same-target projection repair reuses the atomic attribution audit"
    );
    assert_fi_history_has_no_author_or_billing(f, &saved).await;
}

async fn assert_fi_history_has_no_author_or_billing(
    f: &Fixture,
    saved: &crate::inbox::IngestedInbound,
) {
    let message = pg_inbox::message_by_id_on(&f.pg, saved.message_id)
        .await
        .unwrap()
        .unwrap();
    assert!(message.author_person_id.is_none());
    assert!(message.raw_storage_key.is_none());
    assert_eq!(message.delivery_state, delivery::RECEIVED);
    let bills: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM billed_call WHERE conversation_id=$1")
            .bind(saved.conversation_id)
            .fetch_one(f.pg.pool())
            .await
            .unwrap();
    assert_eq!(bills, 0);
}

async fn assert_fi_assignment_cannot_cross_commit(f: &Fixture, kind: &str) {
    let mut scope = fi_scope(f).await;
    let duration = if kind == "C" { "61" } else { "" };
    let rows=fi_rows(&format!("{kind},I,+15555550456,2026-10-30T18:00:00Z,{duration},race-first\n{kind},I,+15555550456,2026-10-30T18:01:00Z,{duration},race-second"));
    let first = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
        .await
        .unwrap();
    let destination = seed_fi_project(
        &f.pg,
        &f.db,
        f.entity,
        f.firm,
        "fi-destination",
        "Fi destination",
    )
    .await;
    scope.project = Some(destination);
    // Only this synthetic row pauses, after native thread selection and before INSERT commits.
    let trigger=format!("CREATE FUNCTION fi_insert_latch() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.provider_message_id='{}' THEN PERFORM pg_advisory_xact_lock(168765432); END IF; RETURN NEW; END $$; CREATE TRIGGER fi_insert_latch BEFORE INSERT ON message FOR EACH ROW EXECUTE FUNCTION fi_insert_latch();",rows[1].provider_message_id);
    // The interpolated identity is generated by the canonical Fi parser from synthetic fixture CSV.
    sqlx::raw_sql(sqlx::AssertSqlSafe(trigger.as_str()))
        .execute(f.pg.pool())
        .await
        .unwrap();
    let mut blocker = f.pg.pool().begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(168765432)")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let pg = f.pg.clone();
    let row = rows[1].clone();
    let importer =
        tokio::spawn(async move { crate::fi_import::ingest_on(&pg, &scope, &row).await });
    let paused=tokio::time::timeout(std::time::Duration::from_secs(10),async {
        loop {
            let waiting:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_locks WHERE locktype='advisory' AND database=(SELECT oid FROM pg_database WHERE datname=current_database()) AND classid=0 AND objid=168765432 AND objsubid=1 AND NOT granted)").fetch_one(f.pg.pool()).await.unwrap();
            if waiting{break;}
            tokio::task::yield_now().await;
        }
    }).await;
    if paused.is_err() {
        blocker.rollback().await.unwrap();
        let _ = importer.await;
        panic!("synthetic Fi INSERT did not reach its latch");
    }
    let assigned = crate::billed_calls::assign_conversation(
        &f.pg,
        &f.db,
        f.owner,
        first.conversation_id,
        f.project,
    )
    .await;
    blocker.rollback().await.unwrap();
    let result = importer.await.unwrap();
    sqlx::raw_sql("DROP TRIGGER fi_insert_latch ON message; DROP FUNCTION fi_insert_latch();")
        .execute(f.pg.pool())
        .await
        .unwrap();
    let persisted: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM message WHERE provider_message_id=$1")
            .bind(&rows[1].provider_message_id)
            .fetch_one(f.pg.pool())
            .await
            .unwrap();
    assert!(!(matches!(&result,Err(crate::fi_import::FiImportError::Conflict))&&persisted>0),"Conflict must roll back the current Fi row, not leave hidden history under the competing Project");
    assert!(
        assigned.is_err(),
        "assignment must share the import's Conversation fence"
    );
    let saved = result.unwrap();
    assert_eq!(persisted, 1);
    assert_eq!(saved.conversation_id, first.conversation_id);
    assert_eq!(
        pg_inbox::conversation_by_id_on(&f.pg, saved.conversation_id)
            .await
            .unwrap()
            .unwrap()
            .project_id,
        Some(destination)
    );
}

async fn assert_fi_project_batches_reuse_the_selected_thread(f: &Fixture, kind: &str) {
    let mut scope = fi_scope(f).await;
    scope.project = Some(f.project);
    let duration = if kind == "C" { "61" } else { "" };
    let csv = (0..7)
        .map(|index| {
            format!("{kind},I,+15555550456,2026-10-30T18:0{index}:00Z,{duration},group-{index}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let rows = fi_rows(&csv);
    let first = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
        .await
        .unwrap();
    let second = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[1])
        .await
        .unwrap();
    assert_eq!(
        second.conversation_id, first.conversation_id,
        "new Fi events for the selected Project, phone and channel must share one thread"
    );
    assert_ne!(second.message_id, first.message_id);
    let replay = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[1])
        .await
        .unwrap();
    assert!(replay.deduped);
    assert_eq!(replay.message_id, second.message_id);
    scope.project = None;
    let parked = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[2])
        .await
        .unwrap();
    assert_ne!(
        parked.conversation_id, first.conversation_id,
        "unscoped new history cannot join a Project thread"
    );
    let other = seed_fi_project(
        &f.pg,
        &f.db,
        f.entity,
        f.firm,
        "fi-group-other",
        "Fi group other",
    )
    .await;
    scope.project = Some(other);
    let other_saved = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[3])
        .await
        .unwrap();
    assert_eq!(
        other_saved.conversation_id, parked.conversation_id,
        "targeted ingestion can still claim an existing parked thread"
    );
    assert_ne!(
        other_saved.conversation_id, first.conversation_id,
        "another Project cannot capture the selected thread"
    );
    scope.project = Some(f.project);
    let third = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[4])
        .await
        .unwrap();
    assert_eq!(third.conversation_id, first.conversation_id);
    scope.project = None;
    let still_parked = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[5])
        .await
        .unwrap();
    scope.project = Some(f.project);
    let fourth = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[6])
        .await
        .unwrap();
    assert_eq!(
        fourth.conversation_id, first.conversation_id,
        "prefer the selected Project over an unrelated parked thread"
    );
    assert_eq!(
        pg_inbox::conversation_by_id_on(&f.pg, still_parked.conversation_id)
            .await
            .unwrap()
            .unwrap()
            .project_id,
        None
    );
    assert_fi_group_audit_and_messages(f, first.conversation_id).await;
}

async fn assert_fi_group_audit_and_messages(f: &Fixture, conversation: Uuid) {
    for _ in 0..5 {
        let assignment = crate::inbox::assign(&f.db, f.owner, conversation, f.project)
            .await
            .unwrap();
        // An immediate repeat must not meet the lock this call took.
        let held: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_locks JOIN pg_database d ON d.oid=database \
             WHERE locktype='advisory' AND d.datname=current_database()",
        )
        .fetch_one(f.pg.pool())
        .await
        .unwrap();
        assert_eq!(held, 0, "assignment returns after its locks are released");
        assert_eq!(assignment.from_project_id, None);
        assert_eq!(assignment.actor_person_id, f.owner);
    }
    let audits: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM inbox_assignment WHERE conversation_id=$1")
            .bind(conversation)
            .fetch_one(f.pg.pool())
            .await
            .unwrap();
    assert_eq!(
        audits, 1,
        "grouping and projection repair keep one initial assignment audit"
    );
    let messages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM message WHERE conversation_id=$1")
        .bind(conversation)
        .fetch_one(f.pg.pool())
        .await
        .unwrap();
    assert_eq!(
        messages, 4,
        "all distinct events remain separate Messages in the same thread"
    );
}

async fn assert_fi_identical_replay_preserves_reviewed_state(f: &Fixture, kind: &str) {
    let mut scope = fi_scope(f).await;
    let duration = if kind == "C" { "61" } else { "" };
    let rows=fi_rows(&format!("{kind},I,+15555550456,2026-10-30T18:00:00Z,{duration},reviewed-first\n{kind},I,+15555550456,2026-10-30T18:01:00Z,{duration},reviewed-second"));
    let saved = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
        .await
        .unwrap();
    let past: chrono::DateTime<chrono::Utc> = "2020-01-02T03:04:05Z".parse().unwrap();
    sqlx::query("UPDATE inbox_conversation SET unread=false,updated_at=$2 WHERE id=$1")
        .bind(saved.conversation_id)
        .bind(past)
        .execute(f.pg.pool())
        .await
        .unwrap();
    let replay = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
        .await
        .unwrap();
    assert!(replay.deduped);
    assert_eq!(
        fi_reviewed_state(f, saved.conversation_id).await,
        (false, past),
        "unchanged unscoped history must preserve review status and timestamp"
    );
    scope.project = Some(f.project);
    crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
        .await
        .unwrap();
    let pinned = fi_reviewed_state(f, saved.conversation_id).await;
    assert!(pinned.0);
    assert!(
        pinned.1 > past,
        "initial Project attribution must update review state"
    );
    let audits:i64=sqlx::query_scalar("SELECT COUNT(*) FROM inbox_assignment WHERE conversation_id=$1 AND from_project_id IS NULL AND to_project_id=$2").bind(saved.conversation_id).bind(f.project).fetch_one(f.pg.pool()).await.unwrap();
    assert_eq!(audits, 1);
    sqlx::query("UPDATE inbox_conversation SET unread=false,updated_at=$2 WHERE id=$1")
        .bind(saved.conversation_id)
        .bind(past)
        .execute(f.pg.pool())
        .await
        .unwrap();
    crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
        .await
        .unwrap();
    assert_eq!(
        fi_reviewed_state(f, saved.conversation_id).await,
        (false, past),
        "identical same-Project replay must not reopen reviewed history"
    );
    scope.project = None;
    crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[0])
        .await
        .unwrap();
    assert_eq!(
        fi_reviewed_state(f, saved.conversation_id).await,
        (false, past),
        "unscoped replay of attributed history must not reopen it"
    );
    scope.project = Some(f.project);
    let fresh = crate::test_support::ingest_fi_message_on(&f.pg, &scope, &rows[1])
        .await
        .unwrap();
    assert!(!fresh.deduped);
    assert_eq!(fresh.conversation_id, saved.conversation_id);
    let changed = fi_reviewed_state(f, saved.conversation_id).await;
    assert!(changed.0);
    assert!(
        changed.1 > past,
        "a fresh event in the reused thread must reopen it"
    );
}

async fn fi_reviewed_state(
    f: &Fixture,
    conversation: Uuid,
) -> (bool, chrono::DateTime<chrono::Utc>) {
    sqlx::query_as("SELECT unread,updated_at FROM inbox_conversation WHERE id=$1")
        .bind(conversation)
        .fetch_one(f.pg.pool())
        .await
        .unwrap()
}

/// Remove rows whatever still refers to them, as a purge would.
fn purge_rows(statements: &str) -> String {
    format!("SET session_replication_role=replica; {statements}; RESET session_replication_role")
}

#[tokio::test]
async fn a_receipt_for_mail_removed_meanwhile_still_names_its_message() {
    use crate::faulty_postgres::refused_after_interleaving;
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let (firm, pg) = (f.firm, f.pg.clone());
        for (reference, incoming, removed) in [
            ("failed", delivery::FAILED, None),
            (
                "no-conversation",
                delivery::DELIVERED,
                Some("FROM inbox_conversation WHERE id"),
            ),
            (
                "no-message",
                delivery::DELIVERED,
                Some("FROM message WHERE id"),
            ),
        ] {
            let saved = assigned_email(&f, reference).await;
            sqlx::query("UPDATE message SET provider_ref=$2 WHERE id=$1")
                .bind(saved.message_id)
                .bind(reference)
                .execute(pg.pool())
                .await
                .unwrap();
            let account = "inbox@example.com";
            let Some(before) = removed else {
                let applied = pg_inbox::apply_delivery_on(
                    &pg,
                    &f.db,
                    firm,
                    channel::EMAIL,
                    account,
                    reference,
                    incoming,
                );
                assert_eq!(applied.await.unwrap(), Some(saved.message_id));
                continue;
            };
            let removal = purge_rows(&format!(
                "DELETE FROM message WHERE id='{}'; DELETE FROM inbox_conversation WHERE id='{}'",
                saved.message_id, saved.conversation_id
            ));
            let refused = refused_after_interleaving(&pg, before, &removal, &mut |db, pg| {
                Box::pin(async move {
                    let applied = pg_inbox::apply_delivery_on(
                        &pg,
                        &db,
                        firm,
                        channel::EMAIL,
                        account,
                        reference,
                        incoming,
                    );
                    assert_eq!(applied.await.unwrap(), Some(saved.message_id));
                    false
                })
            })
            .await;
            assert!(!refused);
        }
    })
    .await;
}

#[tokio::test]
async fn mail_with_no_place_on_the_record_is_not_attributed_and_a_race_files_one_copy() {
    use crate::faulty_postgres::refused_after_interleaving;
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let (owner, project) = (f.owner, f.project);
        let receive = async |channel_name: &str, id: &str| {
            let message = inbound(f.firm, channel_name, "inbox@example.com", id, "sender@example.com");
            pg_inbox::ingest_inbound_on(&f.pg, &f.db, &message).await.unwrap()
        };
        let scraped = receive(channel::SCRAPER, "scraped-1").await.conversation_id;
        assert!(matches!(
            pg_inbox::assign_on(&f.pg, &f.db, owner, scraped, project).await,
            Err(InboxError::Denied)
        ));

        let raced = receive(channel::EMAIL, "raced-1").await;
        let (conversation, message) = (raced.conversation_id, raced.message_id);
        let rival = format!(
            "INSERT INTO communication (id,project_id,channel,direction,body,source_ref,occurred_at,inserted_at,updated_at)
             VALUES (gen_random_uuid(),'{project}','email_inbound','inbound','Hello from outside.','inbox:{message}',now(),now(),now())"
        );
        let refused = refused_after_interleaving(&f.pg, "INSERT INTO communication", &rival, &mut |db, pg| {
            Box::pin(async move {
                pg_inbox::assign_on(&pg, &db, owner, conversation, project)
                    .await
                    .is_err()
            })
        })
        .await;
        assert!(!refused);
        let filed = crate::communications::for_project(&f.db, project).await.unwrap();
        assert_eq!(filed.len(), 1);
    })
    .await;
}

/// The pool closes between the conversation read and the assignment. The caller hears a database error.
#[tokio::test]
async fn an_assignment_whose_database_closes_is_reported() {
    use crate::faulty_postgres::answers_as_the_pool_closes;
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let (owner, project, db) = (f.owner, f.project, &f.db);
        for (channel_name, account) in [
            (channel::VOICE, "inbox@example.com"),
            (channel::EMAIL, "google_fi:sample"),
        ] {
            let message = inbound(f.firm, channel_name, account, account, "+17025550100");
            let conversation = pg_inbox::ingest_inbound_on(&f.pg, db, &message)
                .await
                .unwrap()
                .conversation_id;
            let assigned = answers_as_the_pool_closes(&f.pg, &|| {
                Box::pin(async move {
                    let assigned = crate::inbox::assign(db, owner, conversation, project);
                    matches!(assigned.await, Err(InboxError::Db(_)))
                })
            })
            .await;
            assert!(assigned.contains(&true));
            let reviewed = answers_as_the_pool_closes(&f.pg, &|| {
                Box::pin(async move {
                    let assigned =
                        crate::inbox::assign_for_triage_review(db, owner, conversation, project);
                    matches!(assigned.await, Err(InboxError::Db(_)))
                })
            })
            .await;
            assert!(reviewed.contains(&true));
        }
    })
    .await;
}

#[tokio::test]
async fn a_backfill_leaves_the_link_another_writer_made() {
    use crate::faulty_postgres::refused_after_interleaving;
    with_native_fi_fixture(|f| async move {
        let message = inbound(
            f.firm,
            channel::EMAIL,
            "fixture-account",
            "raced-link",
            "raced@example.com",
        );
        let saved = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &message)
            .await
            .unwrap();
        let relink = |person: &str| {
            format!(
                "UPDATE inbox_conversation SET person_id={person} WHERE id='{}'",
                saved.conversation_id
            )
        };
        sqlx::raw_sql(sqlx::AssertSqlSafe(relink("NULL")))
            .execute(f.pg.pool())
            .await
            .unwrap();
        let winner = relink(&format!("'{}'", f.lawyer));
        let before = "UPDATE inbox_conversation SET person_id = $2";
        let refused = refused_after_interleaving(&f.pg, before, &winner, &mut |db, pg| {
            Box::pin(async move {
                let linked = pg_inbox::backfill_person_links_on(&pg, &db).await.unwrap();
                assert_eq!(linked, 0);
                false
            })
        })
        .await;
        assert!(!refused);
        let linked: Uuid =
            sqlx::query_scalar("SELECT person_id FROM inbox_conversation WHERE id=$1")
                .bind(saved.conversation_id)
                .fetch_one(f.pg.pool())
                .await
                .unwrap();
        assert_eq!(linked, f.lawyer);
    })
    .await;
}

#[tokio::test]
async fn a_backfill_links_unassociated_conversations_and_reruns_without_effect() {
    with_native_fi_fixture(assert_backfill_links_unassociated_conversations).await;
}

async fn assert_backfill_links_unassociated_conversations(f: Fixture) {
    let saved = pg_inbox::ingest_inbound_on(
        &f.pg,
        &f.db,
        &inbound(
            f.firm,
            channel::EMAIL,
            "fixture-account",
            "backfill-pg-1",
            "archived.correspondent@example.com",
        ),
    )
    .await
    .unwrap();
    // A row that predates the association: the ingest above already
    // created the Person, so the backfill must re-resolve the same
    // address, not re-create it.
    sqlx::query("UPDATE inbox_conversation SET person_id = NULL WHERE id = $1")
        .bind(saved.conversation_id)
        .execute(f.pg.pool())
        .await
        .unwrap();

    let linked = pg_inbox::backfill_person_links_on(&f.pg, &f.db)
        .await
        .unwrap();
    assert_eq!(linked, 1);
    let person_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM person WHERE email = $1::citext")
            .bind("archived.correspondent@example.com")
            .fetch_one(f.pg.pool())
            .await
            .unwrap();
    assert_eq!(person_rows, 1);
    // One Relationship Log entry still: the backfill's association is the
    // same fact the ingest already logged, and the entry dedups.
    let logs = crate::relationship_logs::all(&f.db).await.unwrap();
    assert_eq!(
        logs.iter()
            .filter(|log| log.action == crate::inbox::INBOUND_ASSOCIATION_ACTION)
            .count(),
        1
    );

    // Idempotent: a re-run finds nothing unassociated left.
    let again = pg_inbox::backfill_person_links_on(&f.pg, &f.db)
        .await
        .unwrap();
    assert_eq!(again, 0, "a re-run finds nothing left to link");
    let person_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM person WHERE email = $1::citext")
            .bind("archived.correspondent@example.com")
            .fetch_one(f.pg.pool())
            .await
            .unwrap();
    assert_eq!(person_rows, 1);
}

// These six Fi boundaries use only an exclusively owned PostgreSQL fixture.
// Historical phone/CSV fixtures remain in this original test module.
async fn with_native_fi_fixture<F, Fut>(test: F)
where
    F: FnOnce(Fixture) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    crate::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let fixture = native_fi_fixture(pg.clone()).await;
        PostgresDb::with_application_db(pg, test(fixture))
            .await
            .unwrap();
    })
    .await;
}

async fn native_fi_fixture(pg: PostgresDb) -> Fixture {
    let db = ApplicationStore::uninitialized();
    let (_, notation, _) = super::fixtures::workflow_fixture(&pg).await;
    let (project, entity): (Uuid, Uuid) = sqlx::query_as(
        "SELECT id,entity_id FROM project WHERE id=(SELECT project_id FROM notation WHERE id=$1)",
    )
    .bind(notation)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    let owner = persons::create(
        &db,
        &NewPerson::with_role("Synthetic Owner", "owner@example.test", Role::Owner),
    )
    .await
    .unwrap()
    .id;
    let lawyer = persons::create(
        &db,
        &NewPerson::with_role("Synthetic Lawyer", "lawyer@example.test", Role::Lawyer),
    )
    .await
    .unwrap()
    .id;
    let firm = firms::create(
        &db,
        &NewFirm {
            name: format!("Firm {}", Uuid::new_v4().simple()),
            status: "active".into(),
            entity_id: entity,
            admin_dri_person_id: owner,
        },
    )
    .await
    .unwrap()
    .id;
    let brand = format!("synthetic-{}", Uuid::new_v4().simple());
    crate::brands::create(
        &db,
        Role::Owner,
        Some(owner),
        &crate::brands::NewBrand {
            name: format!("Brand {}", Uuid::new_v4().simple()),
            key: brand.clone(),
            firm_id: Some(firm),
            primary_color: None,
            accent_color: None,
            typeface: None,
        },
    )
    .await
    .unwrap();
    firms::attach_own_brand(&db, Role::Owner, Some(owner), &brand)
        .await
        .unwrap();
    sqlx::query("UPDATE project SET name='Alpha Matter',firm_id=$1,brand=$2 WHERE id=$3")
        .bind(firm)
        .bind(brand)
        .bind(project)
        .execute(pg.pool())
        .await
        .unwrap();
    projects::designate_dri(&db, project, lawyer, projects::DriSide::Lawyer)
        .await
        .unwrap();
    Fixture {
        pg,
        db,
        firm,
        owner,
        lawyer,
        project,
        entity,
    }
}

async fn seed_fi_project(
    pg: &PostgresDb,
    db: &ApplicationStore,
    entity: Uuid,
    firm: Uuid,
    code: &str,
    name: &str,
) -> Uuid {
    let brand: String = sqlx::query_scalar(
        "SELECT brand_key FROM firm_brand WHERE firm_id=$1 ORDER BY brand_key LIMIT 1",
    )
    .bind(firm)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    projects::create(
        db,
        &NewProject {
            code: code.into(),
            name: name.into(),
            status: "open".into(),
            entity_id: entity,
            firm_id: Some(firm),
            brand,
            ..NewProject::default()
        },
    )
    .await
    .unwrap()
    .id
}

#[tokio::test]
async fn native_call_and_fi_triage_preserve_roles_billing_and_attribution() {
    with_native_fi_fixture(|f| async move {
        assert_public_native_call_and_fi_triage_coordination(&f).await;
    })
    .await;
}

/// The application-authority Inbox entries reach the bound PostgreSQL authority: an import ingests, a Project
/// participant previews the thread, a repeated acknowledgment is reserved once, an opt-out with nothing queued
/// suppresses nothing, and a lawyer with no such email thread may not relay it.
#[tokio::test]
async fn application_inbox_entries_reach_the_bound_authority() {
    with_native_fi_fixture(assert_application_inbox_entries).await;
}

#[allow(clippy::too_many_lines)]
async fn assert_application_inbox_entries(fixture: Fixture) {
    let imported = crate::inbox::ingest_imported(
        direction::INBOUND,
        None,
        &inbound(
            fixture.firm,
            channel::EMAIL,
            "nick@neonlaw.com",
            "imported-1",
            "sender@example.com",
        ),
    )
    .await
    .unwrap();
    assert!(!imported.deduped);
    ensure_receipt_firm_entity(&fixture).await;
    let directory = tempfile::tempdir().unwrap();
    let storage: Arc<dyn cloud::StorageService> =
        Arc::new(cloud::FsStorage::new(directory.path()).await.unwrap());
    let attachment = crate::inbox::ingest_attachment(
        &fixture.db,
        &storage,
        fixture.firm,
        None,
        "note.txt",
        "text/plain",
        b"synthetic attachment bytes",
    )
    .await
    .unwrap();
    crate::inbox::link_message_assets(
        &fixture.db,
        fixture.firm,
        imported.message_id,
        std::slice::from_ref(&attachment),
    )
    .await
    .unwrap();
    crate::inbox::set_attachment_asset(imported.message_id, attachment.asset_id)
        .await
        .unwrap();
    let message = pg_inbox::message_by_id_on(&fixture.pg, imported.message_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(message.attachment_asset_id, Some(attachment.asset_id));
    crate::inbox::backfill_person_links(&fixture.db)
        .await
        .unwrap();

    let assigned = assigned_email(&fixture, "application-entries").await;
    let thread = crate::inbox::preview_project_thread(
        &fixture.db,
        fixture.lawyer,
        fixture.project,
        assigned.conversation_id,
    )
    .await
    .unwrap();
    assert_eq!(thread.conversation.id, assigned.conversation_id);
    assert!(thread
        .messages
        .iter()
        .any(|message| message.id == assigned.message_id));
    assert!(
        crate::inbox::for_person_on_projects(Uuid::now_v7(), &[fixture.project])
            .await
            .unwrap()
            .is_empty()
    );

    let acknowledgment = crate::inbox::reserve_acknowledgment(&fixture.db, &assigned, "Received.")
        .await
        .unwrap()
        .expect("first reservation");
    assert!(
        crate::inbox::reserve_acknowledgment(&fixture.db, &assigned, "Received.")
            .await
            .unwrap()
            .is_none()
    );
    crate::inbox::acknowledgment_submitted(
        &fixture.db,
        acknowledgment,
        Some("synthetic-ack".into()),
    )
    .await
    .unwrap();
    let receipt = crate::inbox::acknowledgment_for(&fixture.db, assigned.message_id)
        .await
        .unwrap()
        .expect("reserved receipt");
    assert_eq!(receipt.delivery_state, delivery::SUBMITTED);

    assert_eq!(
        crate::inbox::record_promotional_opt_out(
            &fixture.db,
            fixture.firm,
            channel::EMAIL,
            "sender@example.com",
        )
        .await
        .unwrap(),
        0
    );
    assert!(!crate::inbox::clerk_may_relay_email_thread(
        &fixture.db,
        fixture.lawyer,
        Uuid::now_v7()
    )
    .await
    .unwrap());
}

/// A client reads only their own conversation on a Project they are on, out of
/// the trash, and only what they sent and what the firm sent them.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn a_client_reads_only_their_own_thread_without_notes_or_unsent_drafts() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let client = persons::create(
            &f.db,
            &NewPerson::with_role("Synthetic Client", "client@example.com", Role::Client),
        )
        .await
        .unwrap()
        .id;
        let other = persons::create(
            &f.db,
            &NewPerson::with_role("Other Client", "other@example.com", Role::Client),
        )
        .await
        .unwrap()
        .id;
        let elsewhere = seed_project(&f.pg, &f.db, f.entity, f.firm, "beta-matter", "Beta").await;
        let thread = |provider: &'static str, address: &'static str, project, person| {
            let f = &f;
            async move {
                let ingested = pg_inbox::ingest_inbound_on(
                    &f.pg,
                    &f.db,
                    &inbound(
                        f.firm,
                        channel::EMAIL,
                        "inbox@example.com",
                        provider,
                        address,
                    ),
                )
                .await
                .unwrap();
                pg_inbox::assign_on(&f.pg, &f.db, f.owner, ingested.conversation_id, project)
                    .await
                    .unwrap();
                sqlx::query("UPDATE inbox_conversation SET person_id = $2 WHERE id = $1")
                    .bind(ingested.conversation_id)
                    .bind(person)
                    .execute(f.pg.pool())
                    .await
                    .unwrap();
                ingested
            }
        };
        let own = thread("own", "client@example.com", f.project, client).await;
        let theirs = thread("theirs", "other@example.com", f.project, other).await;
        let moved = thread("moved", "client+b@example.com", elsewhere, client).await;
        let trashed = thread("trashed", "client+t@example.com", f.project, client).await;
        pg_inbox::set_trashed_on(&f.pg, trashed.conversation_id, true)
            .await
            .unwrap();

        let note = pg_inbox::post_note_on(&f.pg, &f.db, f.lawyer, own.conversation_id, "note")
            .await
            .unwrap();
        let sent = pg_inbox::queue_reply_on(
            &f.pg,
            &f.db,
            f.lawyer,
            own.conversation_id,
            "Sent reply.",
            purpose::MATTER,
        )
        .await
        .unwrap();
        pg_inbox::set_delivery_on(&f.pg, sent, delivery::SUBMITTED, Some("provider-1"))
            .await
            .unwrap();
        let mut held = Vec::new();
        for state in [delivery::QUEUED, delivery::FAILED, delivery::UNKNOWN] {
            let draft = pg_inbox::queue_reply_on(
                &f.pg,
                &f.db,
                f.lawyer,
                own.conversation_id,
                "Not sent.",
                purpose::MATTER,
            )
            .await
            .unwrap();
            pg_inbox::set_delivery_on(&f.pg, draft, state, None)
                .await
                .unwrap();
            held.push(draft);
        }

        let read = pg_inbox::client_thread_on(&f.pg, client, &[f.project], own.conversation_id)
            .await
            .unwrap()
            .expect("own conversation");
        let ids: Vec<Uuid> = read.messages.iter().map(|m| m.id).collect();
        assert_eq!(ids, [own.message_id, sent]);
        assert!(!ids.contains(&note) && held.iter().all(|id| !ids.contains(id)));
        assert!(
            pg_inbox::conversation_by_id_on(&f.pg, own.conversation_id)
                .await
                .unwrap()
                .unwrap()
                .unread,
            "a client's read leaves the firm's unread marker"
        );

        for (person, projects, conversation) in [
            (client, vec![f.project], theirs.conversation_id),
            (other, vec![f.project], own.conversation_id),
            (client, vec![f.project], moved.conversation_id),
            (client, vec![f.project], trashed.conversation_id),
            (client, vec![f.project], Uuid::now_v7()),
        ] {
            assert!(
                pg_inbox::client_thread_on(&f.pg, person, &projects, conversation)
                    .await
                    .unwrap()
                    .is_none(),
                "{conversation}"
            );
        }
        let found = PostgresDb::with_application_db(
            f.pg.clone(),
            crate::inbox::client_thread(client, &[elsewhere], moved.conversation_id),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(found.is_some());
    })
    .await;
}

#[tokio::test]
async fn a_delivery_that_loses_the_ingress_race_returns_the_winners_message() {
    with_native_fi_fixture(|f| async move {
        let account = "fixture-account";
        let sender = "sender@example.com";
        let won = inbound(f.firm, channel::EMAIL, account, "race-first", sender);
        let won = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &won).await.unwrap();
        // Another delivery holds the same provider id in an open transaction.
        let mut winner = f.pg.pool().begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *winner)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO inbox_ingress (id,firm_id,channel,provider_account,provider_message_id,
             message_id,inserted_at) VALUES (gen_random_uuid(),$1,'email',$2,'race-second',$3,now())",
        )
        .bind(f.firm)
        .bind(account)
        .bind(won.message_id)
        .execute(&mut *winner)
        .await
        .unwrap();
        let late = inbound(f.firm, channel::EMAIL, account, "race-second", sender);
        let (late, ()) = tokio::join!(pg_inbox::ingest_inbound_on(&f.pg, &f.db, &late), async {
            crate::test_support::until_blocked_by(&f.pg, pid).await;
            winner.commit().await.unwrap();
        });
        let late = late.unwrap();
        assert!(late.deduped);
        assert_eq!(late.message_id, won.message_id);
        assert_eq!(message_count(&f.pg).await, 1);
        assert_eq!(ingress_count(&f.pg).await, 2);
    })
    .await;
}

#[tokio::test]
async fn fi_history_refuses_a_split_id_a_changed_event_and_another_firms_project() {
    use crate::fi_import::FiImportError as Error;
    with_native_fi_fixture(|f| async move {
        let scope = fi_scope(&f).await;
        let row = |line: &str| fi_rows(line).remove(0);
        let ingest = async |scope: &crate::fi_import::Scope, row: &crate::fi_import::Row| {
            let mut tx = f.pg.pool().begin().await.unwrap();
            let outcome = pg_inbox::ingest_fi_message_in(&mut tx, scope, row).await;
            if outcome.is_ok() {
                tx.commit().await.unwrap();
            }
            outcome
        };
        let call = row("C,I,+15555550456,2026-10-30T18:00:00Z,61,synthetic-1");
        let mut elsewhere = scope.clone();
        elsewhere.project = Some(Uuid::new_v4());
        assert_eq!(
            ingest(&elsewhere, &call).await.unwrap_err(),
            Error::Conflict
        );
        assert_eq!(message_count(&f.pg).await, 0);

        let saved = ingest(&scope, &call).await.unwrap();
        let longer = row("C,I,+15555550456,2026-10-30T18:00:00Z,75,synthetic-1");
        assert_eq!(ingest(&scope, &longer).await.unwrap_err(), Error::Conflict);

        // An assignment holds the conversation: the import waits for it.
        let mut assignment = f.pg.pool().begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,168))")
            .bind(saved.conversation_id.to_string())
            .execute(&mut *assignment)
            .await
            .unwrap();
        assert_eq!(ingest(&scope, &call).await.unwrap_err(), Error::Busy);
        assignment.rollback().await.unwrap();
        assert!(ingest(&scope, &call).await.unwrap().deduped);

        // One provider id recorded for two messages is never guessed between.
        let other = row("C,I,+15555550456,2026-10-30T19:00:00Z,61,synthetic-2");
        let other = ingest(&scope, &other).await.unwrap();
        sqlx::query(
            "INSERT INTO inbox_ingress (id,firm_id,channel,provider_account,provider_message_id,
             message_id,inserted_at) VALUES (gen_random_uuid(),$1,'sms',$2,$3,$4,now())",
        )
        .bind(f.firm)
        .bind(&scope.account)
        .bind(&call.provider_message_id)
        .bind(other.message_id)
        .execute(f.pg.pool())
        .await
        .unwrap();
        assert_eq!(ingest(&scope, &call).await.unwrap_err(), Error::Conflict);
        assert_eq!(message_count(&f.pg).await, 2);
    })
    .await;
}

#[tokio::test]
async fn a_lawyers_own_address_is_never_backfilled_as_the_counterparty() {
    with_native_fi_fixture(|f| async move {
        let mail = inbound(
            f.firm,
            channel::EMAIL,
            "fixture-account",
            "own-address",
            "lawyer@example.test",
        );
        let saved = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &mail)
            .await
            .unwrap();
        let linked = pg_inbox::backfill_person_links_on(&f.pg, &f.db).await;
        assert_eq!(linked.unwrap(), 0);
        let conversation = pg_inbox::conversation_by_id_on(&f.pg, saved.conversation_id).await;
        assert_eq!(conversation.unwrap().unwrap().person_id, None);
    })
    .await;
}

#[tokio::test]
async fn mailbox_mail_needs_its_mailbox_and_is_not_filed_by_assignment() {
    with_native_fi_fixture(|f| async move {
        let account = "lawyer@example.test";
        let mail = inbound(f.firm, channel::EMAIL, account, "sent-1", "client@example.com");
        let ingest = async |mailbox: Uuid| {
            let author = Some(f.lawyer);
            pg_inbox::ingest_mailbox_on(&f.pg, &f.db, &mail, mailbox, author, &[]).await
        };
        assert!(matches!(ingest(Uuid::new_v4()).await, Err(InboxError::NotFound)));
        assert_eq!(message_count(&f.pg).await, 0);
        sqlx::query(
            "INSERT INTO person_firm_role (person_id,firm_id,membership) VALUES ($1,$2,'lawyer')
             ON CONFLICT DO NOTHING",
        )
        .bind(f.lawyer)
        .bind(f.firm)
        .execute(f.pg.pool())
        .await
        .unwrap();
        let mailbox: Uuid = sqlx::query_scalar(
            "INSERT INTO inbox_mailbox (firm_id,address,owner_person_id) VALUES ($1,$2,$3) RETURNING id",
        )
        .bind(f.firm)
        .bind(account)
        .bind(f.lawyer)
        .fetch_one(f.pg.pool())
        .await
        .unwrap();
        let sent = ingest(mailbox).await.unwrap();
        let message = pg_inbox::message_by_id_on(&f.pg, sent.message_id).await;
        let message = message.unwrap().unwrap();
        assert_eq!(message.direction, direction::OUTBOUND);
        assert_eq!(message.author_person_id, Some(f.lawyer));
        let conversation = pg_inbox::conversation_by_id_on(&f.pg, sent.conversation_id).await;
        assert_eq!(conversation.unwrap().unwrap().person_id, None);

        pg_inbox::assign_on(&f.pg, &f.db, f.lawyer, sent.conversation_id, f.project)
            .await
            .unwrap();
        let filed = crate::communications::for_project(&f.db, f.project).await;
        assert!(filed.unwrap().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_linked_communication_moves_with_its_conversation() {
    with_native_fi_fixture(|f| async move {
        let sms = inbound(f.firm, channel::SMS, "+15555550100", "linked-1", "+15555550199");
        let saved = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &sms).await.unwrap();
        let other: Uuid = sqlx::query_scalar(
            "INSERT INTO project (code,name,status,brand,entity_id,firm_id)
             SELECT 'beta-matter','Beta Matter','open',brand,entity_id,firm_id FROM project WHERE id=$1
             RETURNING id",
        )
        .bind(f.project)
        .fetch_one(f.pg.pool())
        .await
        .unwrap();
        let communication: Uuid = sqlx::query_scalar(
            "INSERT INTO communication (id,project_id,channel,direction,body,source_ref,occurred_at,
             inserted_at,updated_at) VALUES (gen_random_uuid(),$1,'sms_inbound','inbound','Synthetic',
             'synthetic:linked',now(),now(),now()) RETURNING id",
        )
        .bind(f.project)
        .fetch_one(f.pg.pool())
        .await
        .unwrap();
        sqlx::query("UPDATE message SET communication_id=$1 WHERE id=$2")
            .bind(communication)
            .bind(saved.message_id)
            .execute(f.pg.pool())
            .await
            .unwrap();
        pg_inbox::assign_on(&f.pg, &f.db, f.owner, saved.conversation_id, other)
            .await
            .unwrap();
        assert!(crate::communications::for_project(&f.db, f.project).await.unwrap().is_empty());
        let moved = crate::communications::for_project(&f.db, other).await.unwrap();
        assert_eq!(moved.iter().map(|row| row.id).collect::<Vec<_>>(), [communication]);
    })
    .await;
}

#[tokio::test]
async fn an_unauthored_draft_is_suppressed_and_firm_intake_attachments_stay_with_its_reviewers() {
    with_native_fi_fixture(|f| async move {
        let sms = inbound(
            f.firm,
            channel::SMS,
            "+15555550100",
            "unauthored-1",
            "+15555550199",
        );
        let saved = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &sms)
            .await
            .unwrap();
        let refused =
            pg_inbox::readable_attachment_on(&f.pg, &f.db, f.lawyer, saved.message_id).await;
        assert!(matches!(refused, Err(InboxError::Denied)));
        let queued: Uuid = sqlx::query_scalar(
            "INSERT INTO message (id,conversation_id,direction,body,delivery_state,occurred_at,
             inserted_at,updated_at) VALUES (gen_random_uuid(),$1,'outbound','Synthetic','queued',
             '2026-09-27T00:00:00Z',now(),now()) RETURNING id",
        )
        .bind(saved.conversation_id)
        .fetch_one(f.pg.pool())
        .await
        .unwrap();
        let report = pg_inbox::dispatch_queued_on(&f.pg, &f.db, &NoTransport, None).await;
        assert_eq!(report.unwrap().suppressed, 1);
        let message = pg_inbox::message_by_id_on(&f.pg, queued)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.delivery_state, delivery::SUPPRESSED);
    })
    .await;
}

/// Every Inbox decision that reads Firm membership answers with a store error
/// while it cannot be read. None of them guesses a permission.
#[tokio::test]
async fn an_unreadable_firm_membership_is_an_error_and_never_a_permission() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let provider = "synthetic-membership";
        let message = inbound(
            f.firm,
            channel::EMAIL,
            "owner@example.com",
            provider,
            "sample@example.com",
        );
        let ingested = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &message)
            .await
            .unwrap();
        let admin = native_review_admin(&f).await;
        let admin = persons::find_by_id(&f.db, admin).await.unwrap().unwrap();
        crate::test_support::hide_table(&f.pg, "person_firm_role").await;
        let detail =
            pg_inbox::intake_detail_on(&f.pg, &f.db, f.lawyer, ingested.conversation_id).await;
        assert!(matches!(detail, Err(InboxError::Db(_))));
        let intake = pg_inbox::list_intake_on(&f.pg, &f.db, f.lawyer).await;
        assert!(matches!(intake, Err(InboxError::Db(_))));
        let trash =
            crate::inbox::set_trashed(&f.db, f.lawyer, ingested.conversation_id, true).await;
        assert!(matches!(trash, Err(InboxError::Db(_))));
        let context = crate::inbox::process_context(&f.db, f.lawyer, ingested.message_id).await;
        assert!(matches!(context, Err(InboxError::Db(_))));
        let unprocessed = crate::inbox::unprocessed_inbox(&f.db, f.lawyer).await;
        assert!(matches!(unprocessed, Err(InboxError::Db(_))));
        let resolve = crate::inbox::triage_reviewer_may_resolve(&f.db, &admin, f.firm).await;
        assert!(matches!(resolve, Err(InboxError::Db(_))));
        let reply = crate::inbox::reply_actor_authorized(&f.db, admin.id, f.firm, None).await;
        assert!(matches!(reply, Err(InboxError::Db(_))));
        crate::test_support::restore_table(&f.pg, "person_firm_role").await;
        let trashed: bool =
            sqlx::query_scalar("SELECT trashed_at IS NOT NULL FROM inbox_conversation WHERE id=$1")
                .bind(ingested.conversation_id)
                .fetch_one(f.pg.pool())
                .await
                .unwrap();
        assert!(!trashed);
        let missing = Uuid::new_v4();
        assert!(
            !crate::inbox::triage_reviewer_may_assign(&f.db, &admin, missing)
                .await
                .unwrap()
        );
    })
    .await;
}

#[tokio::test]
async fn an_unreadable_person_is_an_error_and_an_absent_one_may_not_reply() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        use crate::inbox::{participant_still_may_reply, reply_actor_authorized};
        let nobody = Uuid::new_v4();
        assert!(!participant_still_may_reply(&f.db, nobody, None)
            .await
            .unwrap());
        assert!(!reply_actor_authorized(&f.db, nobody, f.firm, None)
            .await
            .unwrap());
        let message = inbound(
            f.firm,
            channel::EMAIL,
            "owner@example.com",
            "synthetic-badge",
            "lawyer@example.com",
        );
        let ingested = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &message)
            .await
            .unwrap();
        sqlx::query("UPDATE inbox_conversation SET person_id=$2 WHERE id=$1")
            .bind(ingested.conversation_id)
            .bind(f.lawyer)
            .execute(f.pg.pool())
            .await
            .unwrap();
        let conversation = pg_inbox::conversation_by_id_on(&f.pg, ingested.conversation_id)
            .await
            .unwrap()
            .unwrap();
        let badges = crate::inbox::person_badges(&f.db, std::slice::from_ref(&conversation));
        assert_eq!(badges.await.unwrap()[&f.lawyer].name, "Lawyer");
        crate::test_support::hide_table(&f.pg, "person").await;
        let conversation = [conversation];
        let badges = crate::inbox::person_badges(&f.db, &conversation);
        assert!(badges.await.is_err());
        assert!(participant_still_may_reply(&f.db, f.lawyer, None)
            .await
            .is_err());
        assert!(reply_actor_authorized(&f.db, f.lawyer, f.firm, None)
            .await
            .is_err());
        crate::test_support::restore_table(&f.pg, "person").await;
        assert_eq!(
            crate::inbox::assignee_label(&f.db, Some(nobody))
                .await
                .unwrap(),
            "Unassigned"
        );
    })
    .await;
}

#[tokio::test]
async fn the_intake_list_names_the_teammate_who_owns_a_conversation() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let message = inbound(
            f.firm,
            channel::EMAIL,
            "owner@example.com",
            "synthetic-owned",
            "sample@example.com",
        );
        let ingested = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &message)
            .await
            .unwrap();
        sqlx::query("INSERT INTO person_firm_role (person_id,firm_id,membership) VALUES ($1,$2,'admin') ON CONFLICT DO NOTHING")
            .bind(f.owner)
            .bind(f.firm)
            .execute(f.pg.pool())
            .await
            .unwrap();
        crate::inbox::work::update_work(
            f.owner,
            ingested.conversation_id,
            crate::inbox::work::WorkChange::Assign {
                person_id: Some(f.owner),
            },
        )
        .await
        .unwrap();
        let rows = pg_inbox::list_intake_on(&f.pg, &f.db, f.owner).await.unwrap();
        assert_eq!(rows[0].work.owner_name.as_deref(), Some("Owner"));
    })
    .await;
}

#[tokio::test]
async fn inbox_work_refuses_an_unknown_tag_and_a_past_snooze() {
    use crate::inbox::work::{update_work, WorkChange};
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let conversation = assigned_email(&f, "synthetic-work").await.conversation_id;
        for change in [
            WorkChange::ReceiptTag {
                tag: "not-a-receipt-tag".into(),
                enabled: true,
            },
            WorkChange::Snooze {
                until: Some(chrono::Utc::now() - chrono::Duration::hours(1)),
            },
        ] {
            let refused = update_work(f.owner, conversation, change).await;
            assert!(matches!(refused, Err(InboxError::Invalid(_))));
        }
        let snoozed: bool = sqlx::query_scalar(
            "SELECT snoozed_until IS NOT NULL FROM inbox_conversation WHERE id=$1",
        )
        .bind(conversation)
        .fetch_one(f.pg.pool())
        .await
        .unwrap();
        assert!(!snoozed);
    })
    .await;
}

#[tokio::test]
async fn a_mailbox_that_cannot_be_read_or_changed_reports_the_store_failure() {
    use crate::inbox::mailboxes::{
        ensure_personal_mailbox, mailbox_grants, set_mailbox_grant, shared_mailbox_for_envelope,
        visible_mailboxes,
    };
    use crate::test_support::{hide_table, refuse_writes, restore_table};
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        for person in [f.owner, f.lawyer] {
            sqlx::query("INSERT INTO person_firm_role (person_id,firm_id,membership) VALUES ($1,$2,'lawyer') ON CONFLICT DO NOTHING")
                .bind(person)
                .bind(f.firm)
                .execute(f.pg.pool())
                .await
                .unwrap();
        }
        sqlx::query("UPDATE person SET email_confirmed=true")
            .execute(f.pg.pool())
            .await
            .unwrap();
        for address in ["", "@example.com", "two words@example.com"] {
            let refused = ensure_personal_mailbox(&f.db, f.owner, f.firm, address).await;
            assert!(matches!(refused, Err(InboxError::Denied)));
        }
        let mailbox = ensure_personal_mailbox(&f.db, f.owner, f.firm, "owner@example.com")
            .await
            .unwrap();
        // Only the mailbox's owner may share it.
        let refused = set_mailbox_grant(f.lawyer, mailbox.id, f.lawyer, None, true).await;
        assert!(matches!(refused, Err(InboxError::NotFound)));
        refuse_writes(&f.pg, "inbox_mailbox_grant").await;
        let refused = set_mailbox_grant(f.owner, mailbox.id, f.lawyer, None, true).await;
        assert!(matches!(refused, Err(InboxError::Db(_))));
        assert!(mailbox_grants(f.owner, mailbox.id).await.unwrap().is_empty());
        hide_table(&f.pg, "inbox_mailbox_grant").await;
        let grants = mailbox_grants(f.owner, mailbox.id).await;
        assert!(matches!(grants, Err(InboxError::Db(_))));
        let revoked = set_mailbox_grant(f.owner, mailbox.id, f.lawyer, None, false).await;
        assert!(matches!(revoked, Err(InboxError::Db(_))));
        restore_table(&f.pg, "inbox_mailbox_grant").await;
        hide_table(&f.pg, "inbox_mailbox").await;
        let ensured = ensure_personal_mailbox(&f.db, f.owner, f.firm, "owner@example.com").await;
        assert!(matches!(ensured, Err(InboxError::Db(_))));
        let routed = shared_mailbox_for_envelope(&["intake@example.com".into()]).await;
        assert!(matches!(routed, Err(InboxError::Db(_))));
        assert!(matches!(visible_mailboxes(f.owner).await, Err(InboxError::Db(_))));
        let grants = mailbox_grants(f.owner, mailbox.id).await;
        assert!(matches!(grants, Err(InboxError::Db(_))));
        let granted = set_mailbox_grant(f.owner, mailbox.id, f.lawyer, None, true).await;
        assert!(matches!(granted, Err(InboxError::Db(_))));
    })
    .await;
}

#[tokio::test]
async fn a_delivery_that_names_two_shared_mailboxes_is_refused() {
    use crate::inbox::mailboxes::{create_shared_mailbox, shared_mailbox_for_envelope};
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let routes = ["one@example.com", "two@example.com"];
        for route in routes {
            create_shared_mailbox(f.owner, f.firm, route, route)
                .await
                .unwrap();
        }
        let routes = routes.map(str::to_owned);
        let one = shared_mailbox_for_envelope(&routes[..1]).await.unwrap();
        assert_eq!(one.unwrap().address, routes[0]);
        assert!(matches!(
            shared_mailbox_for_envelope(&routes).await,
            Err(InboxError::Denied)
        ));
    })
    .await;
}

#[tokio::test]
async fn an_inbox_attachment_needs_its_firms_project_and_a_working_store() {
    use crate::inbox::ingest_attachment;
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let memory = Arc::new(crate::test_support::MemoryStorage::default());
        let storage: Arc<dyn cloud::StorageService> = memory.clone();
        let (pdf, bytes) = ("application/pdf", b"synthetic".as_slice());
        let file = async |firm: Uuid, project: Option<Uuid>, name: &str| {
            ingest_attachment(&f.db, &storage, firm, project, name, pdf, bytes).await
        };
        let missing = file(f.firm, Some(Uuid::new_v4()), "sample.pdf").await;
        assert!(matches!(missing, Err(InboxError::NotFound)));
        let foreign = file(Uuid::new_v4(), Some(f.project), "sample.pdf").await;
        assert!(matches!(foreign, Err(InboxError::CrossFirm)));
        memory
            .fail_before_write
            .store(2, std::sync::atomic::Ordering::SeqCst);
        for project in [Some(f.project), None] {
            let failed = file(f.firm, project, "sample").await;
            assert!(matches!(failed, Err(InboxError::Db(_))));
        }
        let filed = file(f.firm, Some(f.project), "sample").await.unwrap();
        let stored = crate::assets::find_by_id(&f.db, filed.asset_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.filename.as_deref(), Some("sample.bin"));
        // The Firm's receipt is for the bytes it received, not for a digest it names.
        let retained = file(f.firm, None, "sample").await.unwrap();
        let receipt = |digest: &str| {
            let digest = digest.to_owned();
            let pg = f.pg.clone();
            async move {
                pg_inbox::record_attachment_receipt_on(&pg, f.firm, retained.asset_id, &digest)
                    .await
            }
        };
        receipt(&retained.sha256).await.unwrap();
        assert!(matches!(
            receipt("synthetic").await,
            Err(InboxError::Denied)
        ));
        sqlx::query("UPDATE inbox_attachment_receipt SET sha256=repeat('0',64)")
            .execute(f.pg.pool())
            .await
            .unwrap();
        assert!(matches!(
            receipt(&retained.sha256).await,
            Err(InboxError::Denied)
        ));
    })
    .await;
}

#[tokio::test]
async fn a_scheduled_preview_reads_only_the_projects_of_its_brand() {
    use crate::inbox::{
        assignment_candidates, court_assignment_projects, pacer_assignment_project,
        MailboxPreviewScope,
    };
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let scope = |firm_id: Uuid, brand: &str| MailboxPreviewScope {
            firm_id,
            brand_key: brand.into(),
            provider_account: "owner@example.com".into(),
            includes_unbranded_intake: false,
        };
        let brand: String = sqlx::query_scalar("SELECT brand FROM project WHERE id=$1")
            .bind(f.project)
            .fetch_one(f.pg.pool())
            .await
            .unwrap();
        let (ours, other) = (scope(f.firm, &brand), scope(f.firm, "sample-brand"));
        let foreign = scope(Uuid::new_v4(), &brand);
        let project = Some(f.project);
        let pacer = async |scope: &MailboxPreviewScope, project: Option<Uuid>| {
            pacer_assignment_project(f.firm, Some(scope), project).await
        };
        assert_eq!(pacer(&ours, project).await.unwrap(), project);
        assert_eq!(pacer(&other, project).await.unwrap(), None);
        assert_eq!(pacer(&ours, None).await.unwrap(), None);
        assert!(matches!(
            pacer(&foreign, project).await,
            Err(InboxError::Denied)
        ));
        let court = async |scope: &MailboxPreviewScope| {
            court_assignment_projects(f.firm, Some(scope), "NV", None, &[], None).await
        };
        assert!(matches!(court(&foreign).await, Err(InboxError::Denied)));
        assert!(court(&other).await.unwrap().0.is_empty());
        let candidates = async |scope: &MailboxPreviewScope| {
            let addresses = vec![(f.firm, "lawyer@example.com".to_owned())];
            assignment_candidates(&f.db, addresses, Some(scope)).await
        };
        assert!(matches!(
            candidates(&foreign).await,
            Err(InboxError::Denied)
        ));
        let of_brand = candidates(&ours).await.unwrap();
        let of_other = candidates(&other).await.unwrap();
        let key = (f.firm, "lawyer@example.com".to_owned());
        assert_eq!(of_brand[&key].open_projects, vec![f.project]);
        assert!(of_other
            .get(&key)
            .is_none_or(|found| found.open_projects.is_empty()));
    })
    .await;
}

#[tokio::test]
async fn an_unreadable_identity_or_processing_mark_is_reported() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let message = inbound(
            f.firm,
            channel::FACEBOOK,
            "page-1",
            "synthetic-dm",
            "sender-1",
        );
        let ingested = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &message)
            .await
            .unwrap();
        let conversation = pg_inbox::conversation_by_id_on(&f.pg, ingested.conversation_id)
            .await
            .unwrap()
            .unwrap();
        let identity = crate::inbox::sender_identity(&f.db, &conversation).await;
        assert!(identity.unwrap().is_none());
        crate::test_support::hide_table(&f.pg, "person_external_identity").await;
        let identity = crate::inbox::sender_identity(&f.db, &conversation).await;
        assert!(matches!(identity, Err(InboxError::Db(_))));

        let now = chrono::Utc::now();
        let refused = crate::inbox::mark_processed(
            &f.db,
            ingested.message_id,
            crate::inbox::route::ALL[0],
            now,
            Some("not-an-outcome"),
        );
        assert!(matches!(refused.await, Err(InboxError::InvalidRoute(_))));
        sqlx::query("UPDATE message SET processed_at='yesterday' WHERE id=$1")
            .bind(ingested.message_id)
            .execute(f.pg.pool())
            .await
            .unwrap();
        assert!(matches!(
            pg_inbox::process_state_on(&f.pg, ingested.message_id).await,
            Err(InboxError::Db(_))
        ));
    })
    .await;
}

#[tokio::test]
async fn a_text_is_not_linked_to_a_contact_whose_numbers_cannot_be_read_or_saved() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let account = format!("+{}", 15_550_100_000_u64);
        let number = format!("+{}", 15_555_550_131_u64);
        let contact = NewPerson::with_role("Sample Contact", "sample@example.com", Role::Client);
        let contact = persons::create(&f.db, &contact).await.unwrap();
        let sms = inbound(f.firm, channel::SMS, &account, "synthetic-link", &number);
        let sms = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &sms)
            .await
            .unwrap();
        let link = async || {
            pg_inbox::link_contact_phone_on(
                &f.pg,
                &f.db,
                f.owner,
                sms.conversation_id,
                &contact.email,
            )
            .await
        };
        let reply = pg_inbox::queue_social_reply_on(
            &f.pg,
            &f.db,
            f.owner,
            sms.conversation_id,
            "Hello",
            "public",
        );
        assert!(matches!(reply.await, Err(InboxError::Denied)));
        crate::test_support::hide_table(&f.pg, "person_phone").await;
        assert!(matches!(link().await, Err(InboxError::Db(_))));
        crate::test_support::restore_table(&f.pg, "person_phone").await;
        crate::test_support::refuse_writes(&f.pg, "person_phone").await;
        assert!(matches!(link().await, Err(InboxError::Db(_))));
        persons::set_phone(&f.db, contact.id, Some("+17025550140"))
            .await
            .unwrap();
        assert!(matches!(link().await, Err(InboxError::Db(_))));
        let linked: Option<Uuid> =
            sqlx::query_scalar("SELECT person_id FROM inbox_conversation WHERE id=$1")
                .bind(sms.conversation_id)
                .fetch_one(f.pg.pool())
                .await
                .unwrap();
        assert_eq!(linked, None);
        crate::test_support::accept_writes(&f.pg, "person_phone").await;
        link().await.unwrap();
    })
    .await;
}

/// A delivery whose ingress row is refused by an unseen winner leaves no
/// message behind, and a link that loses its conversation says so.
#[tokio::test]
async fn a_lost_ingress_or_link_race_is_reported_and_stores_nothing() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let account = format!("+{}", 15_550_100_000_u64);
        let number = format!("+{}", 15_555_550_132_u64);
        let contact = NewPerson::with_role("Sample Contact", "sample@example.com", Role::Client);
        let contact = persons::create(&f.db, &contact).await.unwrap();
        let sms = inbound(f.firm, channel::SMS, &account, "synthetic-race", &number);
        let sms = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &sms)
            .await
            .unwrap();
        sqlx::raw_sql(
            "CREATE RULE lost_link AS ON UPDATE TO inbox_conversation \
             WHERE NEW.person_id IS NOT NULL DO INSTEAD NOTHING",
        )
        .execute(f.pg.pool())
        .await
        .unwrap();
        let link = pg_inbox::link_contact_phone_on(
            &f.pg,
            &f.db,
            f.owner,
            sms.conversation_id,
            &contact.email,
        );
        assert!(matches!(link.await, Err(InboxError::Contact(_))));
        sqlx::raw_sql("DROP RULE lost_link ON inbox_conversation")
            .execute(f.pg.pool())
            .await
            .unwrap();
        let before = message_count(&f.pg).await;
        crate::faulty_postgres::discard_inserts(&f.pg, "inbox_ingress").await;
        let other = format!("+{}", 15_555_550_133_u64);
        let next = inbound(f.firm, channel::SMS, &account, "synthetic-loser", &other);
        let lost = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &next).await;
        assert!(matches!(lost, Err(InboxError::Db(_))));
        assert_eq!(message_count(&f.pg).await, before);
    })
    .await;
}

/// An unread mailbox, grant, queue, or receipt is a failure. Reading one as
/// "none" would hide a client's mail or file it as already handled.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn every_refused_inbox_statement_reaches_the_caller() {
    use crate::fault_sweep_tests::sweep;
    use crate::inbox::{filing, mailboxes, work};
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let world = seed_mailbox_world(&f).await;
        let (firm, owner, lawyer, project) = (f.firm, f.owner, f.lawyer, f.project);
        let (mailbox, teammate) = (world.mailbox, world.teammate);
        let queued = inbound(
            firm,
            channel::EMAIL,
            "firm@example.com",
            "queued",
            "caller@example.com",
        );
        let queued = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &queued)
            .await
            .unwrap();
        let (thread, message) = (queued.conversation_id, queued.message_id);

        for enabled in [true, false] {
            sweep(&f.pg, "mailbox grant", move |_, _| async move {
                mailboxes::set_mailbox_grant(lawyer, mailbox, teammate, None, enabled)
                    .await
                    .is_err()
            })
            .await;
        }
        assert!(mailboxes::mailbox_grants(lawyer, mailbox)
            .await
            .unwrap()
            .is_empty());
        sweep(&f.pg, "mailbox grants", move |_, _| async move {
            mailboxes::mailbox_grants(lawyer, mailbox).await.is_err()
        })
        .await;
        let own = mailboxes::visible_mailboxes(lawyer)
            .await
            .unwrap()
            .remove(0);
        assert_eq!(own.id, mailbox);
        assert_eq!(
            mailboxes::firm_author(&f.db, &own, "stranger@example.com")
                .await
                .unwrap(),
            None
        );
        sweep(&f.pg, "visible mailboxes", move |_, _| async move {
            mailboxes::visible_mailboxes(lawyer).await.is_err()
        })
        .await;
        sweep(&f.pg, "Firm author", move |db, _| {
            let own = own.clone();
            async move {
                mailboxes::firm_author(&db, &own, "lawyer@example.com")
                    .await
                    .is_err()
            }
        })
        .await;
        for trashed in [true, false] {
            sweep(&f.pg, "trash", move |db, _| async move {
                crate::inbox::set_trashed(&db, lawyer, thread, trashed)
                    .await
                    .is_err()
            })
            .await;
        }
        sweep(&f.pg, "process context", move |db, _| async move {
            crate::inbox::process_context(&db, lawyer, message)
                .await
                .is_err()
        })
        .await;
        sweep(&f.pg, "queued thread", move |db, pg| async move {
            pg_inbox::intake_detail_on(&pg, &db, lawyer, thread)
                .await
                .is_err()
        })
        .await;
        sweep(&f.pg, "own thread", move |db, pg| {
            let shared = world.shared.conversation_id;
            async move {
                pg_inbox::intake_detail_on(&pg, &db, lawyer, shared)
                    .await
                    .is_err()
            }
        })
        .await;
        sweep(&f.pg, "mark unread", move |_, _| async move {
            work::update_work(lawyer, thread, work::WorkChange::MarkUnread)
                .await
                .is_err()
        })
        .await;
        sweep(&f.pg, "Gmail archive", move |_, _| {
            let (thread, message) = (world.shared.conversation_id, world.shared.message_id);
            async move {
                filing::record_gmail_archive(lawyer, thread, &[message])
                    .await
                    .is_err()
            }
        })
        .await;
        let archived =
            filing::record_gmail_archive(lawyer, world.shared.conversation_id, &[message]).await;
        assert!(matches!(archived, Err(InboxError::NotFound)));

        sweep(&f.pg, "assignment", move |db, _| async move {
            crate::inbox::assign(&db, owner, thread, project)
                .await
                .is_err()
        })
        .await;
        let filed = move |db: ApplicationStore| async move {
            let conversation = crate::inbox::conversation_by_id(&db, thread)
                .await?
                .unwrap();
            let saved = crate::inbox::message_by_id(&db, message).await?.unwrap();
            filing::message_filing(&db, lawyer, Role::Lawyer, &conversation, &saved).await
        };
        assert_eq!(
            filed(f.db.clone()).await.unwrap().status,
            filing::FilingStatus::OnFile
        );
        sweep(&f.pg, "filing", move |db, _| async move {
            filed(db).await.is_err()
        })
        .await;
    })
    .await;
}

/// A new correspondent is a Person or an error, and the mail that names them
/// is stored with that Person or not at all.
#[tokio::test]
async fn a_sender_the_database_will_not_save_is_an_error_and_not_an_unknown_sender() {
    use crate::fault_sweep_tests::sweep;
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let mut run = 0;
        let firm = f.firm;
        sweep(&f.pg, "new sender", |db, pg| {
            run += 1;
            let address = format!("sender-{run}@example.com");
            async move {
                pg_inbox::resolve_or_create_sender_on(&pg, &db, &address, Some("Sample Sender"))
                    .await
                    .is_err()
            }
        })
        .await;
        let mail = inbound(
            firm,
            channel::EMAIL,
            "firm@example.com",
            "unlinked",
            "late@example.com",
        );
        pg_inbox::ingest_inbound_on(&f.pg, &f.db, &mail)
            .await
            .unwrap();
        sqlx::raw_sql("UPDATE inbox_conversation SET person_id=NULL")
            .execute(f.pg.pool())
            .await
            .unwrap();
        crate::test_support::hide_table(&f.pg, "relationship_log").await;
        // The link is kept when only its log entry stalls.
        assert_eq!(
            pg_inbox::backfill_person_links_on(&f.pg, &f.db)
                .await
                .unwrap(),
            1
        );
        crate::test_support::restore_table(&f.pg, "relationship_log").await;
        sqlx::raw_sql("UPDATE inbox_conversation SET person_id=NULL")
            .execute(f.pg.pool())
            .await
            .unwrap();
        let logged = relationship_log_count(&f.pg).await;
        crate::test_support::refuse_writes(&f.pg, "relationship_log").await;
        assert_eq!(
            pg_inbox::backfill_person_links_on(&f.pg, &f.db)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            pg_inbox::backfill_person_links_on(&f.pg, &f.db)
                .await
                .unwrap(),
            0
        );
        assert_eq!(relationship_log_count(&f.pg).await, logged);
    })
    .await;
}

async fn relationship_log_count(pg: &PostgresDb) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM relationship_log")
        .fetch_one(pg.pool())
        .await
        .unwrap()
}

/// Mail deleted while it is acknowledged, sent, or confirmed is settled
/// without a second send and without an error.
#[tokio::test]
async fn mail_deleted_or_answered_during_delivery_is_settled_once() {
    use crate::faulty_postgres::refused_after_interleaving;
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let transport = std::sync::Arc::new(CapturingTransport(std::sync::Mutex::default()));
        let sms = inbound(f.firm, channel::EMAIL, "firm@example.com", "first", "caller@example.com");
        let first = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &sms).await.unwrap();
        let taken = format!(
            "INSERT INTO message (id,conversation_id,direction,body,delivery_state,purpose,occurred_at,\
             inserted_at,updated_at) VALUES ('{}','{}','outbound','Received','unknown','matter',now(),now(),now())",
            crate::inbox::acknowledgment_id(first.message_id),
            first.conversation_id
        );
        let acknowledged = refused_after_interleaving(
            &f.pg,
            "INSERT INTO message (id",
            &taken,
            &mut |_, pg| {
                Box::pin(async move {
                    let reserved = pg_inbox::reserve_acknowledgment_on(&pg, &first, "Received");
                    reserved.await.unwrap().is_none()
                })
            },
        )
        .await;
        assert!(acknowledged);

        pg_inbox::assign_on(&f.pg, &f.db, f.owner, first.conversation_id, f.project).await.unwrap();
        let lawyer = f.lawyer;
        let thread = first.conversation_id;
        let queue = async || {
            pg_inbox::queue_reply_on(&f.pg, &f.db, lawyer, thread, "Reply", purpose::MATTER)
                .await
                .unwrap()
        };
        // The reply vanishes after the provider takes it: the send still counts.
        queue().await;
        let (sender, gone) = (transport.clone(), "SET LOCAL session_replication_role=replica; DELETE FROM message WHERE direction='outbound'");
        let submitted = refused_after_interleaving(&f.pg, " FROM message WHERE id = $1", gone, &mut |db, pg| {
            let sender = sender.clone();
            Box::pin(async move {
                let sent = pg_inbox::dispatch_queued_on(&pg, &db, sender.as_ref(), None).await;
                sent.unwrap().submitted == 1
            })
        })
        .await;
        assert!(submitted);
        assert_eq!(transport.0.lock().unwrap().len(), 1);

        // Another worker reserves the reply, or its thread is deleted, first.
        for (before, sql) in [
            ("SET delivery_state = 'unknown'", "UPDATE message SET delivery_state='failed' WHERE delivery_state='queued'"),
            ("FROM inbox_conversation WHERE id = $1", "DELETE FROM message WHERE delivery_state='queued'; ALTER TABLE inbox_conversation RENAME TO kept_conversation; CREATE VIEW inbox_conversation AS SELECT * FROM kept_conversation WHERE false"),
        ] {
            queue().await;
            let sender = transport.clone();
            let idle = refused_after_interleaving(&f.pg, before, sql, &mut |db, pg| {
                let sender = sender.clone();
                Box::pin(async move {
                    let sent = pg_inbox::dispatch_queued_on(&pg, &db, sender.as_ref(), None).await;
                    sent.unwrap() == crate::inbox::DispatchReport::default()
                })
            })
            .await;
            assert!(idle, "{before}");
        }
        assert_eq!(transport.0.lock().unwrap().len(), 1);
    })
    .await;
}

/// Reporting reads a Firm's calls through the same message door as the queue.
#[tokio::test]
async fn an_unassigned_call_is_reported_with_its_messages() {
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let call = inbound(
            f.firm,
            channel::VOICE,
            "+15550100000",
            "call-1",
            "+15555550134",
        );
        let call = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &call)
            .await
            .unwrap();
        let parked = crate::billed_calls::parked_calls(&f.pg, &f.db, f.owner)
            .await
            .unwrap();
        assert_eq!(parked.len(), 1);
        assert_eq!(parked[0].conversation_id, call.conversation_id);
        assert_eq!(parked[0].provider_message_id, "call-1");
        let owner = f.owner;
        crate::fault_sweep_tests::sweep(&f.pg, "parked calls", move |db, pg| async move {
            crate::billed_calls::parked_calls(&pg, &db, owner)
                .await
                .is_err()
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn a_fi_identifier_on_two_channels_or_with_loose_metadata_is_never_imported() {
    use crate::fi_import::{ingest_on, preview_on, Existing, FiImportError, IngestRow};
    with_native_fi_fixture(|f| async move {
        let scope = fi_scope(&f).await;
        // One export never repeats an identifier; two imports can.
        let rows = [
            "S,O,+15555550456,2026-10-30T18:00:00Z,,same-id",
            "C,I,+15555550456,2026-10-30T18:00:00Z,61,same-id",
        ]
        .map(|row| fi_rows(row).remove(0));
        for row in &rows {
            let inbound = row.ingest(scope.firm, &scope.brand, &scope.account);
            pg_inbox::ingest_inbound_on(&f.pg, &f.db, &inbound)
                .await
                .unwrap();
        }
        assert_eq!(
            preview_on(&f.pg, &scope, &rows[0]).await.unwrap(),
            Existing::Conflict
        );
        let mut loose = rows[0].clone();
        loose.body = "Synthetic body the metadata does not produce".into();
        assert!(matches!(
            ingest_on(&f.pg, &scope, &loose).await,
            Err(FiImportError::Mapping(reason)) if reason.contains("canonical")
        ));
    })
    .await;
}

#[tokio::test]
async fn every_refused_mailbox_statement_reaches_the_caller() {
    use crate::inbox::mailboxes;
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let world = seed_mailbox_world(&f).await;
        let mailbox = mailboxes::visible_mailboxes(f.lawyer)
            .await
            .unwrap()
            .into_iter()
            .find(|mailbox| mailbox.id == world.mailbox)
            .unwrap();
        // Only a lawyer or clerk of the mailbox's Firm writes as the Firm.
        let stranger = mailboxes::firm_author(&f.db, &mailbox, "stranger@example.test").await;
        assert!(stranger.unwrap().is_none());
        let address: String = sqlx::query_scalar("SELECT email FROM person WHERE id=$1")
            .bind(f.lawyer)
            .fetch_one(f.pg.pool())
            .await
            .unwrap();
        let (lawyer, teammate) = (f.lawyer, world.teammate);
        crate::fault_sweep_tests::sweep(&f.pg, "mailbox", move |db, _| {
            let (mailbox, address) = (mailbox.clone(), address.clone());
            async move {
                for enabled in [true, false] {
                    let granted =
                        mailboxes::set_mailbox_grant(lawyer, mailbox.id, teammate, None, enabled);
                    if granted.await.is_err() {
                        return true;
                    }
                }
                match mailboxes::firm_author(&db, &mailbox, &address).await {
                    Ok(author) => {
                        assert_eq!(author, Some(lawyer));
                        false
                    }
                    Err(_) => true,
                }
            }
        })
        .await;
    })
    .await;
}

/// The association log is best effort: a refused write leaves no entry and stops nothing.
#[tokio::test]
async fn an_association_log_the_database_refuses_leaves_no_entry() {
    use crate::faulty_postgres::unreported_failures;
    let f = fixture().await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let conversation = Uuid::now_v7();
        let record = move |db: ApplicationStore, person| async move {
            let address = "sample.sender@example.test";
            crate::inbox::record_association_log(
                &db,
                conversation,
                person,
                channel::EMAIL,
                address,
            )
            .await;
            false
        };
        let before = relationship_log_count(&f.pg).await;
        record(f.db.clone(), None).await;
        assert_eq!(relationship_log_count(&f.pg).await, before);
        let lawyer = f.lawyer;
        let refused =
            unreported_failures(&f.pg, &mut |db, _| Box::pin(record(db, Some(lawyer)))).await;
        assert!(refused.iter().any(|sql| sql.contains("relationship_log")));
        assert_eq!(relationship_log_count(&f.pg).await, before + 1);
    })
    .await;
}

#[test]
fn a_sender_nobody_resolved_leaves_the_message_in_the_inbox() {
    use crate::inbox::assign_match::{decide, LeftReason, MatchOutcome};
    assert_eq!(
        decide("sample.sender@example.test", &[]),
        MatchOutcome::LeftInInbox {
            reason: LeftReason::NoSenderPerson
        }
    );
}

struct FiledThread {
    f: Fixture,
    conversation: Uuid,
    messages: Vec<Uuid>,
}

async fn deliver(f: &Fixture, mailbox: Uuid, id: &str, key: Option<&str>, at: &str) -> Uuid {
    let mut email = inbound(
        f.firm,
        channel::EMAIL,
        "owner@example.com",
        id,
        "sender@example.com",
    );
    email.provider_thread_ref = Some("filed-thread");
    email.raw_storage_key = key;
    email.occurred_at = at;
    pg_inbox::ingest_mailbox_on(&f.pg, &f.db, &email, mailbox, None, &[])
        .await
        .unwrap()
        .message_id
}

async fn owner_mailbox(f: &Fixture) -> Uuid {
    sqlx::query("UPDATE person SET email_confirmed = true WHERE id = $1")
        .bind(f.owner)
        .execute(f.pg.pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO person_firm_role (person_id, firm_id, membership) VALUES ($1, $2, 'lawyer')",
    )
    .bind(f.owner)
    .bind(f.firm)
    .execute(f.pg.pool())
    .await
    .unwrap();
    crate::inbox::mailboxes::ensure_personal_mailbox(&f.db, f.owner, f.firm, "owner@example.com")
        .await
        .unwrap()
        .id
}

async fn join_project(f: &Fixture, project: Uuid) {
    projects::add_participation(
        &f.db,
        project,
        f.owner,
        projects::participation_for_role(Role::Owner),
    )
    .await
    .unwrap();
}

/// A two-Message thread in the Owner's personal mailbox. The first Message
/// has one attachment; the Owner and the lawyer are both on the Project.
async fn personal_thread() -> (FiledThread, Uuid) {
    let f = fixture().await;
    let pg = f.pg.clone();
    PostgresDb::with_test_db(pg, seed_personal_thread(f)).await
}

async fn seed_personal_thread(f: Fixture) -> (FiledThread, Uuid) {
    let mailbox = owner_mailbox(&f).await;
    join_project(&f, f.project).await;
    let first = deliver(
        &f,
        mailbox,
        "thread-1@example.com",
        None,
        "2026-12-01T00:00:00Z",
    )
    .await;
    let second = deliver(
        &f,
        mailbox,
        "thread-2@example.com",
        None,
        "2026-12-02T00:00:00Z",
    )
    .await;
    let directory = tempfile::tempdir().unwrap();
    let storage: Arc<dyn cloud::StorageService> =
        Arc::new(cloud::FsStorage::new(directory.path()).await.unwrap());
    let attachment = crate::inbox::ingest_attachment_on(
        &f.pg,
        &f.db,
        &storage,
        f.firm,
        None,
        "notice.txt",
        "text/plain",
        b"synthetic notice",
    )
    .await
    .unwrap();
    pg_inbox::link_message_assets_on(&f.pg, f.firm, first, &[attachment])
        .await
        .unwrap();
    let conversation = crate::inbox::message_by_id(&f.db, first)
        .await
        .unwrap()
        .unwrap()
        .conversation_id;
    (
        FiledThread {
            f,
            conversation,
            messages: vec![first, second],
        },
        mailbox,
    )
}

fn confirm(
    conversation_id: Uuid,
    review: &thread::ThreadReview,
    kind: Option<&str>,
) -> thread::ThreadApproval {
    thread::ThreadApproval {
        conversation_id,
        project_id: review.project_id,
        review_revision: review.revision.clone(),
        messages: review.messages.iter().map(|m| m.message_id).collect(),
        kinds: kind
            .map(|kind| thread::AttachmentKind {
                message_id: review.messages[0].message_id,
                position: 0,
                kind: kind.into(),
            })
            .into_iter()
            .collect(),
    }
}

fn message_states(review: &thread::ThreadReview) -> Vec<thread::ItemState> {
    review
        .messages
        .iter()
        .map(|message| message.state)
        .collect()
}

/// Filing is confirmed once, survives an interruption, files nothing twice,
/// and leaves a Message that arrived after the review for a new confirmation.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn one_confirmation_files_the_listed_thread_and_a_retry_finishes_it() {
    use thread::ItemState::{NotFiled, OnFile};
    let (thread_fixture, mailbox) = personal_thread().await;
    let FiledThread {
        f,
        conversation,
        messages,
    } = thread_fixture;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let review = thread::review(&f.db, f.owner, conversation, f.project)
            .await
            .unwrap();
        assert_eq!(message_states(&review), [NotFiled, NotFiled]);
        assert_eq!(review.messages[0].attachments[0].state, NotFiled);

        for kind in [None, Some("not-a-kind")] {
            assert!(matches!(
                thread::approve(&f.db, f.owner, &confirm(conversation, &review, kind), true).await,
                Err(InboxError::Invalid(reason)) if reason.contains("notice.txt")
            ));
        }

        let late = deliver(
            &f,
            mailbox,
            "thread-3@example.com",
            None,
            "2026-12-03T00:00:00Z",
        )
        .await;
        let approval = confirm(conversation, &review, Some("letter"));
        let filings = thread::approve(&f.db, f.owner, &approval, true)
            .await
            .unwrap();
        assert_eq!(
            filings
                .iter()
                .map(|filing| filing.message_id)
                .collect::<Vec<_>>(),
            messages
        );

        // The worker files the first Message, then stops.
        crate::inbox_triage::file_approved_message(&f.db, &filings[0])
            .await
            .unwrap();
        let halfway = thread::review(&f.db, f.owner, conversation, f.project)
            .await
            .unwrap();
        assert_eq!(message_states(&halfway), [OnFile, NotFiled, NotFiled]);

        // The same confirmation finishes only what is still unfiled.
        let retry = thread::approve(&f.db, f.owner, &approval, true)
            .await
            .unwrap();
        assert_eq!(retry.len(), 1);
        assert_ne!(retry[0].review_revision, filings[1].review_revision);
        crate::inbox_triage::file_approved_message(&f.db, &retry[0])
            .await
            .unwrap();
        let done = thread::review(&f.db, f.owner, conversation, f.project)
            .await
            .unwrap();
        assert_eq!(message_states(&done), [OnFile, OnFile, NotFiled]);
        assert_eq!(done.messages[2].message_id, late);
        assert!(thread::approve(&f.db, f.owner, &approval, false)
            .await
            .unwrap()
            .is_empty());

        let jobs = crate::inbox_triage::pending_attachment_filings(10)
            .await
            .unwrap();
        assert_eq!(jobs.len(), 1);
        let filed = crate::communications::for_project(&f.db, f.project)
            .await
            .unwrap();
        assert_eq!(filed.len(), 2);
        assert!(filed
            .iter()
            .all(|row| row.direction == crate::communications::direction::INTERNAL));
        let threads = crate::communications::inbox_threads(f.project)
            .await
            .unwrap();
        assert!(filed.iter().all(|row| threads[&row.id] == conversation));
        assert_eq!(threads.len(), 2);

        // A participant without the mailbox sees the filed Messages only.
        assert!(crate::inbox::intake_detail(&f.db, f.lawyer, conversation)
            .await
            .is_err());
        assert!(crate::inbox::list_project(&f.db, f.lawyer, f.project)
            .await
            .unwrap()
            .is_empty());

        let row = crate::inbox::conversation_by_id(&f.db, conversation)
            .await
            .unwrap()
            .unwrap();
        let progress = thread::progress(&f.db, f.owner, &row).await.unwrap();
        assert_eq!(progress.len(), 1);
        assert_eq!((progress[0].on_file, progress[0].total), (2, 4));

        let recorded: Vec<(Uuid, String, serde_json::Value)> = sqlx::query_as(
            "SELECT project_id, review_revision, items FROM inbox_thread_filing ORDER BY id",
        )
        .fetch_all(f.pg.pool())
        .await
        .unwrap();
        assert_eq!(recorded.len(), 3);
        assert_eq!(
            (recorded[0].0, &recorded[0].1),
            (f.project, &review.revision)
        );
        assert_eq!(recorded[0].2["messages"].as_array().unwrap().len(), 2);
        assert_eq!(recorded[0].2["kinds"][0]["kind"], "letter");
    })
    .await;
}

#[tokio::test]
async fn a_person_outside_the_project_or_a_changed_list_cannot_file_a_thread() {
    let (
        FiledThread {
            f, conversation, ..
        },
        _,
    ) = personal_thread().await;
    let other = seed_project(&f.pg, &f.db, f.entity, f.firm, "beta-matter", "Beta Matter").await;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let outsider = persons::create(
            &f.db,
            &NewPerson::with_role("Synthetic Clerk", "file-clerk@example.test", Role::Clerk),
        )
        .await
        .unwrap()
        .id;
        for actor in [outsider, f.lawyer] {
            assert!(matches!(
                thread::review(&f.db, actor, conversation, f.project).await,
                Err(InboxError::Denied | InboxError::NotFound)
            ));
        }
        let review = thread::review(&f.db, f.owner, conversation, f.project)
            .await
            .unwrap();
        let mut stale = confirm(conversation, &review, Some("letter"));
        stale.messages.pop();
        assert!(matches!(
            thread::approve(&f.db, f.owner, &stale, true).await,
            Err(InboxError::Invalid(reason)) if reason.contains("Review it again")
        ));

        // A thread proposed for one Project can be filed to another.
        let approval = confirm(conversation, &review, None);
        thread::approve(&f.db, f.owner, &approval, false)
            .await
            .unwrap();
        join_project(&f, other).await;
        let moved = thread::review(&f.db, f.owner, conversation, other)
            .await
            .unwrap();
        let filings = thread::approve(&f.db, f.owner, &confirm(conversation, &moved, None), false)
            .await
            .unwrap();
        for filing in &filings {
            assert_eq!(filing.project_id, other);
            crate::inbox_triage::file_approved_message(&f.db, filing)
                .await
                .unwrap();
        }
        let elsewhere = thread::review(&f.db, f.owner, conversation, f.project)
            .await
            .unwrap();
        assert_eq!(
            message_states(&elsewhere),
            [thread::ItemState::FiledElsewhere; 2]
        );
        let row = crate::inbox::conversation_by_id(&f.db, conversation)
            .await
            .unwrap()
            .unwrap();
        sqlx::query("DELETE FROM person_project_role WHERE project_id = $1 AND person_id = $2")
            .bind(other)
            .bind(f.owner)
            .execute(f.pg.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE person SET role = 'lawyer' WHERE id = $1")
            .bind(f.owner)
            .execute(f.pg.pool())
            .await
            .unwrap();
        assert!(thread::progress(&f.db, f.owner, &row)
            .await
            .unwrap()
            .is_empty());
    })
    .await;
}

/// Mail already on the Project from its original email is recognized by
/// Message-ID, and by SHA-256 when another copy carries a different id.
#[tokio::test]
async fn a_thread_message_already_on_file_by_message_id_or_sha256_is_skipped() {
    let f = fixture().await;
    let digest = "a".repeat(64);
    let key = format!("mail/{digest}.eml");
    PostgresDb::with_test_db(f.pg.clone(), async {
        let mailbox = owner_mailbox(&f).await;
        join_project(&f, f.project).await;
        let by_id = deliver(
            &f,
            mailbox,
            "known@example.com",
            None,
            "2026-12-01T00:00:00Z",
        )
        .await;
        deliver(
            &f,
            mailbox,
            "copy@example.com",
            Some(&key),
            "2026-12-02T00:00:00Z",
        )
        .await;
        let mut original = inbound(
            f.firm,
            channel::EMAIL,
            "intake@example.com",
            "original@example.com",
            "sender@example.com",
        );
        original.raw_storage_key = Some(&key);
        let original = pg_inbox::ingest_inbound_on(&f.pg, &f.db, &original)
            .await
            .unwrap();
        let filed_copy = format!("inbox:{}", original.message_id);
        for source_ref in ["eml:known@example.com", &filed_copy] {
            crate::communications::ingest(
                &f.db,
                &crate::communications::IngestArgs {
                    project_id: f.project,
                    channel: crate::communications::channel::EMAIL_INBOUND,
                    direction: crate::communications::direction::INBOUND,
                    author_person_id: None,
                    counterparty: Some("sender@example.com"),
                    subject: None,
                    body: "Synthetic original",
                    source_ref: Some(source_ref),
                    asset_id: None,
                    occurred_at: "2026-12-01T00:00:00Z",
                },
            )
            .await
            .unwrap();
        }
        let conversation = crate::inbox::message_by_id(&f.db, by_id)
            .await
            .unwrap()
            .unwrap()
            .conversation_id;
        let review = thread::review(&f.db, f.owner, conversation, f.project)
            .await
            .unwrap();
        assert_eq!(message_states(&review), [thread::ItemState::OnFile; 2]);
        assert!(
            thread::approve(&f.db, f.owner, &confirm(conversation, &review, None), true)
                .await
                .unwrap()
                .is_empty()
        );
    })
    .await;
}

/// Internal notes stay off the list, an unsent reply cannot be filed, and an
/// attachment already on the Project needs no document kind.
#[tokio::test]
async fn a_thread_review_skips_notes_and_what_is_already_on_the_project() {
    use thread::ItemState::{NotFileable, NotFiled, OnFile};
    let (thread_fixture, mailbox) = personal_thread().await;
    let FiledThread {
        f,
        conversation,
        messages,
    } = thread_fixture;
    PostgresDb::with_test_db(f.pg.clone(), async {
        let note = deliver(
            &f,
            mailbox,
            "thread-note@example.com",
            None,
            "2026-12-03T00:00:00Z",
        )
        .await;
        for (id, direction) in [(note, "internal"), (messages[1], "outbound")] {
            sqlx::query(
                "UPDATE message SET direction = $2, delivery_state = 'queued' WHERE id = $1",
            )
            .bind(id)
            .bind(direction)
            .execute(f.pg.pool())
            .await
            .unwrap();
        }
        sqlx::query(
            "UPDATE asset SET project_id = $2, source_message_id = $3
             WHERE id = (SELECT asset_id FROM inbox_message_asset WHERE message_id = $1)",
        )
        .bind(messages[0])
        .bind(f.project)
        .bind(messages[0].to_string())
        .execute(f.pg.pool())
        .await
        .unwrap();
        let review = thread::review(&f.db, f.owner, conversation, f.project)
            .await
            .unwrap();
        assert_eq!(message_states(&review), [NotFiled, NotFileable]);
        assert_eq!(review.messages[0].attachments[0].state, OnFile);
        let approval = confirm(conversation, &review, None);
        hide_table(&f.pg, "inbox_thread_filing").await;
        assert!(matches!(
            thread::approve(&f.db, f.owner, &approval, true).await,
            Err(InboxError::Db(_))
        ));
        restore_table(&f.pg, "inbox_thread_filing").await;
        let filings = thread::approve(&f.db, f.owner, &approval, true)
            .await
            .unwrap();
        assert_eq!(filings.len(), 1);
        assert_eq!(filings[0].message_id, messages[0]);

        let row = crate::inbox::conversation_by_id(&f.db, conversation)
            .await
            .unwrap()
            .unwrap();
        let message = crate::inbox::message_by_id(&f.db, messages[0])
            .await
            .unwrap()
            .unwrap();
        sqlx::query("ALTER TABLE asset RENAME COLUMN source_message_id TO hidden_source")
            .execute(f.pg.pool())
            .await
            .unwrap();
        assert!(matches!(
            thread::review(&f.db, f.owner, conversation, f.project).await,
            Err(InboxError::Db(_))
        ));
        for table in ["message", "communication"] {
            hide_table(&f.pg, table).await;
            assert!(matches!(
                crate::inbox::filing::filed_projects(&row, &message).await,
                Err(InboxError::Db(_))
            ));
            restore_table(&f.pg, table).await;
        }
    })
    .await;
}
