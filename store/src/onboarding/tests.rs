use super::*;
use crate::postgres::fixtures::{connect, fresh_schema};

#[tokio::test]
async fn adoption_links_an_existing_upload_and_reuses_the_filing_on_retry() {
    let (pg, project, _) = native_notation_fixture().await;
    let root = tempfile::tempdir().unwrap();
    let storage: Arc<dyn StorageService> =
        Arc::new(cloud::FsStorage::new(root.path()).await.unwrap());
    let upload = IngestArgs {
        project_id: project,
        source: "upload",
        filename: "signed.pdf",
        kind: "onboarding",
        content_type: "application/pdf",
        description: None,
        secondary_storage_key: None,
        visibility: "internal",
    };
    let identity = DocumentIdentity::default();
    file_document(&pg, &storage, &upload, &identity, None, b"signed")
        .await
        .unwrap();
    let signed_copy = DocumentIdentity {
        signing: Some(Signing {
            method: SigningMethod::DropboxSign,
            signed_on: chrono::NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
        }),
        ..Default::default()
    };
    assert!(matches!(
        file_document(&pg, &storage, &upload, &signed_copy, None, b"signed")
            .await
            .unwrap(),
        Filed::Revision(_)
    ));
    assert!(matches!(
        file_document(&pg, &storage, &upload, &signed_copy, None, b"signed")
            .await
            .unwrap(),
        Filed::Unchanged { .. }
    ));
    assert_eq!(
        filed_signing_methods(&pg, &[project]).await.unwrap()[&project],
        BTreeSet::from([SigningMethod::DropboxSign])
    );
    assert!(official_projects(&pg, &[project]).await.unwrap().is_empty());
    let provider = IngestArgs {
        source: "docusign",
        ..upload
    };
    let envelope = Uuid::new_v4();
    let tagged = DocumentIdentity {
        metadata: Some(serde_json::json!({"docusign_envelope_id": envelope})),
        ..identity
    };
    let recorded = file_document(&pg, &storage, &provider, &tagged, None, b"signed")
        .await
        .unwrap();
    assert!(matches!(recorded, Filed::Revision(_)));
    let replay = file_document(&pg, &storage, &provider, &tagged, None, b"signed")
        .await
        .unwrap();
    assert!(matches!(replay, Filed::Unchanged { .. }));
    let revisions = revisions(&pg, project, upload.filename).await.unwrap();
    assert_eq!(revisions.len(), 3);
    assert_eq!(revisions[0].storage_key, revisions[1].storage_key);
    assert_eq!(
        crate::document_pointers::envelope_id_from_asset_metadata(revisions[0].metadata.as_ref()),
        Some(envelope)
    );
    assert!(official_projects(&pg, &[project]).await.unwrap().is_empty());
    pg.pool().close().await;
}

