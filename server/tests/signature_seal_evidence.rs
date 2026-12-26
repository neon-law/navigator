//! Seal evidence comes from an account-bound completion and its two archived PDFs.

use std::sync::Arc;

use dioxus::prelude::*;
use serde_json::json;
use store::notations::{self, NewNotation};
use store::signatures::{
    self,
    seal::{self, SignerBinding, SignerPlan},
    SignatureProvider::{DocuSign, DropboxSign},
    SignatureState,
};
use store::test_support::{self, MemoryStorage};
use uuid::Uuid;
use webapp::components::{SealRole, SealState, SignatureSeal, SignatureSealData};
use webapp::sections::{
    notations::{load_notations, NotationsSource},
    PageLens,
};
use webapp::signature_seal_evidence as signature_seal;

#[path = "common/signature_seal.rs"]
mod fixture;

use fixture::{file_copy, CERTIFICATE, COMPLETED_AT, SIGNED_AT};

fn render_seal(seal: SignatureSealData) -> String {
    fn seal_page(seal: SignatureSealData) -> Element {
        rsx! { SignatureSeal { seal } }
    }
    let mut dom = VirtualDom::new_with_props(seal_page, seal);
    dom.rebuild_in_place();
    dioxus_ssr::render(&dom)
}

#[tokio::test]
#[expect(clippy::too_many_lines)] // One envelope's state and evidence change within the same fixture.
async fn a_matter_seal_uses_the_provider_signer_date_and_exact_filed_revision() {
    test_support::with_native_application_fixture(|db, pg| async move {
        let memory = Arc::new(MemoryStorage::default());
        let storage: Arc<dyn cloud::StorageService> = memory.clone();
        let firm = store::firms::firm_id_for_brand_key(&db, store::firms::CLOSED_BRAND_KEYS[0])
            .await
            .unwrap()
            .unwrap();
        let project = test_support::seed_project_on_firm(&db, Some(firm), "Synthetic seals").await;
        let person = test_support::dri_person(&db).await;
        let template = store::template_source::persist_contents(
            &db,
            &storage,
            project.id,
            "synthetic__engagement",
            include_str!("../../templates/notations/neon_law/onboarding__letter.md").into(),
            "a".repeat(40),
        )
        .await
        .unwrap()
        .template;
        let notation = notations::create(
            &db,
            &NewNotation::new(template.id, person, project.id, "END"),
        )
        .await
        .unwrap();
        let envelope = Uuid::new_v4();
        let account = Uuid::new_v4();
        let plan = SignerPlan {
            account,
            signers: vec![
                SignerBinding {
                    role: "client".into(),
                    mailbox: "provider-signer@example.test".into(),
                    bar_number: None,
                },
                SignerBinding {
                    role: "firm".into(),
                    mailbox: "lawyer-signer@example.test".into(),
                    bar_number: Some("NV 00001".into()),
                },
                SignerBinding {
                    role: "prior_counsel".into(),
                    mailbox: "prior-counsel@example.test".into(),
                    bar_number: None,
                },
            ],
        };
        let read = async |lens| {
            load_notations(
                &db,
                &storage,
                &NotationsSource {
                    project_id: project.id,
                    code: &project.code,
                    draft: None,
                    lens,
                    document_on_page: true,
                    workstreams_on_page: false,
                },
            )
            .await
            .unwrap()
            .document
            .seal
        };
        assert!(read(PageLens::Client).await.is_none());
        signatures::record_request(&db, notation.id, DocuSign, &envelope.to_string())
            .await
            .unwrap();
        let before_plan = read(PageLens::Client).await.unwrap();
        assert_eq!(before_plan.state, SealState::Awaiting);
        assert!(before_plan.signers.is_empty());
        let waiting = render_seal(before_plan);
        assert!(waiting.contains("Awaiting signature."));
        assert!(!waiting.contains("navigator-signature__seal"));
        seal::save(storage.as_ref(), notation.id, envelope, &plan)
            .await
            .unwrap();

        let pending = read(PageLens::Client).await.unwrap();
        assert_eq!(pending.state, SealState::Awaiting);
        assert_eq!(
            pending.signers[2].role_label.as_deref(),
            Some("prior counsel")
        );
        assert!(pending.signed_href.is_none());

        let request = signatures::latest_for_notation(&db, notation.id)
            .await
            .unwrap()
            .unwrap();
        for (state, expected) in [
            (SignatureState::Declined, SealState::Declined),
            (SignatureState::Voided, SealState::Voided),
            (SignatureState::Expired, SealState::Expired),
        ] {
            let mut ended = request.clone();
            ended.state = state;
            let seal =
                signature_seal::for_signature(&db, storage.as_ref(), &notation, &ended, true)
                    .await
                    .unwrap();
            assert_eq!(seal.state, expected);
            assert!(seal.signers.is_empty() && seal.signed_href.is_none());
        }

        let mut foreign = request.clone();
        foreign.notation_id = Uuid::new_v4();
        assert!(
            signature_seal::for_signature(&db, storage.as_ref(), &notation, &foreign, true)
                .await
                .is_none()
        );
        foreign.notation_id = notation.id;
        foreign.provider = DropboxSign.as_str().into();
        assert!(
            signature_seal::for_signature(&db, storage.as_ref(), &notation, &foreign, true)
                .await
                .is_none()
        );
        foreign.provider = DocuSign.as_str().into();
        foreign.provider_id = "invalid envelope ID".into();
        assert!(
            signature_seal::for_signature(&db, storage.as_ref(), &notation, &foreign, true)
                .await
                .is_none()
        );

        let observed = serde_json::from_value(json!({
            "envelopeId": envelope,
            "status": "completed",
            "completedDateTime": COMPLETED_AT,
            "signers": [{
                "name": "Synthetic Provider Signer",
                "email": "provider-signer@example.test",
                "status": "completed",
                "signedDateTime": SIGNED_AT,
                "routingOrder": "3"
            }, {
                "name": "Synthetic Provider Counsel",
                "email": "lawyer-signer@example.test",
                "status": "completed",
                "signedDateTime": "2026-12-10T12:45:00-08:00",
                "routingOrder": "1"
            }, {
                "name": "Synthetic Prior Counsel",
                "email": "prior-counsel@example.test",
                "status": "completed",
                "signedDateTime": "2026-12-10T12:44:00-08:00",
                "routingOrder": "2"
            }, {
                "name": "Synthetic Unbound Recipient",
                "email": "other-signer@example.test",
                "status": "completed",
                "signedDateTime": "2026-12-10T12:46:00-08:00",
                "routingOrder": "1"
            }]
        }))
        .unwrap();
        assert!(
            signatures::stamp_signed(&db, DocuSign, &envelope.to_string(), COMPLETED_AT)
                .await
                .unwrap()
        );
        assert!(read(PageLens::Lawyer).await.is_none());
        store::project_envelopes::observe(
            &pg,
            firm,
            account,
            project.id,
            chrono::Utc::now(),
            &observed,
        )
        .await
        .unwrap();
        assert!(read(PageLens::Lawyer).await.is_none());
        let signed = file_copy(
            &db,
            &storage,
            project.id,
            envelope,
            &notations::signed_document_storage_key(notation.id),
            "onboarding",
            false,
        )
        .await;
        assert!(
            read(PageLens::Client).await.is_none(),
            "the certificate has yet to be archived"
        );
        let certificate = file_copy(
            &db,
            &storage,
            project.id,
            envelope,
            &notations::certificate_of_completion_storage_key(notation.id),
            "onboarding",
            true,
        )
        .await;

        for lens in [PageLens::Lawyer, PageLens::Client] {
            let seal = read(lens)
                .await
                .expect("the authorized Notation has completed evidence");
            assert_eq!(seal.state, SealState::Signed);
            assert_eq!(seal.signers[0].role, SealRole::Client);
            assert_eq!(seal.signers[1].role, SealRole::Firm);
            assert_eq!(seal.signers[1].bar_number.as_deref(), Some("NV 00001"));
            assert_eq!(seal.signers[2].role_label.as_deref(), Some("prior counsel"));
            assert_eq!(seal.signers[3].role, SealRole::Unclassified);
            assert_eq!(
                seal.signers[0].email.as_deref(),
                (lens == PageLens::Lawyer).then_some("provider-signer@example.test")
            );
            assert_eq!(
                seal.signers.first().map(|signer| signer.name.as_str()),
                Some("Synthetic Provider Signer")
            );
            assert_eq!(seal.signers[0].signed_at.as_deref(), Some(SIGNED_AT));
            assert_eq!(
                seal.envelope_id.as_deref(),
                Some(envelope.to_string().as_str())
            );
            assert_eq!(
                seal.signed_sha256.as_deref(),
                Some(signed.sha256_hex.as_str())
            );
            let html = render_seal(seal.clone());
            assert!(html.contains("Synthetic Unbound Recipient — role unrecorded"));
            assert_eq!(
                html.contains("provider-signer@example.test"),
                lens == PageLens::Lawyer
            );
            assert!(seal.signed_href.unwrap().ends_with(&signed.sha256_hex));
            if lens == PageLens::Lawyer {
                assert!(seal
                    .certificate_href
                    .unwrap()
                    .ends_with(&certificate.sha256_hex));
            } else {
                assert!(seal.certificate_href.is_none());
            }
        }

        let mut mismatched = signatures::latest_for_notation(&db, notation.id)
            .await
            .unwrap()
            .unwrap();
        mismatched.signed_at = Some(SIGNED_AT.into());
        assert!(
            signature_seal::for_signature(&db, storage.as_ref(), &notation, &mismatched, true)
                .await
                .is_none()
        );

        let save_observation = async |evidence: &store::project_envelopes::ExternalEnvelope| {
            store::project_envelopes::observe(
                &pg,
                firm,
                account,
                project.id,
                chrono::Utc::now(),
                evidence,
            )
            .await
            .unwrap();
        };
        let mut incomplete = observed.clone();
        incomplete.status = "sent".into();
        save_observation(&incomplete).await;
        assert!(read(PageLens::Lawyer).await.is_none());
        incomplete.status = "completed".into();
        incomplete.completed_date_time = None;
        save_observation(&incomplete).await;
        assert!(read(PageLens::Lawyer).await.is_none());
        incomplete.completed_date_time = observed.completed_date_time;
        for signer in &mut incomplete.signers {
            signer.signed_date_time = None;
        }
        incomplete.signers[0].signed_date_time = observed.signers[0].signed_date_time;
        incomplete.signers[0].status = "sent".into();
        incomplete.signers[1].signed_date_time = Some("2026-12-10T14:00:00-08:00".parse().unwrap());
        save_observation(&incomplete).await;
        assert!(read(PageLens::Lawyer).await.is_none());
        save_observation(&observed).await;

        for (visibility, client_can_see) in [("internal", false), ("client", true)] {
            assert_eq!(
                store::assets::set_visibility(&db, project.id, signed.asset_id, visibility)
                    .await
                    .unwrap(),
                Some(true)
            );
            assert!(read(PageLens::Lawyer).await.is_some());
            assert_eq!(read(PageLens::Client).await.is_some(), client_can_see);
        }

        let cert_key = notations::certificate_of_completion_storage_key(notation.id);
        memory.remove(&cert_key);
        assert!(read(PageLens::Lawyer).await.is_none());
        storage
            .put(&cert_key, CERTIFICATE, "application/pdf")
            .await
            .unwrap();

        let mut duplicate_observation = observed.clone();
        let mut duplicate = duplicate_observation.signers[0].clone();
        duplicate.name = "Another recipient on the same mailbox".into();
        duplicate_observation.signers.push(duplicate);
        store::project_envelopes::observe(
            &pg,
            firm,
            account,
            project.id,
            chrono::Utc::now(),
            &duplicate_observation,
        )
        .await
        .unwrap();
        let ambiguous = read(PageLens::Lawyer).await.unwrap();
        assert_eq!(ambiguous.signers[0].role, SealRole::Unclassified);
        assert_eq!(
            ambiguous.signers.last().unwrap().role,
            SealRole::Unclassified
        );
        assert_eq!(ambiguous.signers[1].role, SealRole::Firm);

        let mut wrong_plan = plan;
        wrong_plan.account = Uuid::new_v4();
        seal::save(storage.as_ref(), notation.id, envelope, &wrong_plan)
            .await
            .unwrap();
        let historical = read(PageLens::Lawyer).await.unwrap();
        assert!(historical
            .signers
            .iter()
            .all(|signer| signer.role == SealRole::Unclassified));

        // A second Firm-account observation of the same ID is ambiguous.
        store::project_envelopes::observe(
            &pg,
            firm,
            Uuid::new_v4(),
            project.id,
            chrono::Utc::now(),
            &observed,
        )
        .await
        .unwrap();
        assert!(read(PageLens::Client).await.is_none());
    })
    .await;
}

