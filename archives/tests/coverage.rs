use archives::coverage::{CoverageManifest, Relation, RelationKind, Rule};
use cloud::StorageService;

fn table(schema: &str, name: &str) -> Relation {
    Relation {
        schema: schema.into(),
        name: name.into(),
        kind: RelationKind::Table,
        accessible: true,
    }
}

#[test]
fn coverage_detects_added_dropped_and_inaccessible_relations() {
    let expected = table("dbos", "workflow_status");
    let manifest = CoverageManifest {
        relations: vec![Rule::Export(expected.clone())],
    };
    assert!(manifest.verify(std::slice::from_ref(&expected)).is_ok());
    assert!(manifest.verify(&[]).is_err());
    assert!(manifest
        .verify(&[expected.clone(), table("graph", "edge")])
        .is_err());
    let mut inaccessible = expected;
    inaccessible.accessible = false;
    assert!(manifest.verify(&[inaccessible]).is_err());
}

#[test]
fn only_explicit_derived_views_can_be_excluded() {
    let mut view = table("public", "projection");
    view.kind = RelationKind::View;
    let manifest = CoverageManifest {
        relations: vec![Rule::Derived {
            relation: view.clone(),
            reason: "rebuild from stored events".into(),
        }],
    };
    assert!(manifest.verify(std::slice::from_ref(&view)).is_ok());
    view.kind = RelationKind::Table;
    assert!(manifest.verify(&[view]).is_err());
    let manifest = CoverageManifest {
        relations: vec![Rule::Derived {
            relation: table("public", "audit"),
            reason: "derived".into(),
        }],
    };
    assert!(manifest.verify(&[table("public", "audit")]).is_err());
}

#[test]
fn chat_retention_cannot_exempt_unrelated_relations() {
    for expected in [
        table("public", "assistant_chat"),
        table("public", "assistant_turn"),
    ] {
        let manifest = CoverageManifest {
            relations: vec![Rule::navigator_export(expected.clone())],
        };
        assert!(manifest.verify(std::slice::from_ref(&expected)).is_ok());
    }
    for expected in [table("public", "person"), table("other", "assistant_turn")] {
        let manifest = CoverageManifest {
            relations: vec![Rule::AssistantChatRetention {
                relation: expected.clone(),
                reason: "synthetic attempt to broaden a reviewed rule".into(),
            }],
        };
        assert!(manifest.verify(&[expected]).is_err());
    }
}

fn refusal(relations: Vec<Rule>, observed: &[Relation]) -> String {
    CoverageManifest { relations }
        .verify(observed)
        .unwrap_err()
        .to_string()
}

#[test]
fn malformed_rules_and_inventories_are_refused_by_name() {
    let person = table("public", "person");
    let mut hidden = person.clone();
    hidden.accessible = false;
    let mut view = table("public", "projection");
    view.kind = RelationKind::View;
    let mut foreign = table("public", "remote");
    foreign.kind = RelationKind::ForeignTable;
    let mut sequence = person.clone();
    sequence.kind = RelationKind::Sequence;

    assert_eq!(
        refusal(
            vec![Rule::Export(person.clone()), Rule::Export(person.clone())],
            &[]
        ),
        "duplicate coverage identity"
    );
    assert_eq!(
        refusal(vec![Rule::Export(hidden)], &[]),
        "export rules must require accessible stored data"
    );
    for relation in [view.clone(), foreign] {
        assert_eq!(
            refusal(vec![Rule::Export(relation)], &[]),
            "view or foreign source requires a separate coverage contract"
        );
    }
    assert_eq!(
        refusal(
            vec![Rule::Derived {
                relation: view.clone(),
                reason: "  ".into()
            }],
            &[]
        ),
        "only an explicitly justified ordinary view can be excluded"
    );
    let export = vec![Rule::Export(person.clone())];
    assert_eq!(
        refusal(export.clone(), &[person.clone(), person.clone()]),
        "duplicate observed identity"
    );
    assert_eq!(
        refusal(export.clone(), &[sequence]),
        "relation kind changed for public.person"
    );
    assert_eq!(
        refusal(export, &[table("public", "stranger")]),
        "unclassified relation public.stranger"
    );
}

/// A draft exports every stored relation as accessible and leaves each ordinary view unjustified, so it cannot
/// verify until a reviewer writes how the view is rebuilt.
#[test]
fn a_draft_needs_review_before_it_verifies() {
    let mut hidden = table("public", "person");
    hidden.accessible = false;
    let mut view = table("public", "projection");
    view.kind = RelationKind::View;
    let mut drafted = archives::coverage::draft(vec![hidden.clone(), view.clone()]);
    let mut exported = hidden.clone();
    exported.accessible = true;
    assert_eq!(drafted.relations[0], Rule::Export(exported.clone()));
    assert!(drafted.verify(&[exported.clone(), view.clone()]).is_err());
    drafted.relations[1] = Rule::Derived {
        relation: view.clone(),
        reason: "rebuilt from the stored person rows".into(),
    };
    assert!(drafted.verify(&[exported, view]).is_ok());
}

#[tokio::test]
async fn configured_postgres_refuses_missing_paired_inventory() {
    let dir = tempfile::tempdir().unwrap();
    let storage = cloud::FsStorage::new(dir.path()).await.unwrap();
    let result = archives::postgres::export_configured(
        |key| (key == "NAVIGATOR_POSTGRES_HOST").then(|| "127.0.0.1".into()),
        &storage,
        None,
    )
    .await;
    assert!(matches!(
        result,
        Some(archives::postgres::PostgresExport::Failed { .. })
    ));
    assert!(storage.list("").await.unwrap().is_empty());
}

#[tokio::test]
async fn paired_configuration_requires_the_navigator_connection() {
    let dir = tempfile::tempdir().unwrap();
    let storage = cloud::FsStorage::new(dir.path()).await.unwrap();
    let result = archives::postgres::export_configured(
        |key| (key == "NAVIGATOR_ARCHIVE_FORGEJO_USER").then(|| "synthetic".into()),
        &storage,
        None,
    )
    .await;
    assert!(matches!(
        result,
        Some(archives::postgres::PostgresExport::Failed { .. })
    ));
}