#[tokio::test]
async fn historical_docusign_retainer_verification_preserves_the_existing_revision() {
    let (pg, project, firm, client_id, client_email) = retainer_project().await;
    let root = tempfile::tempdir().unwrap();
    let storage: Arc<dyn StorageService> =
        Arc::new(cloud::FsStorage::new(root.path()).await.unwrap());
    let filename = "2026.11.02_engagement-letter_signed.pdf";
    let upload = IngestArgs {
        project_id: project,
        source: "upload",
        filename,
        kind: "onboarding",
        content_type: "application/pdf",
        description: None,
        secondary_storage_key: None,
        visibility: "internal",
    };
    let envelope_id = Uuid::now_v7();
    let document = DocumentIdentity {
        metadata: Some(
            serde_json::json!({"docusign_envelope_id": envelope_id, "origin":"historic"}),
        ),
        signing: Some(Signing {
            method: SigningMethod::Docusign,
            signed_on: "2026-11-01".parse().unwrap(),
        }),
        ..Default::default()
    };
    file_document(
        &pg,
        &storage,
        &upload,
        &document,
        None,
        b"historical signed PDF",
    )
    .await
    .unwrap();
    let original = revisions(&pg, project, filename).await.unwrap().remove(0);
    let proof = VerifiedDocusignRetainer {
        asset_id: original.id,
        project_id: project,
        firm_id: firm,
        client_id,
        client_email: &client_email,
        slug: filename,
        sha256: &original.sha256_hex,
        envelope_id,
        completed_at: "2026-11-02T20:30:00-07:00".parse().unwrap(),
    };
    assert!(reconcile_docusign_retainer(&pg, &proof, false)
        .await
        .unwrap());
    assert!(official_projects(&pg, &[project]).await.unwrap().is_empty());
    assert!(!reconcile_docusign_retainer(
        &pg,
        &VerifiedDocusignRetainer {
            sha256: "different",
            ..proof
        },
        true
    )
    .await
    .unwrap());
    for _ in 0..2 {
        assert!(reconcile_docusign_retainer(&pg, &proof, true)
            .await
            .unwrap());
    }
    let rows = revisions(&pg, project, filename).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, original.id);
    assert_eq!(rows[0].sha256_hex, original.sha256_hex);
    assert_eq!(rows[0].visibility, "internal");
    assert_eq!(rows[0].signing.unwrap().signed_on.to_string(), "2026-11-02");
    assert_eq!(rows[0].metadata.as_ref().unwrap()["origin"], "historic");
    assert!(official_projects(&pg, &[project])
        .await
        .unwrap()
        .contains(&project));
    sqlx::query("UPDATE project SET status='closed' WHERE id=$1")
        .bind(project)
        .execute(pg.pool())
        .await
        .unwrap();
    assert!(!reconcile_docusign_retainer(&pg, &proof, true)
        .await
        .unwrap());
    pg.pool().close().await;
}

#[tokio::test]
async fn imported_dropbox_sign_retainer_requires_verification_of_the_current_revision() {
    let (pg, project, firm, client_id, client_email) = retainer_project().await;

    let root = tempfile::tempdir().unwrap();
    let storage: Arc<dyn StorageService> =
        Arc::new(cloud::FsStorage::new(root.path()).await.unwrap());
    let upload = IngestArgs {
        project_id: project,
        source: "upload",
        filename: "signed.pdf",
        kind: "onboarding",
        content_type: "application/pdf",
        description: None,
        secondary_storage_key: None,
        visibility: "internal",
    };
    let identity = DocumentIdentity::default();
    file_document(&pg, &storage, &upload, &identity, None, b"signed retainer")
        .await
        .unwrap();
    let rows = revisions(&pg, project, upload.filename).await.unwrap();
    let asset = &rows[0];
    let evidence = VerifiedDocument {
        asset_id: asset.id,
        project_id: project,
        firm_id: firm,
        client_id,
        client_email: &client_email,
        sha256: &asset.sha256_hex,
        request_id: "0123456789abcdef0123456789abcdef01234567",
        account_email: "signer@example.test",
        signed_on: chrono::NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
        actor: client_id,
    };
    for bad in [
        VerifiedDocument {
            sha256: "wrong",
            ..evidence
        },
        VerifiedDocument {
            client_email: "wrong@example.test",
            ..evidence
        },
        VerifiedDocument {
            firm_id: Uuid::nil(),
            ..evidence
        },
    ] {
        assert!(!record_verified_document(&pg, &bad, false).await.unwrap());
    }
    assert!(record_verified_document(&pg, &evidence, true)
        .await
        .unwrap());
    assert!(official_projects(&pg, &[project]).await.unwrap().is_empty());

    assert!(record_verified_document(&pg, &evidence, false)
        .await
        .unwrap());
    assert!(record_verified_document(&pg, &evidence, false)
        .await
        .unwrap());
    assert_eq!(
        official_projects(&pg, &[project]).await.unwrap(),
        HashSet::from([project])
    );
    assert_eq!(
        verified_providers(&pg, &[project]).await.unwrap()[&project],
        BTreeSet::from([SigningMethod::DropboxSign])
    );
    assert_eq!(
        revisions(&pg, project, upload.filename)
            .await
            .unwrap()
            .len(),
        1
    );

    file_document(
        &pg,
        &storage,
        &upload,
        &identity,
        None,
        b"different retainer",
    )
    .await
    .unwrap();
    let current = revisions(&pg, project, upload.filename).await.unwrap();
    let changed = VerifiedDocument {
        asset_id: current[0].id,
        sha256: &current[0].sha256_hex,
        ..evidence
    };
    assert!(!record_verified_document(&pg, &evidence, false)
        .await
        .unwrap());
    assert!(!record_verified_document(&pg, &changed, false)
        .await
        .unwrap());
    assert!(official_projects(&pg, &[project]).await.unwrap().is_empty());
    pg.pool().close().await;
}

