//! The graph views against a real AGE 1.6.0 database. The fixture is
//! richer than the parity fixture: two firms, two matters, and every
//! person-level edge family, so each view's expected neighborhood and the
//! firm aggregation's four tie kinds are all exercised. Views read only the
//! PostgreSQL mirrors and the projection — no Surreal side is seeded, since
//! these surfaces have no Surreal counterpart to stay in parity with.

use super::{firm_view, lawyer_view, project_view, FirmView, GraphView, MAX_GRAPH_DEPTH};
use crate::postgres::fixtures::{connect, fresh_schema};
use crate::postgres::PostgresDb;
use std::collections::BTreeSet;

/// A synthetic two-firm graph: Firm A holds two lawyers (lead and
/// co-counsel), Firm B a client and an opposing lawyer. Matter One carries
/// the firm-vs-client participation; Matter Two is shared firm-side work.
/// The projection must be rebuilt after seeding (`project_graph`).
async fn seed(pg: &PostgresDb) -> Fixture {
    let inserted_at = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);

    let (entity, lead, counsel, client, opposing) = seed_reference(pg, inserted_at).await;
    let fixture = seed_edges(pg, inserted_at, entity, lead, counsel, client, opposing).await;
    sqlx::query("UPDATE project SET firm_id = CASE WHEN id = $1 THEN $2::uuid ELSE $3::uuid END WHERE id = ANY($4)")
        .bind(fixture.matter_one).bind(fixture.firm_a).bind(fixture.firm_b)
        .bind([fixture.matter_one, fixture.matter_two].as_slice())
        .execute(pg.pool()).await.unwrap();
    // Model an explicitly attributed source alongside an unreviewed historical edge.
    sqlx::query("UPDATE relationship SET source_id = to_jsonb(id), firm_id = $1, project_id = $2 WHERE kind='adverse_to'")
        .bind(fixture.firm_a).bind(fixture.matter_one).execute(pg.pool()).await.unwrap();
    crate::postgres_graph::project_graph(pg).await.unwrap();
    fixture
}

/// The reference rows and the four people, in both stores' shape: the
/// entity types and jurisdiction `seed_entity` names, the entity, and the
/// lead lawyer, co-counsel, client person, and opposing lawyer.
async fn seed_reference(
    pg: &PostgresDb,
    inserted_at: chrono::DateTime<chrono::Utc>,
) -> (uuid::Uuid, uuid::Uuid, uuid::Uuid, uuid::Uuid, uuid::Uuid) {
    sqlx::query(
        "INSERT INTO entity_type (id, name, inserted_at, updated_at) \
         VALUES ($1, 'Synthetic Entity Type', $2, $2)",
    )
    .bind(crate::test_support::SEED_ENTITY_TYPE_ID)
    .bind(inserted_at)
    .execute(&pg.0)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO jurisdiction (id, name, code, jurisdiction_type, inserted_at, updated_at) \
         VALUES ($1, 'Synthetic Jurisdiction', 'ZZ', 'state', $2, $2)",
    )
    .bind(crate::test_support::SEED_ENTITY_JURISDICTION_ID)
    .bind(inserted_at)
    .execute(&pg.0)
    .await
    .unwrap();

    let entity = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO entity (id, name, entity_type_id, jurisdiction_id, inserted_at, updated_at) \
         VALUES ($1, 'Synthetic Entity', $2, $3, $4, $4)",
    )
    .bind(entity)
    .bind(crate::test_support::SEED_ENTITY_TYPE_ID)
    .bind(crate::test_support::SEED_ENTITY_JURISDICTION_ID)
    .bind(inserted_at)
    .execute(&pg.0)
    .await
    .unwrap();

    // Lead lawyer, co-counsel, client, opposing lawyer — in that order.
    let mut people = Vec::new();
    for name in [
        "Lead Lawyer",
        "Co-counsel",
        "Client Person",
        "Opposing Lawyer",
    ] {
        let id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO person (id, name, email, inserted_at, updated_at) \
             VALUES ($1, $2, $3, $4, $4)",
        )
        .bind(id)
        .bind(name)
        .bind(format!("{id}@example.com"))
        .bind(inserted_at)
        .execute(&pg.0)
        .await
        .unwrap();
        people.push(id);
    }
    (entity, people[0], people[1], people[2], people[3])
}

