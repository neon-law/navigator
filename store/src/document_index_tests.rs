use super::*;
use crate::postgres::fixtures::{connect, fresh_schema};
use serde_json::json;

const DIMENSIONS: i32 = 3;

async fn database() -> PostgresDb {
    let (options, name) = fresh_schema().await;
    connect(&options, &name).await
}

/// A Firm, its Project, and a Person who can set the Firm's assumptions.
async fn matter(pg: &PostgresDb) -> (Uuid, Uuid, Uuid) {
    let (firm, project, person) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    let (entity, kind, place) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    sqlx::query("INSERT INTO jurisdiction(id,name) VALUES ($1,'Synthetic Place')")
        .bind(place)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO entity_type(id,name) VALUES ($1,'Synthetic Kind')")
        .bind(kind)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO entity(id,name,entity_type_id,jurisdiction_id) VALUES ($1,'Synthetic Entity',$2,$3)")
        .bind(entity)
        .bind(kind)
        .bind(place)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO firm(id,name,slug,entity_id,status) VALUES ($1,'Synthetic Firm','synthetic-firm',$2,'active')")
        .bind(firm)
        .bind(entity)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO person(id,name,email) VALUES ($1,'Synthetic Person',$1::text)")
        .bind(person)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO project(id,code,name,status,entity_id,firm_id) VALUES ($1,'synthetic','Synthetic Project','open',$2,$3)")
        .bind(project)
        .bind(entity)
        .bind(firm)
        .execute(pg.pool())
        .await
        .unwrap();
    (firm, project, person)
}

async fn choose_embedding(pg: &PostgresDb, firm: Uuid, person: Uuid) -> Embedding {
    for (version, key, value) in [
        (1, keys::DOCUMENT_MODEL_LOCATION, json!("us-west4")),
        (1, keys::DOCUMENT_EMBEDDING_MODEL, json!("embed-test")),
        (1, keys::DOCUMENT_EMBEDDING_DIMENSIONS, json!(DIMENSIONS)),
    ] {
        assume(pg, firm, person, version, key, &value).await;
    }
    Embedding {
        model: "embed-test".into(),
        dimensions: DIMENSIONS,
    }
}

async fn assume(
    pg: &PostgresDb,
    firm: Uuid,
    person: Uuid,
    version: i32,
    key: &str,
    value: &serde_json::Value,
) {
    sqlx::query("INSERT INTO firm_assumption(id,firm_id,key,value,version,set_by) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(Uuid::now_v7())
        .bind(firm)
        .bind(key)
        .bind(value)
        .bind(version)
        .bind(person)
        .execute(pg.pool())
        .await
        .unwrap();
}

/// File one revision. The digest is the id, so every revision differs.
async fn file(pg: &PostgresDb, project: Uuid, slug: &str, visibility: &str) -> Uuid {
    file_as(pg, project, slug, visibility, "unclassified", None).await
}

async fn file_as(
    pg: &PostgresDb,
    project: Uuid,
    slug: &str,
    visibility: &str,
    kind: &str,
    derived_from: Option<Uuid>,
) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO asset(id,storage_key,content_type,byte_size,sha256_hex,project_id,filename,kind,source,
             visibility,slug,derived_from,published_at)
         VALUES ($1,$2,'application/pdf',1,$2,$3,'a.pdf',$4,'upload',$5,$6,$7,'2026-99-99T00:00:00Z')",
    )
    .bind(id)
    .bind(id.simple().to_string())
    .bind(project)
    .bind(kind)
    .bind(visibility)
    .bind(slug)
    .bind(derived_from.map(|source| json!({"document_id": source, "version": 1, "sha256": "x"})))
    .execute(pg.pool())
    .await
    .unwrap();
    id
}

async fn message(pg: &PostgresDb, project: Uuid, direction: &str, body: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO communication(id,project_id,channel,direction,subject,body,occurred_at,inserted_at,updated_at)
         VALUES ($1,$2,'email_inbound',$3,'Synthetic subject',$4,'2026-03-04T12:00:00Z',now(),now())",
    )
    .bind(id)
    .bind(project)
    .bind(direction)
    .bind(body)
    .execute(pg.pool())
    .await
    .unwrap();
    id
}

async fn all(pg: &PostgresDb, project: Uuid, client: bool) -> Vec<Entry> {
    list(pg, project, client, &Filter::default()).await.unwrap()
}

