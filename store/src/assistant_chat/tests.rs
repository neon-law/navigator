use super::*;
use crate::assistant_turns::{self, postgres_tests::person, TurnKind};
use crate::postgres::fixtures::{connect, fresh_schema};

#[tokio::test]
async fn chat_is_scoped_to_its_owner_and_distinct_from_the_standalone_transcript() {
    let (options, database) = fresh_schema().await.expect("synthetic PostgreSQL");
    let pg = connect(&options, &database).await;
    let owner = person(&pg).await;
    let other = person(&pg).await;
    let chat = create(&pg, owner).await.unwrap();
    let sibling = create(&pg, owner).await.unwrap();

    assert!(get_for(&pg, other, chat.id).await.unwrap().is_none());
    assert!(list_for(&pg, other, None).await.unwrap().is_empty());
    assert_eq!(
        get_for(&pg, owner, chat.id).await.unwrap(),
        Some(chat.clone())
    );
    assert_eq!(list_for(&pg, owner, None).await.unwrap().len(), 2);

    let prompt = test_turn(owner, TurnKind::Prompt, "What is a Matter?");
    let reply = test_turn(owner, TurnKind::Reply, "An engagement.");
    let outsider = test_turn(other, TurnKind::Reply, "Other Person's answer");
    assert!(append_turns(&pg, other, chat.id, &[outsider])
        .await
        .unwrap()
        .is_none());
    assert!(turns(&pg, other, chat.id).await.unwrap().is_none());

    let written = append_turns(&pg, owner, chat.id, &[prompt.clone(), reply])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(turns(&pg, owner, chat.id).await.unwrap().unwrap(), written);
    assert_eq!(written[0].content, "What is a Matter?");
    assert_eq!(written[1].content, "An engagement.");
    assert!(turns(&pg, owner, sibling.id)
        .await
        .unwrap()
        .unwrap()
        .is_empty());

    let duplicate = sqlx::query(
        "INSERT INTO assistant_turn (id, person_id, assistant_chat_id, position, kind, content) \
         VALUES ($1, $2, $3, 1, 'prompt', 'duplicate')",
    )
    .bind(Uuid::now_v7())
    .bind(owner)
    .bind(chat.id)
    .execute(pg.pool())
    .await
    .unwrap_err();
    assert!(duplicate.as_database_error().unwrap().is_unique_violation());
    let foreign_owner = sqlx::query(
        "INSERT INTO assistant_turn (id, person_id, assistant_chat_id, position, kind, content) \
         VALUES ($1, $2, $3, 3, 'prompt', 'wrong owner')",
    )
    .bind(Uuid::now_v7())
    .bind(other)
    .bind(chat.id)
    .execute(pg.pool())
    .await
    .unwrap_err();
    assert!(foreign_owner
        .as_database_error()
        .unwrap()
        .is_foreign_key_violation());

    assistant_turns::postgres::append(&pg, &prompt)
        .await
        .unwrap();
    assert_eq!(
        assistant_turns::postgres::history(&pg, owner)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        assistant_turns::postgres::purge(&pg, owner).await.unwrap(),
        1
    );
    assert_eq!(turns(&pg, owner, chat.id).await.unwrap().unwrap().len(), 2);

    assert!(!delete_for(&pg, other, chat.id).await.unwrap());
    assert!(delete_for(&pg, owner, chat.id).await.unwrap());
    assert!(turns(&pg, owner, chat.id).await.unwrap().is_none());
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM assistant_turn WHERE assistant_chat_id = $1")
            .bind(chat.id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
    assert_eq!(remaining, 0);
    pg.pool().close().await;
}

fn test_turn(person_id: Uuid, kind: TurnKind, content: &str) -> NewTurn {
    NewTurn {
        person_id,
        kind,
        content: content.into(),
        tool_name: None,
        input_tokens: None,
        output_tokens: None,
    }
}

#[tokio::test]
async fn expiry_is_fixed_and_purge_only_removes_due_chat_rows_and_turns() {
    let (options, database) = fresh_schema().await.expect("synthetic PostgreSQL");
    let pg = connect(&options, &database).await;
    let owner = person(&pg).await;
    let due = create(&pg, owner).await.unwrap();
    let younger = create(&pg, owner).await.unwrap();
    let prompt = test_turn(owner, TurnKind::Prompt, "Fixture prompt");
    for id in [due.id, younger.id] {
        append_turns(&pg, owner, id, std::slice::from_ref(&prompt))
            .await
            .unwrap()
            .unwrap();
    }
    assistant_turns::postgres::append(&pg, &prompt)
        .await
        .unwrap();

    let now = Utc::now();
    let created = now - chrono::TimeDelta::days(29);
    let expiry = created + chrono::TimeDelta::days(30);
    let expiry = sqlx::query_scalar::<_, DateTime<Utc>>(
        "UPDATE assistant_chat SET created_at = $1, expires_at = $2 WHERE id = $3 RETURNING expires_at",
    )
    .bind(created)
    .bind(expiry)
    .bind(younger.id)
    .fetch_one(pg.pool()).await.unwrap();
    let due_at = sqlx::query_scalar::<_, DateTime<Utc>>(
        "UPDATE assistant_chat SET created_at = $1, expires_at = $2 WHERE id = $3 RETURNING expires_at",
    )
    .bind(now - chrono::TimeDelta::days(30))
    .bind(now)
    .bind(due.id)
    .fetch_one(pg.pool()).await.unwrap();

    assert!(get_for(&pg, owner, due.id).await.unwrap().is_none());
    assert!(turns(&pg, owner, due.id).await.unwrap().is_none());
    assert!(
        append_turns(&pg, owner, due.id, std::slice::from_ref(&prompt))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(list_for(&pg, owner, None).await.unwrap()[0].id, younger.id);
    append_turns(&pg, owner, younger.id, &[prompt])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        get_for(&pg, owner, younger.id)
            .await
            .unwrap()
            .unwrap()
            .expires_at,
        expiry
    );

    assert_eq!(
        purge_expired(&pg, due_at - chrono::TimeDelta::microseconds(1))
            .await
            .unwrap(),
        0
    );
    assert_eq!(purge_expired(&pg, due_at).await.unwrap(), 1);
    assert_eq!(purge_expired(&pg, due_at).await.unwrap(), 0);
    let due_turns: i64 =
        sqlx::query_scalar("SELECT count(*) FROM assistant_turn WHERE assistant_chat_id = $1")
            .bind(due.id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
    assert_eq!(due_turns, 0);
    assert_eq!(
        turns(&pg, owner, younger.id).await.unwrap().unwrap().len(),
        2
    );
    assert_eq!(
        assistant_turns::postgres::history(&pg, owner)
            .await
            .unwrap()
            .len(),
        1
    );
    pg.pool().close().await;
}

#[tokio::test]
async fn interleaved_requests_keep_their_replies_after_the_right_prompt() {
    let (options, database) = fresh_schema().await.expect("synthetic PostgreSQL");
    let pg = connect(&options, &database).await;
    let owner = person(&pg).await;
    let chat = create(&pg, owner).await.unwrap();
    let first = start_exchange(&pg, chat.id, test_turn(owner, TurnKind::Prompt, "First"))
        .await
        .unwrap()
        .unwrap();
    let second = start_exchange(&pg, chat.id, test_turn(owner, TurnKind::Prompt, "Second"))
        .await
        .unwrap()
        .unwrap();
    let first_reply = test_turn(owner, TurnKind::Reply, "First answer");
    let second_reply = test_turn(owner, TurnKind::Reply, "Second answer");
    assert!(
        finish_exchange(&pg, owner, chat.id, second.id, &[second_reply])
            .await
            .unwrap()
    );
    assert!(finish_exchange(
        &pg,
        owner,
        chat.id,
        first.id,
        std::slice::from_ref(&first_reply)
    )
    .await
    .unwrap());
    assert!(
        !finish_exchange(&pg, owner, chat.id, first.id, &[first_reply])
            .await
            .unwrap()
    );
    let transcript = turns(&pg, owner, chat.id).await.unwrap().unwrap();
    let content: Vec<_> = transcript
        .iter()
        .map(|turn| turn.content.as_str())
        .collect();
    assert_eq!(
        content,
        ["First", "First answer", "Second", "Second answer"]
    );
    pg.pool().close().await;
}