/// The matters, firms, and every edge-family row the graph projection
/// carries: the entity role, both relationships, the participations, and
/// the firm memberships.
async fn seed_edges(
    pg: &PostgresDb,
    inserted_at: chrono::DateTime<chrono::Utc>,
    entity: uuid::Uuid,
    lead: uuid::Uuid,
    counsel: uuid::Uuid,
    client: uuid::Uuid,
    opposing: uuid::Uuid,
) -> Fixture {
    let matter_one = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO project (id, code, name, status, entity_id, inserted_at, updated_at) \
         VALUES ($1, 'SYN1', 'Matter One', 'active', $2, $3, $3)",
    )
    .bind(matter_one)
    .bind(entity)
    .bind(inserted_at)
    .execute(&pg.0)
    .await
    .unwrap();
    let matter_two = uuid::Uuid::now_v7();
    sqlx::query(
        "INSERT INTO project (id, code, name, status, entity_id, inserted_at, updated_at) \
         VALUES ($1, 'SYN2', 'Matter Two', 'active', $2, $3, $3)",
    )
    .bind(matter_two)
    .bind(entity)
    .bind(inserted_at)
    .execute(&pg.0)
    .await
    .unwrap();

    let firm_a = uuid::Uuid::now_v7();
    let firm_b = uuid::Uuid::now_v7();
    for (id, name, slug) in [(firm_a, "Firm A", "firm-a"), (firm_b, "Firm B", "firm-b")] {
        sqlx::query(
            "INSERT INTO firm (id, name, slug, status, inserted_at, updated_at) \
             VALUES ($1, $2, $3, 'active', $4, $4)",
        )
        .bind(id)
        .bind(name)
        .bind(slug)
        .bind(inserted_at)
        .execute(&pg.0)
        .await
        .unwrap();
    }

    seed_role_and_relationships(pg, inserted_at, entity, lead, client, opposing).await;

    // Matter One: lead lawyer firm-side, client person client-side.
    // Matter Two: co-counsel (Firm A) and opposing lawyer (Firm B), both
    // firm-side — the co-counsel tie.
    for (person, project, participation) in [
        (lead, matter_one, "lead"),
        (client, matter_one, "client"),
        (counsel, matter_two, "lead"),
        (opposing, matter_two, "lead"),
    ] {
        sqlx::query(
            "INSERT INTO person_project_role (person_id, project_id, participation, \
             inserted_at, updated_at) VALUES ($1, $2, $3, $4, $4)",
        )
        .bind(person)
        .bind(project)
        .bind(participation)
        .bind(inserted_at)
        .execute(&pg.0)
        .await
        .unwrap();
    }

    // Firm A holds both lawyers as members; Firm B the client and the opposing
    // lawyer. (Membership values are constrained to admin/lawyer/clerk and
    // do not reach the graph — only the MEMBER_OF edge does.)
    for (person, firm, membership) in [
        (lead, firm_a, "lawyer"),
        (counsel, firm_a, "lawyer"),
        (client, firm_b, "clerk"),
        (opposing, firm_b, "lawyer"),
    ] {
        sqlx::query(
            "INSERT INTO person_firm_role (person_id, firm_id, membership, inserted_at, \
             updated_at) VALUES ($1, $2, $3, $4, $4)",
        )
        .bind(person)
        .bind(firm)
        .bind(membership)
        .bind(inserted_at)
        .execute(&pg.0)
        .await
        .unwrap();
    }

    Fixture {
        lead,
        counsel,
        client,
        opposing,
        matter_one,
        matter_two,
        entity,
        firm_a,
        firm_b,
    }
}

/// The lead lawyer manages the entity, is adverse to the client, and is
/// related to the opposing lawyer — the person-level edge rows the firm
/// view's adversary and of-counsel arms aggregate from.
async fn seed_role_and_relationships(
    pg: &PostgresDb,
    inserted_at: chrono::DateTime<chrono::Utc>,
    entity: uuid::Uuid,
    lead: uuid::Uuid,
    client: uuid::Uuid,
    opposing: uuid::Uuid,
) {
    sqlx::query(
        "INSERT INTO entity_role (person_id, entity_id, role, inserted_at, updated_at) \
         VALUES ($1, $2, 'manages', $3, $3)",
    )
    .bind(lead)
    .bind(entity)
    .bind(inserted_at)
    .execute(&pg.0)
    .await
    .unwrap();
    for (from, to, kind, confidence, source) in [
        (lead, client, "adverse_to", 80, "manual"),
        (lead, opposing, "related_party", 60, "disclosure"),
    ] {
        sqlx::query(
            "INSERT INTO \"relationship\" (id, \"in\", \"out\", kind, confidence_pct, \
             source_kind, inserted_at, updated_at) \
             VALUES ($1, $2::jsonb, $3::jsonb, $4, $5, $6, $7, $7)",
        )
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(serde_json::json!({"tb": "person", "id": {"Uuid": from.to_string()}}).to_string())
        .bind(serde_json::json!({"tb": "person", "id": {"Uuid": to.to_string()}}).to_string())
        .bind(kind)
        .bind(confidence)
        .bind(source)
        .bind(inserted_at)
        .execute(&pg.0)
        .await
        .unwrap();
    }
}