async fn retainer_project() -> (PostgresDb, Uuid, Uuid, Uuid, String) {
    let (pg, project, notation) = native_notation_fixture().await;
    let (firm, _) = crate::postgres::fixtures::firm_for_notation(&pg, notation).await;
    let (client_id, client_email): (Uuid, String) = sqlx::query_as(
        "SELECT p.id,p.email FROM person p JOIN notation n ON n.person_id=p.id WHERE n.id=$1",
    )
    .bind(notation)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_project_role (project_id,person_id,participation,is_client_dri)
        VALUES ($1,$2,'client',true)",
    )
    .bind(project)
    .bind(client_id)
    .execute(pg.pool())
    .await
    .unwrap();

    (pg, project, firm, client_id, client_email)
}

async fn native_notation_fixture() -> (PostgresDb, Uuid, Uuid) {
    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    crate::postgres::fixtures::activate_application(&pg).await;
    let (_, notation, _) = crate::postgres::fixtures::workflow_fixture(&pg).await;
    let project =
        sqlx::query_scalar("UPDATE notation SET state='END' WHERE id=$1 RETURNING project_id")
            .bind(notation)
            .fetch_one(pg.pool())
            .await
            .unwrap();
    sqlx::query("UPDATE template SET kind='onboarding' WHERE id=(SELECT template_id FROM notation WHERE id=$1)")
        .bind(notation).execute(pg.pool()).await.unwrap();
    (pg, project, notation)
}

async fn check_evidence_names_what_is_missing_and_copied(pg: &PostgresDb, project: Uuid) {
    let unfiled = super::evidence(pg, project).await.unwrap();
    assert!(unfiled.official && unfiled.verified_by.is_none());
    assert_eq!(unfiled.missing.len(), 2, "{:?}", unfiled.missing);
    assert!(unfiled.missing[0].contains("no signed engagement letter PDF is filed"));
    assert!(unfiled.missing[1].ends_with("_engagement-letter_certificate.pdf."));
    let root = tempfile::tempdir().unwrap();
    let storage: Arc<dyn StorageService> =
        Arc::new(cloud::FsStorage::new(root.path()).await.unwrap());
    for filename in ["letter_signed.pdf", "copy_signed.pdf"] {
        let upload = IngestArgs {
            project_id: project,
            source: "upload",
            filename,
            kind: "onboarding",
            content_type: "application/pdf",
            description: None,
            secondary_storage_key: None,
            visibility: "internal",
        };
        let identity = DocumentIdentity {
            slug: Some(filename),
            ..DocumentIdentity::default()
        };
        file_document(pg, &storage, &upload, &identity, None, b"signed letter")
            .await
            .unwrap();
    }
    let copied = super::evidence(pg, project).await.unwrap();
    assert_eq!(copied.signed_pdf.as_deref(), Some("letter_signed.pdf"));
    assert!(
        copied.missing[0].ends_with(" Filed onboarding PDFs: letter_signed.pdf, copy_signed.pdf.")
    );
    assert_eq!(
        copied.missing[1..],
        ["The same onboarding PDF is filed more than once: letter_signed.pdf, copy_signed.pdf. Keep one and delete the rest."]
    );
}

