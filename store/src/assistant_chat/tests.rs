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
    assert!(list_for(&pg, other).await.unwrap().is_empty());
    assert_eq!(
        get_for(&pg, owner, chat.id).await.unwrap(),
        Some(chat.clone())
    );
    assert_eq!(list_for(&pg, owner).await.unwrap().len(), 2);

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