struct Fixture {
    lead: uuid::Uuid,
    counsel: uuid::Uuid,
    client: uuid::Uuid,
    opposing: uuid::Uuid,
    matter_one: uuid::Uuid,
    matter_two: uuid::Uuid,
    entity: uuid::Uuid,
    firm_a: uuid::Uuid,
    firm_b: uuid::Uuid,
}

/// The rendered edge keys of a view: `type source->target` (with the
/// relationship kind where one exists), sorted — assertion-friendly and
/// direction-canonical (the endpoints are the stored edge's start/end).
fn edge_keys(view: &GraphView) -> Vec<String> {
    view.edges
        .iter()
        .map(|edge| match &edge.kind {
            Some(kind) => format!(
                "{} {}->{} ({kind})",
                edge.edge_type, edge.source, edge.target
            ),
            None => format!("{} {}->{}", edge.edge_type, edge.source, edge.target),
        })
        .collect()
}

fn node_ids(view: &GraphView) -> BTreeSet<String> {
    view.nodes.iter().map(|node| node.id.clone()).collect()
}

#[tokio::test]
async fn project_view_renders_the_matter_neighborhood() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let f = seed(&pg).await;

    let view = project_view(&pg, f.matter_one, 2).await.unwrap();
    let ids = node_ids(&view);
    for id in [f.matter_one, f.lead, f.client, f.firm_a, f.firm_b] {
        assert!(ids.contains(&id.to_string()));
    }
    for hidden in [f.counsel, f.opposing, f.entity, f.matter_two] {
        assert!(!ids.contains(&hidden.to_string()));
    }
    let adverse = view
        .edges
        .iter()
        .find(|e| e.edge_type == "RELATIONSHIP")
        .unwrap();
    assert_eq!(adverse.kind.as_deref(), Some("adverse_to"));
    assert_eq!(adverse.confidence_pct, Some(80));
    assert_eq!(adverse.source_kind.as_deref(), Some("manual"));

    // Depth 1 stops at the matter's own attachments.
    let shallow = project_view(&pg, f.matter_one, 1).await.unwrap();
    assert_eq!(shallow.nodes.len(), 5, "matter, two parties, two firms");
    assert_eq!(shallow.edges.len(), 4, "two works_on, two handles");

    // Depth beyond the server cap clamps to the cap — same as depth 3.
    let deep = project_view(&pg, f.matter_one, MAX_GRAPH_DEPTH)
        .await
        .unwrap();
    let clamped = project_view(&pg, f.matter_one, 255).await.unwrap();
    assert_eq!(deep, clamped);

    assert_eq!(node_ids(&deep), ids);
    assert!(!edge_keys(&deep).contains(&format!("MEMBER_OF {}->{}", f.opposing, f.firm_b)));
}

#[tokio::test]
async fn conflict_walk_admits_only_relationships_attributed_to_the_screening_firm() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let f = seed(&pg).await;
    let anchors = [crate::conflicts::NodeRef::person(f.lead)];
    let own = crate::postgres_graph::firm_conflict_traversal(&pg, f.firm_a, &anchors)
        .await
        .unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].kind, "adverse_to");
    assert_eq!(own[0].confidence_pct, 80);
    let foreign = crate::postgres_graph::firm_conflict_traversal(&pg, f.firm_b, &anchors)
        .await
        .unwrap();
    assert!(foreign.is_empty());
}