#[tokio::test]
async fn only_completed_docusign_uuids_make_postgres_projects_official() {
    let (pg, project, notation) = native_notation_fixture().await;
    let disconnected = crate::application_store::ApplicationStore::uninitialized();
    PostgresDb::with_test_db(pg.clone(), async {
        let envelope = Uuid::now_v7().to_string();
        let provider = crate::signatures::SignatureProvider::DocuSign;
        let (first, second) = tokio::join!(
            crate::signatures::record_request(&disconnected, notation, provider, &envelope),
            crate::signatures::record_request(&disconnected, notation, provider, &envelope),
        );
        let signatures = first.unwrap();
        assert_eq!(signatures.id, second.unwrap().id);
        let (client, firm) = tokio::join!(
            crate::signatures::record_signer_completion(
                &disconnected,
                provider,
                &envelope,
                "client"
            ),
            crate::signatures::record_signer_completion(&disconnected, provider, &envelope, "firm"),
        );
        assert!(client.unwrap() && firm.unwrap());
        let rows = crate::signatures::for_notation(&disconnected, notation)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].signer_completed("client") && rows[0].signer_completed("firm"));
        assert_eq!(
            signatures.state,
            crate::signatures::SignatureState::Requested
        );
        assert!(official_projects(&pg, &[project]).await.unwrap().is_empty());
        crate::signatures::stamp_signed(&disconnected, provider, &envelope, "2026-11-17T00:00:00Z")
            .await
            .unwrap();
        assert!(!crate::signatures::record_signer_completion(
            &disconnected,
            provider,
            &envelope,
            "late"
        )
        .await
        .unwrap());
        assert_eq!(
            official_projects(&pg, &[project]).await.unwrap(),
            HashSet::from([project])
        );
        check_evidence_names_what_is_missing_and_copied(&pg, project).await;

        sqlx::query("UPDATE signature SET provider_id='invalid-envelope' WHERE id=$1")
            .bind(signatures.id)
            .execute(pg.pool())
            .await
            .unwrap();
        assert!(official_projects(&pg, &[project]).await.unwrap().is_empty());

        sqlx::query("UPDATE signature SET provider_id=$2,state='declined' WHERE id=$1")
            .bind(signatures.id)
            .bind(&envelope)
            .execute(pg.pool())
            .await
            .unwrap();
        assert!(official_projects(&pg, &[project]).await.unwrap().is_empty());
        sqlx::query("UPDATE signature SET state='completed' WHERE id=$1")
            .bind(signatures.id)
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query(
        "UPDATE template SET kind='letter' WHERE id=(SELECT template_id FROM notation WHERE id=$1)",
    )
    .bind(notation)
    .execute(pg.pool())
    .await
    .unwrap();
        assert!(official_projects(&pg, &[project]).await.unwrap().is_empty());
        assert!(official_projects(&pg, &[Uuid::now_v7()])
            .await
            .unwrap()
            .is_empty());
    })
    .await;
    pg.pool().close().await;
}

#[tokio::test]
async fn terminal_signatures_cannot_be_completed_or_reclassified() {
    let (pg, _, notation) = native_notation_fixture().await;
    let disconnected = crate::application_store::ApplicationStore::uninitialized();
    let provider = crate::signatures::SignatureProvider::DocuSign;
    PostgresDb::with_test_db(pg.clone(), async {
        let declined = Uuid::now_v7().to_string();
        crate::signatures::record_request(&disconnected, notation, provider, &declined)
            .await
            .unwrap();
        assert!(
            crate::signatures::stamp_declined(&disconnected, provider, &declined)
                .await
                .unwrap()
        );
        assert!(!crate::signatures::stamp_signed(
            &disconnected,
            provider,
            &declined,
            "2026-11-17T00:00:00Z",
        )
        .await
        .unwrap());
        assert!(
            !crate::signatures::stamp_voided(&disconnected, provider, &declined)
                .await
                .unwrap()
        );
    })
    .await;
    pg.pool().close().await;
}