async fn request_for(pg: &PostgresDb, subject: Uuid) -> Request {
    let (id, requested_at) = sqlx::query_as(
        "SELECT id, refresh_requested_at FROM document_index WHERE asset_id = $1 OR communication_id = $1",
    )
    .bind(subject)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    Request { id, requested_at }
}

fn reading(text: &str, vector: [f32; 3], from: Option<Uuid>) -> Reading {
    Reading {
        page_count: Some(2),
        has_text: true,
        text_asset_id: from,
        summary: text.into(),
        key_fields: json!({"amounts": ["$5"]}),
        summarizer_version: RULE_SUMMARIZER.into(),
        passages: vec![Passage {
            page: Some(2),
            start: 0,
            end: 9,
            text: text.into(),
            embedding: Some(vector.to_vec()),
        }],
    }
}

async fn passages(pg: &PostgresDb) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM document_passage")
        .fetch_one(pg.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn one_row_follows_each_live_document_and_communication() {
    let pg = database().await;
    let (_, project, _) = matter(&pg).await;
    let first = file(&pg, project, "lease", "client").await;
    let second = file(&pg, project, "lease", "internal").await;
    let note = message(&pg, project, "internal", "note").await;
    let shared = message(&pg, project, "inbound", "hello").await;

    let rows = all(&pg, project, false).await;
    assert_eq!(rows.len(), 3);
    let lease = rows.iter().find(|row| row.slug.is_some()).unwrap();
    assert_eq!((lease.asset_id, lease.version), (Some(second), 2));
    assert!(lease.stale && lease.document_date.is_some());
    let client = all(&pg, project, true).await;
    assert_eq!(client.len(), 1);
    assert_eq!(client[0].communication_id, Some(shared));
    assert_eq!(client[0].kind, "communication");

    // Undoing the head brings the earlier revision back; removing both, none.
    let retire = "UPDATE asset SET deleted_at = now() WHERE id = $1";
    sqlx::query(retire)
        .bind(second)
        .execute(pg.pool())
        .await
        .unwrap();
    let rows = all(&pg, project, false).await;
    assert!(rows
        .iter()
        .any(|row| row.asset_id == Some(first) && row.version == 1));
    sqlx::query("DELETE FROM asset WHERE id = $1")
        .bind(first)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("DELETE FROM communication WHERE id = $1")
        .bind(note)
        .execute(pg.pool())
        .await
        .unwrap();
    assert_eq!(all(&pg, project, false).await.len(), 1);
}

#[tokio::test]
async fn a_newer_request_wins_and_changed_text_drops_its_vectors() {
    let pg = database().await;
    let (firm, project, person) = matter(&pg).await;
    let embedding = choose_embedding(&pg, firm, person).await;
    let letter = message(&pg, project, "inbound", "first words").await;
    let request = request_for(&pg, letter).await;
    assert_eq!(
        requested(&pg, 10).await.unwrap(),
        std::slice::from_ref(&request)
    );
    let subject = subject(&pg, &request).await.unwrap().unwrap();
    assert!(matches!(subject.source, Source::Message { ref body, .. } if body == "first words"));
    let read = reading("first words", [1.0, 0.0, 0.0], None);
    assert!(complete(&pg, &request, &read, Some(&embedding))
        .await
        .unwrap());
    assert!(!all(&pg, project, false).await[0].stale);
    assert!(requested(&pg, 10).await.unwrap().is_empty());

    sqlx::query("UPDATE communication SET body = 'second words' WHERE id = $1")
        .bind(letter)
        .execute(pg.pool())
        .await
        .unwrap();
    let row = &all(&pg, project, false).await[0];
    assert!(row.stale && row.summary.is_none());
    assert_eq!(passages(&pg).await, 0);
    assert!(!complete(&pg, &request, &read, Some(&embedding))
        .await
        .unwrap());
    assert!(super::subject(&pg, &request).await.unwrap().is_none());

    let newer = request_for(&pg, letter).await;
    fail(&pg, &newer, "unreadable").await.unwrap();
    let row = &all(&pg, project, false).await[0];
    assert_eq!(row.refresh_error.as_deref(), Some("unreadable"));
    assert!(row.stale && requested(&pg, 10).await.unwrap().is_empty());

    sqlx::query("DELETE FROM communication WHERE id = $1")
        .bind(letter)
        .execute(pg.pool())
        .await
        .unwrap();
    assert!(all(&pg, project, false).await.is_empty());
}

#[tokio::test]
async fn a_vector_of_the_wrong_size_is_refused() {
    let pg = database().await;
    let (firm, project, person) = matter(&pg).await;
    let embedding = choose_embedding(&pg, firm, person).await;
    let id = message(&pg, project, "inbound", "words").await;
    let mut read = reading("words", [1.0, 0.0, 0.0], None);
    read.passages[0].embedding = Some(vec![1.0]);
    let request = request_for(&pg, id).await;
    assert!(complete(&pg, &request, &read, Some(&embedding))
        .await
        .is_err());
    assert!(
        all(&pg, project, false).await[0].stale,
        "nothing is half written"
    );
}

#[tokio::test]
async fn a_client_sees_nothing_read_from_an_internal_transcript() {
    let pg = database().await;
    let (firm, project, person) = matter(&pg).await;
    let embedding = choose_embedding(&pg, firm, person).await;
    let scan = file(&pg, project, "scan", "client").await;
    let text = file_as(
        &pg,
        project,
        "transcripts/scan.transcript.md",
        "internal",
        "transcript",
        Some(scan),
    )
    .await;
    let hidden = file(&pg, project, "memo", "internal").await;

    let request = request_for(&pg, scan).await;
    let Source::File(source) = subject(&pg, &request).await.unwrap().unwrap().source else {
        panic!("a scan is a file");
    };
    assert_eq!(source.transcript.map(|(id, _)| id), Some(text));
    let pointer = subject(&pg, &request_for(&pg, text).await)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        pointer.source,
        Source::Pointer("Transcript of scan.".into())
    );

    let read = reading("zebra crossing", [1.0, 0.0, 0.0], Some(text));
    assert!(complete(&pg, &request, &read, Some(&embedding))
        .await
        .unwrap());
    let memo = reading("zebra memo", [1.0, 0.0, 0.0], None);
    assert!(complete(
        &pg,
        &request_for(&pg, hidden).await,
        &memo,
        Some(&embedding)
    )
    .await
    .unwrap());

    let find = |client: bool| {
        let (pg, embedding) = (&pg, &embedding);
        async move {
            search(
                pg,
                project,
                client,
                embedding,
                &[1.0, 0.0, 0.0],
                Some("zebra"),
                10,
            )
            .await
            .unwrap()
        }
    };
    assert_eq!(find(false).await.len(), 2);
    assert!(find(true).await.is_empty());
    let client = all(&pg, project, true).await;
    assert_eq!(client.len(), 1);
    assert!(client[0].summary.is_none() && !client[0].has_text);
    assert_eq!(client[0].key_fields, json!({}));

    // Sharing the transcript shares what was read from it.
    let share = "UPDATE asset SET visibility = $2 WHERE id = $1";
    sqlx::query(share)
        .bind(text)
        .bind("client")
        .execute(pg.pool())
        .await
        .unwrap();
    assert_eq!(find(true).await[0].slug.as_deref(), Some("scan"));

    // Retiring the transcript takes its words out of the scan's row.
    sqlx::query("UPDATE asset SET deleted_at = now() WHERE id = $1")
        .bind(text)
        .execute(pg.pool())
        .await
        .unwrap();
    assert_eq!(find(false).await.len(), 1);
    assert!(all(&pg, project, true).await[0].stale);
    // Deleting the row outright does the same.
    let text = file_as(
        &pg,
        project,
        "transcripts/again.transcript.md",
        "internal",
        "transcript",
        Some(scan),
    )
    .await;
    let request = request_for(&pg, scan).await;
    let read = Reading {
        text_asset_id: Some(text),
        ..read
    };
    assert!(complete(&pg, &request, &read, Some(&embedding))
        .await
        .unwrap());
    sqlx::query("DELETE FROM asset WHERE id = $1")
        .bind(text)
        .execute(pg.pool())
        .await
        .unwrap();
    assert_eq!(find(false).await.len(), 1);
}