#[tokio::test]
async fn signer_plan_distinguishes_missing_corrupt_and_unavailable_storage() {
    let root = tempfile::tempdir().unwrap();
    let storage = cloud::FsStorage::new(root.path()).await.unwrap();
    let notation = Uuid::new_v4();
    let envelope = Uuid::new_v4();
    assert!(seal::read(&storage, notation, envelope)
        .await
        .unwrap()
        .is_none());
    cloud::StorageService::put(
        &storage,
        &format!("notations/{notation}/signatures/{envelope}/signers.json"),
        b"invalid signer plan",
        "application/json",
    )
    .await
    .unwrap();
    assert!(matches!(
        seal::read(&storage, notation, envelope).await,
        Err(seal::SignerPlanError::Encoding(_))
    ));

    let blocked = tempfile::tempdir().unwrap();
    let storage = cloud::FsStorage::new(blocked.path()).await.unwrap();
    tokio::fs::write(blocked.path().join("notations"), b"not a directory")
        .await
        .unwrap();
    let plan = SignerPlan {
        account: Uuid::new_v4(),
        signers: vec![],
    };
    assert!(matches!(
        seal::save(&storage, notation, envelope, &plan).await,
        Err(seal::SignerPlanError::Storage(
            cloud::StorageError::Io { .. }
        ))
    ));
    assert!(matches!(
        seal::read(&storage, notation, envelope).await,
        Err(seal::SignerPlanError::Storage(
            cloud::StorageError::Io { .. }
        ))
    ));
}