#[tokio::test]
async fn configured_signature_writes_never_fall_back_to_another_engine() {
    let (pg, _, notation) = native_notation_fixture().await;
    let disconnected = crate::application_store::ApplicationStore::uninitialized();
    let provider = crate::signatures::SignatureProvider::DocuSign;
    let envelope = Uuid::now_v7().to_string();
    PostgresDb::with_test_db(pg.clone(), async {
        let request =
            crate::signatures::record_request(&disconnected, notation, provider, &envelope)
                .await
                .unwrap();
        assert!(crate::signatures::stamp_signed(
            &disconnected,
            provider,
            &envelope,
            "2026-11-17T00:00:00Z",
        )
        .await
        .unwrap());
        let completed = crate::signatures::completed_for_notation(&disconnected, notation)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request.id, completed.id);
    })
    .await;
    pg.pool().close().await;
    let result = PostgresDb::with_test_db(
        pg,
        crate::signatures::record_request(&disconnected, notation, provider, &envelope),
    )
    .await;
    assert!(matches!(
        result,
        Err(crate::signatures::SignatureError::Postgres(
            crate::postgres::signatures::SignatureFamilyError::Unavailable
        ))
    ));
}

#[tokio::test]
async fn recorded_retainer_methods_use_scoped_onboarding_evidence() {
    let (pg, project, notation) = native_notation_fixture().await;
    let signatures = crate::signatures::SignatureProvider::ALL;
    let ids = [
        Uuid::new_v4().to_string(),
        "0123456789abcdef0123456789abcdef01234567".to_string(),
    ];
    for (provider, id) in signatures.iter().zip(&ids) {
        sqlx::query(
            "INSERT INTO signature(id,notation_id,provider,provider_id,state,inserted_at,updated_at)
                     VALUES ($1,$2,$3,$4,'requested',now(),now())",
        )
        .bind(Uuid::now_v7())
        .bind(notation)
        .bind(provider.as_str())
        .bind(id)
        .execute(pg.pool())
        .await
        .unwrap();
    }
    assert!(verified_providers(&pg, &[project])
        .await
        .unwrap()
        .is_empty());
    sqlx::query("UPDATE signature SET state='completed',signed_at=now() WHERE notation_id=$1")
        .bind(notation)
        .execute(pg.pool())
        .await
        .unwrap();
    assert_eq!(
        verified_providers(&pg, &[project]).await.unwrap()[&project],
        BTreeSet::from([SigningMethod::Docusign])
    );
    let mut asset_ids = Vec::new();
    for (kind, method) in [
        ("onboarding", "wet_ink"),
        ("onboarding", "dropbox_sign"),
        ("letter", "docusign"),
    ] {
        let id = Uuid::now_v7();
        asset_ids.push(id);
        sqlx::query("INSERT INTO asset (id,project_id,kind,storage_key,content_type,byte_size,sha256_hex,signing)
                     VALUES ($1,$2,$3,$4,'application/pdf',1,'synthetic',$5)")
            .bind(id).bind(project).bind(kind).bind(id.to_string())
            .bind(serde_json::json!({"method":method,"signed_on":"2026-10-01"}))
            .execute(pg.pool()).await.unwrap();
    }
    let methods = filed_signing_methods(&pg, &[project]).await.unwrap();
    assert_eq!(methods[&project].len(), 2);
    assert!(methods[&project].contains(&crate::documents::SigningMethod::WetInk));
    assert!(methods[&project].contains(&crate::documents::SigningMethod::DropboxSign));
    sqlx::query("UPDATE asset SET deleted_at=now() WHERE id=$1")
        .bind(asset_ids[0])
        .execute(pg.pool())
        .await
        .unwrap();
    assert_eq!(
        filed_signing_methods(&pg, &[project]).await.unwrap()[&project].len(),
        1
    );
    // An unsigned replacement is now the head of the same filing.
    sqlx::query("UPDATE asset SET slug='agreement.pdf' WHERE id=$1")
        .bind(asset_ids[1])
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO asset (id,project_id,kind,slug,storage_key,content_type,byte_size,sha256_hex)
                 VALUES ($1,$2,'onboarding','agreement.pdf','replacement','application/pdf',1,'synthetic')")
        .bind(Uuid::now_v7()).bind(project).execute(pg.pool()).await.unwrap();
    assert!(filed_signing_methods(&pg, &[project])
        .await
        .unwrap()
        .is_empty());
    // Older generated documents may carry only the Onboarding Notation's storage key.
    sqlx::query("UPDATE asset SET secondary_storage_key=$1 WHERE id=$2")
        .bind(crate::notations::signed_document_storage_key(notation))
        .bind(asset_ids[2])
        .execute(pg.pool())
        .await
        .unwrap();
    assert_eq!(
        filed_signing_methods(&pg, &[project]).await.unwrap()[&project],
        BTreeSet::from([SigningMethod::Docusign])
    );
    assert!(filed_signing_methods(&pg, &[Uuid::now_v7()])
        .await
        .unwrap()
        .is_empty());
    pg.pool().close().await;
}

/// LAW-559: a superseded onboarding notation never counts toward Official,
/// and a void Connect confirms supersedes it and frees the matter.
#[tokio::test]
async fn a_superseded_onboarding_is_not_official_and_a_void_supersedes() {
    let (pg, project, notation) = native_notation_fixture().await;
    let db = crate::application_store::ApplicationStore::uninitialized();
    PostgresDb::with_test_db(pg.clone(), async {
        let provider = crate::signatures::SignatureProvider::DocuSign;
        let completed = Uuid::now_v7().to_string();
        crate::signatures::record_request(&db, notation, provider, &completed)
            .await
            .unwrap();
        crate::signatures::stamp_signed(&db, provider, &completed, "2026-12-01T00:00:00Z")
            .await
            .unwrap();
        assert_eq!(
            official_projects(&pg, &[project]).await.unwrap(),
            HashSet::from([project])
        );
        let live = crate::notations::live_onboarding(&db, project)
            .await
            .unwrap();
        assert_eq!(live.map(|n| n.id), Some(notation));

        let first = crate::notations::supersede(&db, notation).await.unwrap();
        assert!(first.is_some());
        assert_eq!(
            crate::notations::supersede(&db, notation).await.unwrap(),
            first,
            "superseding again keeps the first instant"
        );
        assert!(official_projects(&pg, &[project]).await.unwrap().is_empty());
        assert!(crate::notations::live_onboarding(&db, project)
            .await
            .unwrap()
            .is_none());
        let read = crate::notations::find_by_id(&db, notation).await.unwrap();
        assert_eq!(read.and_then(|n| n.superseded_at), first);

        // A void on a fresh, live onboarding notation supersedes it.
        sqlx::query("UPDATE notation SET superseded_at=NULL WHERE id=$1")
            .bind(notation)
            .execute(pg.pool())
            .await
            .unwrap();
        let voided = Uuid::now_v7().to_string();
        sqlx::query("DELETE FROM signature WHERE notation_id=$1")
            .bind(notation)
            .execute(pg.pool())
            .await
            .unwrap();
        crate::signatures::record_request(&db, notation, provider, &voided)
            .await
            .unwrap();
        assert!(crate::signatures::stamp_voided(&db, provider, &voided)
            .await
            .unwrap());
        assert!(crate::notations::live_onboarding(&db, project)
            .await
            .unwrap()
            .is_none());
    })
    .await;
    pg.pool().close().await;
}

#[tokio::test]
async fn a_lawyer_attestation_verifies_the_current_revision_until_a_newer_one() {
    let (pg, project, firm, client_id, client_email) = retainer_project().await;
    let root = tempfile::tempdir().unwrap();
    let storage: Arc<dyn StorageService> =
        Arc::new(cloud::FsStorage::new(root.path()).await.unwrap());
    let upload = IngestArgs {
        project_id: project,
        source: "upload",
        filename: "signed.pdf",
        kind: "onboarding",
        content_type: "application/pdf",
        description: None,
        secondary_storage_key: None,
        visibility: "internal",
    };
    file_document(
        &pg,
        &storage,
        &upload,
        &DocumentIdentity::default(),
        None,
        b"wet ink",
    )
    .await
    .unwrap();
    let asset = &revisions(&pg, project, upload.filename).await.unwrap()[0];
    let evidence = AttestedDocument {
        asset_id: asset.id,
        project_id: project,
        firm_id: firm,
        client_id,
        client_email: &client_email,
        sha256: &asset.sha256_hex,
        method: AttestedMethod::WetInk,
        envelope_id: None,
        account_email: "lawyer@example.test",
        client_signed_on: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
        firm_signed_on: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
        actor: client_id,
    };
    // A dry run records nothing.
    assert!(record_attested_document(&pg, &evidence, true)
        .await
        .unwrap());
    assert!(official_projects(&pg, &[project]).await.unwrap().is_empty());
    // The write verifies the Project and reads back idempotently.
    assert!(record_attested_document(&pg, &evidence, false)
        .await
        .unwrap());
    assert!(record_attested_document(&pg, &evidence, false)
        .await
        .unwrap());
    assert_eq!(
        official_projects(&pg, &[project]).await.unwrap(),
        HashSet::from([project])
    );
    let read = super::evidence(&pg, project).await.unwrap();
    assert_eq!(read.verified_by.as_deref(), Some("Synthetic"));
    assert_eq!(read.method.as_deref(), Some("wet_ink"));
    assert_eq!(
        read.client_signed_on,
        chrono::NaiveDate::from_ymd_opt(2026, 12, 1)
    );
    assert_eq!(
        read.firm_signed_on,
        chrono::NaiveDate::from_ymd_opt(2026, 12, 1)
    );
    // A newer same-slug revision returns the Project to Pitch until it is
    // attested in turn.
    file_document(
        &pg,
        &storage,
        &upload,
        &DocumentIdentity::default(),
        None,
        b"revised",
    )
    .await
    .unwrap();
    assert!(official_projects(&pg, &[project]).await.unwrap().is_empty());
    let revised = &revisions(&pg, project, upload.filename).await.unwrap()[0];
    assert!(!record_attested_document(&pg, &evidence, false)
        .await
        .unwrap());
    assert!(record_attested_document(
        &pg,
        &AttestedDocument {
            asset_id: revised.id,
            sha256: &revised.sha256_hex,
            ..evidence
        },
        false
    )
    .await
    .unwrap());
    assert_eq!(
        official_projects(&pg, &[project]).await.unwrap(),
        HashSet::from([project])
    );
    pg.pool().close().await;
}

#[tokio::test]
async fn a_countersign_attestation_cites_the_envelope_and_verifies_the_project() {
    let (pg, project, firm, client_id, client_email) = retainer_project().await;
    let root = tempfile::tempdir().unwrap();
    let storage: Arc<dyn StorageService> =
        Arc::new(cloud::FsStorage::new(root.path()).await.unwrap());
    let upload = IngestArgs {
        project_id: project,
        source: "upload",
        filename: "countersigned.pdf",
        kind: "onboarding",
        content_type: "application/pdf",
        description: None,
        secondary_storage_key: None,
        visibility: "internal",
    };
    file_document(
        &pg,
        &storage,
        &upload,
        &DocumentIdentity::default(),
        None,
        b"countersigned",
    )
    .await
    .unwrap();
    let asset = &revisions(&pg, project, upload.filename).await.unwrap()[0];
    let envelope = Uuid::now_v7();
    let evidence = AttestedDocument {
        asset_id: asset.id,
        project_id: project,
        firm_id: firm,
        client_id,
        client_email: &client_email,
        sha256: &asset.sha256_hex,
        method: AttestedMethod::DocusignCountersign,
        envelope_id: Some(envelope),
        account_email: "lawyer@example.test",
        client_signed_on: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
        firm_signed_on: chrono::NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(),
        actor: client_id,
    };
    assert!(record_attested_document(&pg, &evidence, false)
        .await
        .unwrap());
    assert_eq!(
        official_projects(&pg, &[project]).await.unwrap(),
        HashSet::from([project])
    );
    let read = super::evidence(&pg, project).await.unwrap();
    assert_eq!(read.method.as_deref(), Some("docusign_countersign"));
    assert_eq!(read.client_signed_on.unwrap().to_string(), "2026-12-01");
    assert_eq!(read.firm_signed_on.unwrap().to_string(), "2026-12-02");
    // The attestation row carries the cited envelope id and the method.
    let row: (String, Option<String>) = sqlx::query_as(
        "SELECT e.provider_request_id, e.method
         FROM onboarding_signature_evidence e
         WHERE e.project_id=$1 AND e.provider='lawyer_attested'",
    )
    .bind(project)
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert_eq!(row.0, envelope.to_string());
    assert_eq!(row.1.as_deref(), Some("docusign_countersign"));
    pg.pool().close().await;
}

#[tokio::test]
async fn agreements_list_notation_runs_and_unlinked_filings_and_pending_esign_tracks_the_request() {
    let (pg, project, notation) = native_notation_fixture().await;
    assert!(agreements(&pg, &[]).await.unwrap().is_empty());
    let code: String = sqlx::query_scalar("SELECT code FROM project WHERE id=$1")
        .bind(project)
        .fetch_one(pg.pool())
        .await
        .unwrap();
    let listed = agreements(&pg, &[project]).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (
            listed[0].project.as_str(),
            listed[0].notation_id,
            listed[0].state.as_str()
        ),
        (code.as_str(), Some(notation), "END")
    );
    assert!(pending_esign(&pg, &[project]).await.unwrap().is_empty());

    let root = tempfile::tempdir().unwrap();
    let storage: Arc<dyn StorageService> =
        Arc::new(cloud::FsStorage::new(root.path()).await.unwrap());
    let upload = IngestArgs {
        project_id: project,
        source: "upload",
        filename: "standalone-retainer.pdf",
        kind: "onboarding",
        content_type: "application/pdf",
        description: None,
        secondary_storage_key: None,
        visibility: "internal",
    };
    file_document(
        &pg,
        &storage,
        &upload,
        &DocumentIdentity::default(),
        None,
        b"filed",
    )
    .await
    .unwrap();
    let listed = agreements(&pg, &[project]).await.unwrap();
    assert_eq!(listed.len(), 2, "{listed:?}");
    let filed = listed.iter().find(|row| row.state == "filed").unwrap();
    assert_eq!(filed.title, "standalone-retainer.pdf");
    assert!(filed.document_id.is_some() && filed.notation_id.is_none());
    assert_eq!(documents(&pg, project).await.unwrap().len(), 1);

    let disconnected = crate::application_store::ApplicationStore::uninitialized();
    let envelope = Uuid::now_v7().to_string();
    PostgresDb::with_test_db(pg.clone(), async {
        crate::signatures::record_request(
            &disconnected,
            notation,
            crate::signatures::SignatureProvider::DocuSign,
            &envelope,
        )
        .await
        .unwrap();
    })
    .await;
    let pending = pending_esign(&pg, &[project]).await.unwrap();
    assert_eq!(pending[&project].provider_id, envelope);
    assert_eq!(pending[&project].state, "requested");
    let listed = agreements(&pg, &[project]).await.unwrap();
    let run = listed.iter().find(|row| row.notation_id.is_some()).unwrap();
    assert_eq!(run.envelope_id.as_deref(), Some(envelope.as_str()));
    assert_eq!(run.state, "requested");
    pg.pool().close().await;
}