#[tokio::test]
async fn meaning_and_words_are_fused_and_other_models_are_ignored() {
    let pg = database().await;
    let (firm, project, person) = matter(&pg).await;
    let embedding = choose_embedding(&pg, firm, person).await;
    for (slug, text, vector) in [
        ("near", "the tenant pays each month", [1.0, 0.1, 0.0]),
        ("both", "the landlord collects rent", [0.9, 0.4, 0.0]),
        ("far", "an unrelated recipe", [0.0, 0.0, 1.0]),
    ] {
        let id = file(&pg, project, slug, "internal").await;
        let request = request_for(&pg, id).await;
        assert!(complete(
            &pg,
            &request,
            &reading(text, vector, None),
            Some(&embedding)
        )
        .await
        .unwrap());
    }
    let question = [1.0, 0.0, 0.0];
    let slugs = |hits: Vec<Hit>| {
        hits.into_iter()
            .filter_map(|hit| hit.slug)
            .collect::<Vec<_>>()
    };
    let meaning = search(&pg, project, false, &embedding, &question, None, 3)
        .await
        .unwrap();
    assert_eq!((meaning[0].page, meaning[0].version), (Some(2), 1));
    assert_eq!(slugs(meaning), ["near", "both", "far"]);
    let hybrid = search(
        &pg,
        project,
        false,
        &embedding,
        &question,
        Some("landlord"),
        3,
    )
    .await
    .unwrap();
    assert!((hybrid[0].score - (1.0 / 62.0 + 1.0 / 61.0)).abs() < 1e-9);
    assert_eq!(slugs(hybrid), ["both", "near", "far"]);
    let other = Embedding {
        model: "another".into(),
        ..embedding
    };
    assert!(search(&pg, project, false, &other, &question, None, 3)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn choosing_another_model_makes_every_row_stale_until_it_is_refreshed() {
    let pg = database().await;
    let (firm, project, person) = matter(&pg).await;
    assert_eq!(models(&pg, project).await.unwrap(), Models::default());
    let id = file(&pg, project, "lease", "internal").await;
    let request = request_for(&pg, id).await;
    assert!(complete(
        &pg,
        &request,
        &reading("words", [1.0, 0.0, 0.0], None),
        None
    )
    .await
    .unwrap());
    assert!(request_refresh(&pg, project, false, false)
        .await
        .unwrap()
        .is_empty());

    // Turning embeddings on leaves the summary good but the passages behind.
    choose_embedding(&pg, firm, person).await;
    assert!(!all(&pg, project, false).await[0].stale);
    assert_eq!(
        request_refresh(&pg, project, false, true)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        requested(&pg, 10).await.unwrap().is_empty(),
        "a dry run asks for nothing"
    );

    assume(
        &pg,
        firm,
        person,
        1,
        keys::DOCUMENT_SUMMARY_MODEL,
        &json!("summary-test"),
    )
    .await;
    assert_eq!(
        models(&pg, project).await.unwrap().summarizer_version(),
        "summary-test/document-summary-v1"
    );
    assert!(all(&pg, project, false).await[0].stale);
    assert_eq!(
        request_refresh(&pg, project, false, false)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(requested(&pg, 10).await.unwrap().len(), 1);

    // Clearing the location switches every model off at once.
    assume(
        &pg,
        firm,
        person,
        2,
        keys::DOCUMENT_MODEL_LOCATION,
        &json!(""),
    )
    .await;
    assert_eq!(models(&pg, project).await.unwrap(), Models::default());
    assert_eq!(
        request_refresh(&pg, project, true, true)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn the_index_filters_by_kind_and_date() {
    let pg = database().await;
    let (_, project, _) = matter(&pg).await;
    file(&pg, project, "lease", "internal").await;
    message(&pg, project, "inbound", "hello").await;
    let count = |filter: Filter| {
        let pg = &pg;
        async move { list(pg, project, false, &filter).await.unwrap().len() }
    };
    let day = NaiveDate::from_ymd_opt(2026, 3, 4);
    assert_eq!(
        count(Filter {
            kind: Some("communication".into()),
            ..Filter::default()
        })
        .await,
        1
    );
    assert_eq!(
        count(Filter {
            until: day,
            ..Filter::default()
        })
        .await,
        1
    );
    assert_eq!(
        count(Filter {
            since: day,
            ..Filter::default()
        })
        .await,
        2
    );
}

/// The original of a filed message points at the message. Its words are read
/// once, from the message itself.
#[tokio::test]
async fn the_original_of_a_message_points_at_the_message() {
    let pg = database().await;
    let (firm, project, person) = matter(&pg).await;
    choose_embedding(&pg, firm, person).await;
    let original = file(&pg, project, "letter", "internal").await;
    let letter = message(&pg, project, "inbound", "first words").await;
    sqlx::query("UPDATE communication SET asset_id=$2 WHERE id=$1")
        .bind(letter)
        .bind(original)
        .execute(&pg.0)
        .await
        .unwrap();
    let read = subject(&pg, &request_for(&pg, original).await)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        read.source,
        Source::Pointer("Saved source of the 2026-03-04 message.".into())
    );
}