#[tokio::test]
async fn historical_relationship_provenance_is_visible_only_after_firm_attribution() {
    use crate::conflicts::NodeRef;
    use crate::postgres_graph::{firm_conflict_traversal, project_graph};

    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let f = seed(&pg).await;
    let source = uuid::Uuid::now_v7();
    let name = "Synthetic Lead's $name";

    sqlx::query("UPDATE person SET name = $1 WHERE id = $2")
        .bind(name)
        .bind(f.lead)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE relationship SET source_id = $1 WHERE kind = 'related_party'")
        .bind(serde_json::json!({"tb": "relationship_log", "id": {"Uuid": source}}))
        .execute(pg.pool())
        .await
        .unwrap();
    project_graph(&pg).await.unwrap();

    let anchors = [NodeRef::person(f.lead)];
    let hidden = firm_conflict_traversal(&pg, f.firm_b, &anchors)
        .await
        .unwrap();
    assert!(hidden.is_empty());

    sqlx::query(
        "UPDATE relationship SET project_id = $1, firm_id = $2 WHERE kind = 'related_party'",
    )
    .bind(f.matter_two)
    .bind(f.firm_b)
    .execute(pg.pool())
    .await
    .unwrap();

    let own = firm_conflict_traversal(&pg, f.firm_b, &anchors)
        .await
        .unwrap();
    let [edge] = own.as_slice() else {
        panic!("the reviewed attribution admits exactly one relationship");
    };
    assert_eq!(edge.from_id, f.lead.to_string());
    assert_eq!(edge.to_id, f.opposing.to_string());
    assert_eq!(edge.from_name.as_deref(), Some(name));
    assert_eq!(edge.kind, "related_party");
    assert_eq!(edge.confidence_pct, 60);

    let view = project_view(&pg, f.matter_two, 2).await.unwrap();
    let edge = view
        .edges
        .iter()
        .find(|edge| edge.kind.as_deref() == Some("related_party"))
        .unwrap();
    assert_eq!(edge.source_kind.as_deref(), Some("disclosure"));
    assert_eq!(edge.confidence_pct, Some(60));
    let projected_source: String = sqlx::query_scalar(
        "SELECT properties::text::jsonb->>'source_id' FROM navigator_graph.\"RELATIONSHIP\" WHERE properties::text::jsonb->>'kind' = $1",
    )
    .bind("related_party")
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert_eq!(projected_source, source.to_string());

    let foreign = firm_conflict_traversal(&pg, f.firm_a, &anchors)
        .await
        .unwrap();
    assert_eq!(foreign.len(), 1);
    assert_eq!(foreign[0].kind, "adverse_to");
    let missing = [NodeRef::person(uuid::Uuid::now_v7())];
    assert!(firm_conflict_traversal(&pg, f.firm_b, &missing)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn intake_blocks_on_unattributed_evidence_without_disclosing_it() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let f = seed(&pg).await;
    crate::postgres::fixtures::activate_application(&pg).await;
    PostgresDb::with_test_db(pg.clone(), async {
        let db = crate::application_store::ApplicationStore::uninitialized();
        let disclosure = uuid::Uuid::now_v7();
        sqlx::query("INSERT INTO disclosure (id, entity_id, project_id, kind, summary, inserted_at, updated_at) VALUES ($1,$2,$3,'conflict','Synthetic private finding',now(),now())")
            .bind(disclosure).bind(f.entity).bind(f.matter_two).execute(pg.pool()).await.unwrap();
        let screen = || crate::conflicts::check_new_matter(&db, f.firm_a, f.client, f.entity);
        let report = screen().await.unwrap();
        assert!(report.is_clear(), "{report:?}");
        sqlx::query("UPDATE disclosure SET project_id = NULL WHERE id = $1")
            .bind(disclosure).execute(pg.pool()).await.unwrap();
        let report = screen().await.unwrap();
        assert!(report.has_blocking());
        assert!(!report.is_clear());
        assert!(report.findings.is_empty());
        assert_eq!(report.summary_lines(), ["Matter opening requires reviewed attribution."]);
        sqlx::query("UPDATE disclosure SET project_id = $2 WHERE id = $1")
            .bind(disclosure).bind(f.matter_one).execute(pg.pool()).await.unwrap();
        let report = screen().await.unwrap();
        // The owned disclosure is visible, but a second path through a historical
        // entity role still requires review before intake can clear.
        assert!(report.has_blocking());
        assert!(report.summary_lines().iter().any(|line| line.contains("Synthetic private finding")));
        sqlx::query("UPDATE entity_role SET firm_id = $1 WHERE person_id = $2 AND entity_id = $3")
            .bind(f.firm_a).bind(f.lead).bind(f.entity).execute(pg.pool()).await.unwrap();
        let report = screen().await.unwrap();
        assert!(!report.has_blocking());
        assert!(report.summary_lines().iter().any(|line| line.contains("Synthetic private finding")));
    }).await;
}

#[tokio::test]
async fn lawyer_view_renders_the_person_neighborhood() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let f = seed(&pg).await;

    let view = lawyer_view(&pg, f.lead, &[f.firm_a], 2).await.unwrap();
    let ids = node_ids(&view);
    for id in [f.lead, f.client, f.matter_one, f.firm_a] {
        assert!(ids.contains(&id.to_string()));
    }
    for hidden in [f.opposing, f.entity, f.firm_b, f.matter_two] {
        assert!(!ids.contains(&hidden.to_string()));
    }
    let keys = edge_keys(&view);
    assert!(keys.contains(&format!("WORKS_ON {}->{}", f.lead, f.matter_one)));
    assert!(keys.contains(&format!("MEMBER_OF {}->{}", f.lead, f.firm_a)));
    assert!(keys.contains(&format!(
        "RELATIONSHIP {}->{} (adverse_to)",
        f.lead, f.client
    )));
    assert!(view.nodes.iter().any(
        |node| node.id == f.client.to_string() && node.name.as_deref() == Some("Client Person")
    ));
}

#[tokio::test]
async fn firm_view_aggregates_person_edges_into_firm_ties() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let f = seed(&pg).await;

    let FirmView { nodes, edges } = firm_view(&pg, f.firm_a).await.unwrap();

    let ids: BTreeSet<String> = nodes.iter().map(|node| node.id.clone()).collect();
    let expected: BTreeSet<String> = [f.firm_a, f.firm_b]
        .map(|id| id.to_string())
        .into_iter()
        .collect();
    assert_eq!(ids, expected, "the seed firm and its one counterpart");

    // Only ties with an attributed source or a Firm-owned matter contribute.
    let mut by_kind = std::collections::BTreeMap::new();
    for edge in &edges {
        assert_eq!(edge.source, f.firm_a.to_string());
        assert_eq!(edge.target, f.firm_b.to_string());
        assert_eq!(edge.edge_type, "FIRM_TIE");
        by_kind.insert(edge.kind.as_str(), edge.strength);
    }
    assert_eq!(
        by_kind,
        [("adversary", 1), ("client", 1)]
            .into_iter()
            .map(|(kind, strength)| (kind, i64::from(strength)))
            .collect(),
        "foreign matters and unreviewed historical edges contribute no counts"
    );

    // The view is depth-independent: the aggregation is one read regardless
    // of how the caller caps it.
    let again = firm_view(&pg, f.firm_a).await.unwrap();
    assert_eq!(again.edges, edges);
}

#[tokio::test]
async fn views_render_an_empty_neighborhood_for_an_unprojected_seed() {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let missing = uuid::Uuid::now_v7();

    let project = project_view(&pg, missing, 2).await.unwrap();
    assert_eq!(project.nodes.len(), 0);
    assert_eq!(project.edges.len(), 0);

    let lawyer = lawyer_view(&pg, missing, &[], 2).await.unwrap();
    assert_eq!(lawyer.nodes.len(), 0);

    let firm = firm_view(&pg, missing).await.unwrap();
    assert_eq!(firm.nodes.len(), 0);
    assert_eq!(firm.edges.len(), 0);
}

/// A Relationship Log row written at the attorney or Firm scope before
/// writes became Project-only.
async fn legacy_observation(pg: &PostgresDb, scope: &str, f: &Fixture) -> uuid::Uuid {
    let id = uuid::Uuid::now_v7();
    let mut tx = pg.pool().begin().await.unwrap();
    sqlx::query(
        "SELECT set_config('navigator.observation_firm', $1, true),
                        set_config('navigator.observation_actor', $2, true)",
    )
    .bind(f.firm_a.to_string())
    .bind(f.lead.to_string())
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO relationship_log (id, graph_scope, firm_id, actor_person_id, subject_type, \
         subject_id, action, detail) VALUES ($1, $2, $3, $4, 'person', $5, 'referral_source', 'x')",
    )
    .bind(id)
    .bind(scope)
    .bind(f.firm_a)
    .bind(f.lead)
    .bind(f.client)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One fixture checks visibility, replay and ownership changes end to end.
async fn manual_relationship_log_follows_its_project_author_and_firm() {
    use crate::relationship_logs::scoped::{
        append, derive, for_graph, Append, AppendResult, Scope, Subject,
    };
    use uuid::Uuid;

    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let f = seed(&pg).await;
    sqlx::query("UPDATE project SET firm_id = $1 WHERE id = $2")
        .bind(f.firm_a)
        .bind(f.matter_one)
        .execute(&pg.0)
        .await
        .unwrap();
    let input = Append {
        request_id: Uuid::now_v7(),
        firm_id: f.firm_a,
        project_id: f.matter_one,
        actor_id: f.lead,
        subject: Subject::Entity,
        subject_id: f.entity,
        action: "witness",
        detail: "Observed the signing",
    };
    let reused = PostgresDb::from_pool(
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone().database(&database))
            .await
            .unwrap(),
    );
    for _ in 0..2 {
        assert_eq!(
            append(&reused, &input).await.unwrap(),
            AppendResult::Recorded
        );
    }
    // The next borrower of the same connection has no observation authority.
    let missing_context = sqlx::query(
        "INSERT INTO relationship_log(actor_person_id, subject_id, subject_type, action, detail, graph_scope, firm_id)
         VALUES ($1, $1, 'person', 'witness', '', 'firm', $2)",
    )
    .bind(f.lead)
    .bind(f.firm_a)
    .execute(reused.pool())
    .await
    .unwrap_err();
    assert_eq!(
        missing_context
            .as_database_error()
            .and_then(sqlx::error::DatabaseError::code)
            .as_deref(),
        Some("42501")
    );
    let foreign_subject = Append {
        subject: Subject::Person,
        subject_id: f.opposing,
        request_id: Uuid::now_v7(),
        ..input
    };
    assert_eq!(
        append(&pg, &foreign_subject).await.unwrap(),
        AppendResult::ScopeOrSubjectUnavailable
    );
    let wrong_payload = Append {
        action: "vendor",
        ..input
    };
    assert_eq!(
        append(&pg, &wrong_payload).await.unwrap(),
        AppendResult::RequestIdInUse
    );
    // A colleague learns nothing from a request id that names someone else's log.
    let colleague = Append {
        actor_id: f.counsel,
        ..input
    };
    assert_eq!(
        append(&pg, &colleague).await.unwrap(),
        AppendResult::ScopeOrSubjectUnavailable
    );
    let nonmember = Append {
        actor_id: f.opposing,
        request_id: Uuid::now_v7(),
        ..input
    };
    assert_eq!(
        append(&pg, &nonmember).await.unwrap(),
        AppendResult::ScopeOrSubjectUnavailable
    );
    let wrong_firm = Append {
        firm_id: f.firm_b,
        request_id: Uuid::now_v7(),
        ..input
    };
    assert_eq!(
        append(&pg, &wrong_firm).await.unwrap(),
        AppendResult::ScopeOrSubjectUnavailable
    );
    derive(&pg, f.matter_one).await.unwrap();

    for (scope, id) in [
        (Scope::Project, f.matter_one),
        (Scope::Attorney, f.lead),
        (Scope::Firm, f.firm_a),
    ] {
        let rows = for_graph(&pg, scope, id, f.lead).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, input.request_id);
        assert_eq!(rows[0].source, id);
        assert_eq!(rows[0].subject_id, f.entity);
        assert_eq!(rows[0].action, "witness");
        assert_eq!(rows[0].project_id, Some(f.matter_one));
        assert!(!serde_json::to_value(&rows[0])
            .unwrap()
            .to_string()
            .contains(input.detail));
    }
    for (scope, id) in [
        (Scope::Project, f.matter_two),
        (Scope::Attorney, f.counsel),
        (Scope::Firm, f.firm_b),
    ] {
        assert!(for_graph(&pg, scope, id, f.lead).await.unwrap().is_empty());
    }

    assert!(for_graph(&pg, Scope::Project, f.matter_one, f.opposing)
        .await
        .unwrap()
        .is_empty());
    assert!(for_graph(&pg, Scope::Attorney, f.lead, f.counsel)
        .await
        .unwrap()
        .is_empty());
    sqlx::query("DELETE FROM person_firm_role WHERE person_id = $1 AND firm_id = $2")
        .bind(f.lead)
        .bind(f.firm_a)
        .execute(&pg.0)
        .await
        .unwrap();
    assert_eq!(
        append(&pg, &input).await.unwrap(),
        AppendResult::ScopeOrSubjectUnavailable
    );
    assert!(for_graph(&pg, Scope::Project, f.matter_one, f.lead)
        .await
        .unwrap()
        .is_empty());
    sqlx::query(
        "INSERT INTO person_firm_role (person_id, firm_id, membership) VALUES ($1, $2, 'lawyer')",
    )
    .bind(f.lead)
    .bind(f.firm_a)
    .execute(&pg.0)
    .await
    .unwrap();

    let private = legacy_observation(&pg, "attorney", &f).await;
    let rows = for_graph(&pg, Scope::Attorney, f.lead, f.lead)
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .any(|row| row.id == private && row.subject_id == f.client && row.project_id.is_none()));
    assert_eq!(
        for_graph(&pg, Scope::Firm, f.firm_a, f.lead)
            .await
            .unwrap()
            .len(),
        1
    );
    let firm = legacy_observation(&pg, "firm", &f).await;
    assert_eq!(
        for_graph(&pg, Scope::Firm, f.firm_a, f.lead)
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        for_graph(&pg, Scope::Attorney, f.lead, f.lead)
            .await
            .unwrap()
            .len(),
        2
    );

    sqlx::query("UPDATE project SET firm_id = $1 WHERE id = $2")
        .bind(f.firm_b)
        .bind(f.matter_one)
        .execute(&pg.0)
        .await
        .unwrap();
    assert!(for_graph(&pg, Scope::Project, f.matter_one, f.lead)
        .await
        .unwrap()
        .is_empty());
    assert!(for_graph(&pg, Scope::Firm, f.firm_b, f.lead)
        .await
        .unwrap()
        .is_empty());

    sqlx::query("DELETE FROM person_firm_role WHERE firm_id = $1")
        .bind(f.firm_a)
        .execute(&pg.0)
        .await
        .unwrap();
    sqlx::query("DELETE FROM firm WHERE id = $1")
        .bind(f.firm_a)
        .execute(&pg.0)
        .await
        .unwrap();
    let historical_owner: Uuid =
        sqlx::query_scalar("SELECT firm_id FROM relationship_log WHERE id = $1")
            .bind(firm)
            .fetch_one(&pg.0)
            .await
            .unwrap();
    assert_eq!(historical_owner, f.firm_a);
    assert!(for_graph(&pg, Scope::Attorney, f.lead, f.lead)
        .await
        .unwrap()
        .is_empty());
}

/// The derived rows, sorted, as `(source, project, scope, anchor)`.
async fn derived_rows(pg: &PostgresDb) -> Vec<(uuid::Uuid, uuid::Uuid, String, uuid::Uuid)> {
    sqlx::query_as(
        "SELECT source_log_id, project_id, graph_scope, anchor_id FROM derived_relationship_log \
         ORDER BY 1, 2, 3, 4",
    )
    .fetch_all(&pg.0)
    .await
    .unwrap()
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One fixture walks write, derive, replay, removal and rebuild.
async fn project_rows_derive_the_lawyer_and_firm_graphs() {
    use crate::relationship_logs::scoped::{
        append, derive, drifted_projects, for_graph, Append, AppendResult, Derivation, Scope,
        Subject,
    };
    use uuid::Uuid;

    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let f = seed(&pg).await;
    sqlx::query("UPDATE project SET firm_id = $1 WHERE id = $2")
        .bind(f.firm_a)
        .bind(f.matter_one)
        .execute(&pg.0)
        .await
        .unwrap();
    // Co-counsel is the Lawyer DRI; Firm B's lawyer also works the matter
    // firm-side, and Firm B must see none of Firm A's graph.
    for (person, dri) in [(f.counsel, true), (f.opposing, false)] {
        sqlx::query(
            "INSERT INTO person_project_role (person_id, project_id, participation, is_lawyer_dri) \
             VALUES ($1, $2, 'lawyer', $3)",
        )
        .bind(person)
        .bind(f.matter_one)
        .bind(dri)
        .execute(&pg.0)
        .await
        .unwrap();
    }
    let adverse = Append {
        request_id: Uuid::now_v7(),
        firm_id: f.firm_a,
        project_id: f.matter_one,
        actor_id: f.lead,
        subject: Subject::Person,
        subject_id: f.opposing,
        action: "adverse_to",
        detail: "Opposing party on the matter",
    };
    assert_eq!(append(&pg, &adverse).await.unwrap(), AppendResult::Recorded);

    // Until the derivation runs, only the Project graph shows the row.
    assert_eq!(drifted_projects(&pg).await.unwrap(), vec![f.matter_one]);
    assert!(for_graph(&pg, Scope::Firm, f.firm_a, f.lead)
        .await
        .unwrap()
        .is_empty());

    assert_eq!(
        derive(&pg, f.matter_one).await.unwrap(),
        Derivation {
            added: 3,
            removed: 0
        }
    );
    for (scope, seed, viewer) in [
        (Scope::Attorney, f.lead, f.lead),
        (Scope::Attorney, f.counsel, f.counsel),
        (Scope::Firm, f.firm_a, f.counsel),
    ] {
        let rows = for_graph(&pg, scope, seed, viewer).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].id, rows[0].project_id, rows[0].action.as_str()),
            (adverse.request_id, Some(f.matter_one), "adverse_to")
        );
    }
    for (scope, seed) in [(Scope::Attorney, f.opposing), (Scope::Firm, f.firm_b)] {
        assert!(for_graph(&pg, scope, seed, f.opposing)
            .await
            .unwrap()
            .is_empty());
    }

    // Replay writes nothing; a rebuild reproduces the same rows.
    assert_eq!(
        derive(&pg, f.matter_one).await.unwrap(),
        Derivation::default()
    );
    assert!(drifted_projects(&pg).await.unwrap().is_empty());
    let derived = derived_rows(&pg).await;
    sqlx::query("DELETE FROM derived_relationship_log")
        .execute(&pg.0)
        .await
        .unwrap();
    for project in drifted_projects(&pg).await.unwrap() {
        derive(&pg, project).await.unwrap();
    }
    assert_eq!(derived_rows(&pg).await, derived);

    // A change of Lawyer DRI moves the lawyer graph with it.
    sqlx::query("DELETE FROM person_project_role WHERE person_id = $1 AND project_id = $2")
        .bind(f.counsel)
        .bind(f.matter_one)
        .execute(&pg.0)
        .await
        .unwrap();
    assert!(for_graph(&pg, Scope::Attorney, f.counsel, f.counsel)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        derive(&pg, f.matter_one).await.unwrap(),
        Derivation {
            added: 0,
            removed: 1
        }
    );

    // Removing the source hides it at once and the derivation removes the rest.
    sqlx::query("DELETE FROM relationship_log WHERE id = $1")
        .bind(adverse.request_id)
        .execute(&pg.0)
        .await
        .unwrap();
    assert!(for_graph(&pg, Scope::Firm, f.firm_a, f.lead)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(drifted_projects(&pg).await.unwrap(), vec![f.matter_one]);
    assert_eq!(
        derive(&pg, f.matter_one).await.unwrap(),
        Derivation {
            added: 0,
            removed: 2
        }
    );
    assert!(derived_rows(&pg).await.is_empty());
}

/// The replay arrives through the same checked loader as an ordinary write.
async fn replay_relationship(
    pg: &PostgresDb,
    payload: serde_json::Value,
) -> Result<(), crate::postgres_graph::GraphError> {
    let mut connection = pg.pool().acquire().await.unwrap();
    crate::postgres_graph::load_edge(&mut connection, "relationship", payload).await
}

#[tokio::test]
async fn age_rebuild_converges_after_duplicate_and_stale_relationship_replays() {
    use crate::conflicts::NodeRef;
    use crate::postgres_graph::{
        firm_conflict_traversal, project_graph, validate_graph, GraphError,
    };
    use serde_json::json;

    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    let f = seed(&pg).await;
    let source_id: String =
        sqlx::query_scalar("SELECT source_id #>> '{}' FROM relationship WHERE kind = 'adverse_to'")
            .fetch_one(pg.pool())
            .await
            .unwrap();
    let payload = |kind, target, confidence, source_kind, source_id| {
        json!({
            "from_id": f.lead, "from_kind": "person", "to_id": target, "to_kind": "person",
            "kind": kind, "confidence_pct": confidence, "source_kind": source_kind,
            "source_id": source_id, "detail": null,
        })
    };
    let retained = payload(
        "adverse_to",
        f.client,
        80,
        "manual",
        Some(source_id.as_str()),
    );
    let deleted = payload("related_party", f.opposing, 60, "disclosure", None);
    assert!(validate_graph(&pg).await.unwrap().is_clean());

    // Simulate redelivery in reverse source order, including a duplicate.
    for replay in [&deleted, &retained, &retained] {
        replay_relationship(&pg, replay.clone()).await.unwrap();
    }
    assert!(!validate_graph(&pg).await.unwrap().is_clean());

    sqlx::query("DELETE FROM relationship WHERE kind = 'related_party'")
        .execute(pg.pool())
        .await
        .unwrap();
    let stale = replay_relationship(&pg, deleted).await.unwrap_err();
    let GraphError::Store(sqlx::Error::Database(stale)) = stale else {
        panic!("deleted source must be rejected by the checked AGE loader");
    };
    assert_eq!(stale.code().as_deref(), Some("23514"));

    for _ in 0..2 {
        let projection = project_graph(&pg).await.unwrap();
        assert_eq!(projection.edges.get("RELATIONSHIP"), Some(&1));
        let validation = validate_graph(&pg).await.unwrap();
        assert!(validation.is_clean(), "{validation:?}");

        let anchors = [NodeRef::person(f.lead)];
        let own = firm_conflict_traversal(&pg, f.firm_a, &anchors)
            .await
            .unwrap();
        let [edge] = own.as_slice() else {
            panic!("the rebuild retains one attributed relationship");
        };
        assert_eq!(edge.kind, "adverse_to");
        assert_eq!(edge.confidence_pct, 80);
        assert_eq!(edge.to_id, f.client.to_string());
        assert!(firm_conflict_traversal(&pg, f.firm_b, &anchors)
            .await
            .unwrap()
            .is_empty());

        let projected_sources: Vec<String> = sqlx::query_scalar(
            "SELECT properties::text::jsonb->>'source_id' FROM navigator_graph.\"RELATIONSHIP\"",
        )
        .fetch_all(pg.pool())
        .await
        .unwrap();
        assert_eq!(projected_sources, [source_id.as_str()]);
    }
}

/// An edge or row the reader does not know stops the view. A partial graph
/// would read as "no conflict".
#[test]
fn an_unknown_edge_or_unreadable_row_stops_the_view() {
    let row = |edge_type: &str| {
        let row = serde_json::json!({
            "edge_id": 7, "edge_type": edge_type, "kind": null, "role": "lawyer", "confidence_pct": null,
            "source_kind": null, "from_id": "a", "from_label": "Person", "to_id": "b", "to_label": "Matter",
            "from_name": null, "to_name": null
        });
        super::decode::<super::EdgeRow>(&row.to_string(), "edge").unwrap()
    };
    let known = super::edge_from_row(&row("WORKS_ON")).unwrap();
    assert_eq!(known.role.as_deref(), Some("lawyer"));
    assert!(matches!(
        super::edge_from_row(&row("SITS_NEAR")),
        Err(super::GraphError::Traversal)
    ));
    assert!(matches!(
        super::decode::<super::EdgeRow>("{", "edge"),
        Err(super::GraphError::Traversal)
    ));
}
