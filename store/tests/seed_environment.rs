//! Integration coverage for environment-aware seed orchestration.
//!
//! Each test runs on the PostgreSQL fixture with an inert compatibility
//! handle, so a seed step that reached `SurrealDB` would fail. They assert the
//! public project and participation read seams.
//!
//! Tests that seed sample matters drive [`store::seed::seed_environment_with`]
//! rather than `seed_environment`, so the deployment profile is an argument
//! instead of a read of process environment. A sourced `.devx/env` would
//! otherwise decide what these tests assert.

use std::sync::Arc;

use store::persons::{self, NewPerson, Role};
use store::projects::{self, DriSide, NewProject};
use store::DeploymentEnvironment;

async fn storage() -> Arc<dyn cloud::StorageService> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "navigator-seed-env-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed),
    ));
    Arc::new(cloud::FsStorage::new(dir).await.unwrap())
}

#[tokio::test]
async fn domain_sale_revokes_admission_and_preserves_linked_records() {
    store::test_support::with_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let migration = include_str!("../postgres/migrations/20261223234000_retire_domain.sql");
        sqlx::raw_sql(
            "INSERT INTO brand (brand_key, name, website_url)
             VALUES ('delete-your-debt', 'DeleteYourDebt.com', 'https://www.deleteyourdebt.com');
             INSERT INTO social_handle (brand_key, provider, handle)
             VALUES ('delete-your-debt', 'instagram', 'synthetic');",
        )
        .execute(pg.pool())
        .await
        .unwrap();
        sqlx::raw_sql(migration).execute(pg.pool()).await.unwrap();
        let store = store::application_store::ApplicationStore::uninitialized();
        let linked = store::brands::find_by_key(&store, "delete-your-debt")
            .await
            .unwrap()
            .unwrap();
        assert!(linked.website_url.is_none());

        sqlx::query("DELETE FROM social_handle WHERE brand_key = $1")
            .bind(&linked.key)
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::raw_sql(migration).execute(pg.pool()).await.unwrap();
        assert!(store::brands::find_by_key(&store, &linked.key)
            .await
            .unwrap()
            .is_none());
    })
    .await;
}

/// Staging uses the persistent runtime profile. A roll must register Vesta
/// without requiring the disposable sample portfolio to run.
#[tokio::test]
async fn persistent_boot_registers_vesta_idempotently() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;
        let mut brand_id = None;
        for _ in 0..2 {
            store::seed::seed_environment_with(
                &application_store,
                &storage,
                DeploymentEnvironment::Production,
                store::seed::BrandSeed::Neon,
            )
            .await
            .unwrap();
            let vesta = store::brands::find_by_key(&application_store, "vesta")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(vesta.name, "Vesta Estate Planning");
            assert_eq!(vesta.typeface.as_deref(), Some("eb-garamond"));
            assert_eq!(vesta.primary_color.as_deref(), Some("#8A5A2B"));
            if let Some(id) = brand_id {
                assert_eq!(vesta.id, id);
            }
            brand_id = Some(vesta.id);
            let firms = store::firms::all(&application_store).await.unwrap();
            let practice = firms
                .iter()
                .find(|firm| firm.name == store::seed::FIRM_ENTITY_NAME)
                .expect("the practice firm is seeded");
            assert!(
                store::firms::brand_keys_for_firm(&application_store, practice.id)
                    .await
                    .unwrap()
                    .contains(&"vesta".to_string())
            );
            assert!(projects::all(&application_store).await.unwrap().is_empty());
        }
    })
    .await;
}

#[tokio::test]
async fn waleed_is_the_only_seeded_admin_dri_after_repeat_boots() {
    store::test_support::with_postgres(async {
        let app_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;
        for _ in 0..2 {
            store::seed::seed_environment_with(
                &app_store,
                &storage,
                DeploymentEnvironment::Production,
                store::seed::BrandSeed::Neon,
            )
            .await
            .unwrap();

            let partner = persons::find_by_email_ci(&app_store, "waleed@neonlaw.com")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(partner.role, Role::Admin);
            let practice = store::firms::all(&app_store)
                .await
                .unwrap()
                .into_iter()
                .find(|firm| firm.name == store::seed::FIRM_ENTITY_NAME)
                .unwrap();
            let memberships = store::firms::memberships_for_firm(&app_store, practice.id)
                .await
                .unwrap();
            let membership = memberships
                .iter()
                .find(|member| member.person_id == partner.id)
                .unwrap();
            assert_eq!(membership.membership, store::firms::FirmMembership::Admin);
            assert!(membership.is_dri);
            let dri_ids: Vec<_> = memberships
                .iter()
                .filter(|member| member.is_dri)
                .map(|member| member.person_id)
                .collect();
            assert_eq!(dri_ids, vec![partner.id]);
        }
    })
    .await;
}

#[tokio::test]
async fn sample_estate_reseeding_uses_vesta_and_preserves_the_project_id() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;
        let mut project_id = None;
        for _ in 0..2 {
            store::seed::seed_environment_with(
                &application_store,
                &storage,
                DeploymentEnvironment::Dev,
                store::seed::BrandSeed::Neon,
            )
            .await
            .unwrap();
            let estate =
                projects::find_by_code(&application_store, store::seed::SAMPLE_ESTATE_CODE)
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(estate.brand, "vesta");
            if let Some(id) = project_id {
                assert_eq!(estate.id, id);
            }
            project_id = Some(estate.id);
        }
    })
    .await;
}

/// A deployment holding real client files carries no invented ones, and no
/// fixture people either. The production profile is the whole predicate:
/// `NAVIGATOR_SIMULATED_MATTERS` cannot widen this, because it decides only
/// whether the banner renders and writes nothing itself.
#[tokio::test]
async fn a_seed_without_sample_matters_has_no_disposable_projects_or_people() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        let report = store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Production,
            store::seed::BrandSeed::Neon,
        )
        .await
        .unwrap();

        assert!(projects::all(&application_store).await.unwrap().is_empty());
        for email in ["lawyer@neonlaw.com", "client@neonlaw.com"] {
            assert!(
                persons::find_by_email_ci(&application_store, email)
                    .await
                    .unwrap()
                    .is_none(),
                "a real-matter deployment must not contain {email}"
            );
        }
        assert_eq!(report.projects_inserted, 0);
        assert_eq!(report.letters_inserted, 0);
        assert_eq!(report.answers_inserted, 0);
        assert_eq!(report.git_repositories_inserted, 0);
        assert_eq!(report.person_project_roles_inserted, 0);
        assert!(store::letters::list_all(&application_store)
            .await
            .unwrap()
            .is_empty());
        assert!(
            store::mailrooms::find_by_name(&application_store, "Sample Mail Center")
                .await
                .unwrap()
                .is_none(),
            "the synthetic mail centre is dev-only"
        );

        let firms = store::firms::all(&application_store).await.unwrap();
        assert_eq!(firms.len(), 2);
        assert!(firms
            .iter()
            .any(|firm| firm.name == "Neon Law" && firm.status == "suspended"));
        let practice = firms
            .iter()
            .find(|firm| firm.name == store::seed::FIRM_ENTITY_NAME)
            .expect("the practice firm is seeded");
        assert!(practice.entity_id.is_some());
        let brands = store::firms::brand_keys_for_firm(&application_store, practice.id)
            .await
            .unwrap();
        assert_eq!(brands, store::firms::CLOSED_BRAND_KEYS);
    })
    .await;
}

/// The default follows the deployment profile, which is what makes an
/// unconfigured production deployment safe and a local boot useful.
///
/// This is the pairing the `store::config` unit tests cover in isolation,
/// asserted here against the seed it actually governs — because the failure
/// being guarded against is not a wrong boolean, it is invented clients in a
/// database of real ones.
#[tokio::test]
async fn the_profile_decides_when_nothing_says_otherwise() {
    assert!(
        store::sample_matters_from(DeploymentEnvironment::Dev, |_| None).unwrap(),
        "a dev boot has nothing but fixtures"
    );
    assert!(
        !store::sample_matters_from(DeploymentEnvironment::Production, |_| None).unwrap(),
        "an unconfigured production deployment seeds no invented matters"
    );
    assert!(
        store::sample_matters_from(DeploymentEnvironment::Production, |_| Some(
            "true".to_string()
        ))
        .unwrap(),
        "the persistent staging deployment runs the production profile and says so"
    );
}

/// The fixture opens every sample matter, each with both DRIs, and nothing
/// else.
///
/// Several rather than one on purpose: one matter can only ever demonstrate
/// one shape of legal work, and the participation-scoped project list is not
/// worth looking at with a single row in it. The list is asserted exactly, so
/// a matter added to the table has to come here and say so.
#[tokio::test]
async fn the_fixture_opens_the_sample_matters_with_dris() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Dev,
            store::seed::BrandSeed::Neon,
        )
        .await
        .unwrap();

        let client = persons::find_by_email_ci(&application_store, "client@neonlaw.com")
            .await
            .unwrap()
            .expect("the fixture client");
        let lawyer = persons::find_by_email_ci(&application_store, "lawyer@neonlaw.com")
            .await
            .unwrap()
            .expect("lawyer fixture");

        let codes = store::seed::sample_matter_codes();
        assert_eq!(
            codes,
            [
                "sample-litigation",
                "sample-transactional",
                "sample-estate",
                "sample-divorce"
            ]
        );

        let dri = persons::find_by_email_ci(
            &application_store,
            store::seed::bootstrap_owner_email().as_str(),
        )
        .await
        .unwrap()
        .expect("bootstrap owner");

        for code in &codes {
            let matter = projects::find_by_code(&application_store, code)
                .await
                .unwrap()
                .into_iter()
                .next()
                .unwrap_or_else(|| panic!("the `{code}` matter"));
            assert_eq!(matter.status, "open", "{code}");
            assert_eq!(
                matter.repository_url.as_deref(),
                store::seed::sample_matter_repository(code),
                "{code} records the repository its portal bundle is built from"
            );

            let participations =
                projects::participations_for_project(&application_store, matter.id)
                    .await
                    .unwrap();
            assert!(
                participations.iter().any(|row| {
                    row.person_id == client.id && row.participation == "client" && row.is_client_dri
                }),
                "{code} has a client DRI"
            );
            // The disclosed lawyer participates; the *accountable* lawyer is the
            // deployment's bootstrap owner, which is what a Clerk resolves and what
            // a matter is answered for.
            assert!(
                participations
                    .iter()
                    .any(|row| { row.person_id == lawyer.id && row.participation == "lawyer" }),
                "{code} discloses a licensed lawyer"
            );
            assert!(
                participations
                    .iter()
                    .any(|row| { row.person_id == dri.id && row.is_lawyer_dri }),
                "{code} names the bootstrap owner as lawyer DRI"
            );
        }

        assert_eq!(
            projects::all(&application_store).await.unwrap().len(),
            codes.len(),
            "the fixture opens exactly the matters it declares"
        );
    })
    .await;
}

/// The fixture Admin is deliberately given no participation on any of them.
///
/// That absence is the ENG-81 decision made visible: privileged reach is a
/// place an administrator navigates to, not a silent widening of a shared
/// route. Adding a row for Admin "so the demo looks complete" would delete the
/// one thing this fixture demonstrates about the authorization model, so the
/// absence is asserted rather than left as a gap somebody helpfully fills.
#[tokio::test]
async fn the_fixture_admin_participates_in_nothing() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Dev,
            store::seed::BrandSeed::Neon,
        )
        .await
        .unwrap();

        let admin = persons::find_by_email_ci(&application_store, "admin@neonlaw.com")
            .await
            .unwrap()
            .expect("the fixture admin can sign in");

        for code in store::seed::sample_matter_codes() {
            let matter = projects::find_by_code(&application_store, code)
                .await
                .unwrap()
                .into_iter()
                .next()
                .unwrap_or_else(|| panic!("the `{code}` matter"));
            assert!(
                projects::participations_for_project(&application_store, matter.id)
                    .await
                    .unwrap()
                    .iter()
                    .all(|row| row.person_id != admin.id),
                "{code} must not carry a row for the unassigned administrator"
            );
        }
    })
    .await;
}

/// Every matter gets its own client Entity, so no two share one.
///
/// A shared Entity would be a quiet lie about the data model — three unrelated
/// clients cannot be one legal person — and it would make the estate matter and
/// the widget company indistinguishable on any surface that reads the Entity
/// rather than the Project.
#[tokio::test]
async fn each_sample_matter_has_its_own_client_entity() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Dev,
            store::seed::BrandSeed::Neon,
        )
        .await
        .unwrap();

        let mut entities = Vec::new();
        for code in store::seed::sample_matter_codes() {
            entities.push(
                projects::find_by_code(&application_store, code)
                    .await
                    .unwrap()
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| panic!("the `{code}` matter"))
                    .entity_id,
            );
        }
        let distinct: std::collections::BTreeSet<_> = entities.iter().collect();
        assert_eq!(
            distinct.len(),
            entities.len(),
            "each sample matter is opened for its own client"
        );
    })
    .await;
}

#[tokio::test]
async fn the_fixture_is_idempotent_and_repairs_participation_drift() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Dev,
            store::seed::BrandSeed::Neon,
        )
        .await
        .unwrap();
        let litigation = projects::find_by_code(&application_store, "sample-litigation")
            .await
            .unwrap()
            .into_iter()
            .next()
            .expect("the litigation matter");
        let client = persons::find_by_email_ci(&application_store, "client@neonlaw.com")
            .await
            .unwrap()
            .expect("litigation client");
        let role = projects::participations_for_project(&application_store, litigation.id)
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.person_id == client.id)
            .expect("client participation");
        projects::update_participation(&application_store, role.id, client.id, "lawyer")
            .await
            .unwrap();
        let before = projects::all(&application_store).await.unwrap().len();

        store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Dev,
            store::seed::BrandSeed::Neon,
        )
        .await
        .unwrap();

        assert_eq!(
            projects::all(&application_store).await.unwrap().len(),
            before
        );
        let repaired = projects::participations_for_project(&application_store, litigation.id)
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.person_id == client.id)
            .expect("repaired client participation");
        assert_eq!(repaired.participation, "client");
        assert!(repaired.is_client_dri);
    })
    .await;
}

#[tokio::test]
async fn the_fixture_does_not_claim_a_same_named_project() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        store::seed::seed_canonical(&application_store, &storage)
            .await
            .unwrap();
        let owner = persons::create(
            &application_store,
            &NewPerson::with_role(
                "Unrelated Litigant",
                "unrelated-litigation@example.com",
                Role::Client,
            ),
        )
        .await
        .unwrap();
        let squatter = projects::create(
            &application_store,
            &NewProject {
                code: "unrelated-litigation".into(),
                name: "Example Signal Labs v. Example Data Systems".into(),
                status: "closed".into(),
                entity_id: store::test_support::seed_entity(&application_store).await,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        projects::designate_dri(&application_store, squatter.id, owner.id, DriSide::Client)
            .await
            .unwrap();

        store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Dev,
            store::seed::BrandSeed::Neon,
        )
        .await
        .unwrap();

        assert_eq!(
            projects::find_by_id(&application_store, squatter.id)
                .await
                .unwrap()
                .expect("unrelated project survives")
                .status,
            "closed"
        );
        assert_ne!(
            projects::find_by_code(&application_store, "sample-litigation")
                .await
                .unwrap()
                .expect("the seeded litigation matter")
                .id,
            squatter.id
        );
    })
    .await;
}

/// The brand layer is the one seed besides the canonical set that reaches
/// production, so this asserts it there rather than in `dev`: a production
/// boot must carry every box we actually answer mail at.
///
/// Their being real is the point: `Address.yaml` belongs to the brand layer, not
/// to the disposable sample-matter fixture that supplies local matter rows on a
/// developer's laptop.
///
/// One boot carries them all. Each box stays keyed to the entity that holds it
/// — asserted by `each_entity_holds_only_its_own_box` below — which is the
/// boundary that actually matters for client mail.
#[tokio::test]
async fn a_production_boot_carries_only_the_published_firm_box() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Production,
            store::seed::BrandSeed::Neon,
        )
        .await
        .unwrap();

        // The mail centre itself is a row too, and `seed_mailrooms` synthesizes a
        // placeholder address for it because `mailrooms.address_id` is NOT NULL.
        // That placeholder is not a box anyone receives mail at, so it is filtered
        // out here rather than folded into the expected list.
        assert!(
            store::mailrooms::find_by_name(&application_store, "Ridgeview Mail Center")
                .await
                .unwrap()
                .is_some(),
            "a production boot carries the mail centre its boxes live in"
        );

        let mut boxes: Vec<String> = store::addresses::list_all(&application_store)
            .await
            .unwrap()
            .into_iter()
            .map(|a| a.line1)
            .filter(|line| !line.starts_with("(via mailroom:"))
            .collect();
        boxes.sort();
        assert_eq!(
            boxes,
            vec!["5150 Mae Anne Ave Ste 405-9002".to_string()],
            "a boot carries the one box the firm publishes and nothing else"
        );
    })
    .await;
}

/// The retired partnership's boxes do not seed.
///
/// `Neon Law`'s four boxes, one per state, are in neither the registry nor the
/// address layer. This is not tidiness: within the Ridgeview Mail Center the
/// box number is the whole address, so a `405-9777` row here would route mail
/// to a box the firm does not rent, and the three out-of-state addresses would
/// assert a presence in states no current entity holds a box in.
#[tokio::test]
async fn the_retired_partnerships_boxes_do_not_seed() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Production,
            store::seed::BrandSeed::Neon,
        )
        .await
        .unwrap();

        let simulated = store::entities::find_by_name(&application_store, "Neon Law")
            .await
            .unwrap()
            .expect("the simulated practice is seeded");
        let addresses = store::addresses::list_all(&application_store)
            .await
            .unwrap();
        assert!(addresses
            .iter()
            .all(|address| address.entity_id != Some(simulated.id)));
        let lines: Vec<_> = addresses.into_iter().map(|address| address.line1).collect();
        for retired in [
            "5150 Mae Anne Ave Ste 405-9777",
            "1990 N California Blvd Ste 800",
            "12 E 49th St 18th Floor",
            "720 Seneca St Ste 107-715",
        ] {
            assert!(
                !lines.iter().any(|line| line == retired),
                "{retired} belonged to the retired partnership and must not seed"
            );
        }
    })
    .await;
}

/// The firm's entity holds its published box, and no private or unverified
/// identity seeds beside it. A principal's trust, personal entity, or a
/// further corporation is runtime data supplied privately, never a shipped
/// row.
#[tokio::test]
async fn the_firm_holds_its_published_box_and_no_private_identity_seeds() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Production,
            store::seed::BrandSeed::Neon,
        )
        .await
        .unwrap();

        let firm = store::entities::find_by_name(&application_store, store::seed::FIRM_ENTITY_NAME)
            .await
            .unwrap()
            .expect("the firm entity seeds");
        let boxes: Vec<String> = store::addresses::for_entity(&application_store, firm.id)
            .await
            .unwrap()
            .into_iter()
            .map(|a| a.line1)
            .collect();
        assert_eq!(boxes, vec!["5150 Mae Anne Ave Ste 405-9002".to_string()]);

        for private in ["shook.family", "Nicholas Shook"] {
            assert!(
                store::entities::find_by_name(&application_store, private)
                    .await
                    .unwrap()
                    .is_none(),
                "{private} is not a verified public firm fact and must not seed"
            );
        }
    })
    .await;
}

/// A white-label tenant is a deliberate "seed nothing": it runs our
/// application but is not us, so none of our entities' postal identities
/// belong in its database.
#[tokio::test]
async fn a_tenant_boot_carries_none_of_our_addresses() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Production,
            store::seed::BrandSeed::Tenant,
        )
        .await
        .unwrap();

        assert!(store::addresses::list_all(&application_store)
            .await
            .unwrap()
            .is_empty());
    })
    .await;
}

/// Re-running a boot is the ordinary case — every deployment seeds on every
/// start — so the brand layer has to be idempotent like the two around it.
#[tokio::test]
async fn the_brand_layer_is_idempotent_across_boots() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        for _ in 0..2 {
            store::seed::seed_environment_with(
                &application_store,
                &storage,
                DeploymentEnvironment::Production,
                store::seed::BrandSeed::Neon,
            )
            .await
            .unwrap();
        }

        let second = store::seed::seed_brand(&application_store, store::seed::BrandSeed::Neon)
            .await
            .unwrap();
        assert_eq!(second.addresses_inserted, 0);
        assert_eq!(
            second.entities_inserted, 0,
            "the brand layer seeds entities too, and re-seeding must not duplicate them"
        );
        // One box plus the mail centre's own placeholder address. The mailroom
        // seed is find-or-create on a UNIQUE name, so a second boot must not mint
        // a second facility — nor a second placeholder address behind it.
        assert_eq!(second.mailrooms_inserted, 0);
        assert_eq!(
            store::addresses::list_all(&application_store)
                .await
                .unwrap()
                .len(),
            2
        );
    })
    .await;
}

/// The `dev` portfolio's sample mail still arrives after the mail centre
/// moved layers.
///
/// `seed_letters` resolves its mailroom by name and *skips* a record it cannot
/// find, so moving `seed_mailrooms` from the sample-matter fixture into the
/// brand layer put a cross-layer ordering dependency between them. It holds
/// only because `seed_environment` applies the brand layer before the
/// portfolio; reverse those two calls and this suite still passes everywhere
/// except here, with the mail silently absent rather than an error.
#[tokio::test]
async fn the_dev_portfolios_mail_survives_the_mailroom_moving_layers() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Dev,
            store::seed::BrandSeed::Neon,
        )
        .await
        .unwrap();

        let letters = store::letters::list_all(&application_store).await.unwrap();
        assert!(
            !letters.is_empty(),
            "a dev boot seeds the sample mail; an empty set means the mailroom \
         lookup silently skipped every record"
        );
        assert!(letters
            .iter()
            .any(|l| l.summary == "Notice of Intent to Lien"));
        assert!(
            store::mailrooms::find_by_name(&application_store, "Sample Mail Center")
                .await
                .unwrap()
                .is_some(),
            "the sample mail arrives at the synthetic mail centre"
        );
    })
    .await;
}

/// The practice this deployment already is: one entity-backed firm, both
/// house-brand keys, every sample matter pointed at it, and membership for
/// Admin / Lawyer / Clerk only. A second boot inserts nothing.
/// A first boot seeds a `brand` row for every key the practice then wears.
///
/// The fixture starts from an empty `brand` table, which is the state a real
/// pod boots into: `seed_practice`'s `attach_brand` can only succeed because
/// the seed registers every `CLOSED_BRAND_KEYS` entry first.
#[tokio::test]
async fn a_first_boot_registers_every_brand_key_the_practice_wears() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        store::seed::seed_environment_with(
            &application_store,
            &storage,
            DeploymentEnvironment::Dev,
            store::seed::BrandSeed::Neon,
        )
        .await
        .expect("a first boot seeds a database whose brand table starts empty");

        for key in store::firms::CLOSED_BRAND_KEYS {
            let brand = store::brands::find_by_key(&application_store, key)
                .await
                .unwrap()
                .unwrap_or_else(|| {
                    panic!("{key} is seeded as a brand row before any firm wears it")
                });
            assert_eq!(&brand.key, key);
            assert!(
                brand.primary_color.is_some(),
                "{key} seeds the compiled palette's primary hex"
            );
        }

        let firms = store::firms::all(&application_store).await.unwrap();
        assert_eq!(firms.len(), 2);
        assert!(firms
            .iter()
            .any(|firm| firm.name == "Neon Law" && firm.status == "suspended"));
        let practice = firms
            .iter()
            .find(|firm| firm.name == store::seed::FIRM_ENTITY_NAME)
            .expect("the practice firm is seeded");
        let brands = store::firms::brand_keys_for_firm(&application_store, practice.id)
            .await
            .unwrap();
        assert_eq!(brands, store::firms::CLOSED_BRAND_KEYS);
    })
    .await;
}

#[tokio::test]
async fn the_dev_boot_seeds_the_practice_once() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;

        for _ in 0..2 {
            store::seed::seed_environment_with(
                &application_store,
                &storage,
                DeploymentEnvironment::Dev,
                store::seed::BrandSeed::Neon,
            )
            .await
            .unwrap();
        }

        let firms = store::firms::all(&application_store).await.unwrap();
        let mut names: Vec<_> = firms.iter().map(|firm| firm.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["Guieb & Shook P.C.", "Neon Law"]);
        let firm = firms
            .iter()
            .find(|firm| firm.name == store::seed::FIRM_ENTITY_NAME)
            .expect("the practice firm is seeded");
        assert_eq!(firm.name, store::seed::FIRM_ENTITY_NAME);
        let entity_id = firm.entity_id.expect("the seeded practice is an entity");
        let entity = store::entities::find_by_id(&application_store, entity_id)
            .await
            .unwrap()
            .expect("firm.entity_id names a live entity");
        assert_eq!(entity.name, store::seed::FIRM_ENTITY_NAME);

        let brands = store::firms::brand_keys_for_firm(&application_store, firm.id)
            .await
            .unwrap();
        assert_eq!(brands, store::firms::CLOSED_BRAND_KEYS);

        for project in projects::all(&application_store).await.unwrap() {
            assert_eq!(
                project.firm_id,
                store::firms::firm_id_for_brand_key(&application_store, &project.brand)
                    .await
                    .unwrap(),
                "every sample matter belongs to the Firm that wears its brand"
            );
        }

        for (email, should_belong) in [
            ("admin@neonlaw.com", true),
            ("lawyer@neonlaw.com", true),
            ("clerk@neonlaw.com", true),
            ("owner@neonlaw.com", false),
            ("client@neonlaw.com", false),
        ] {
            let person = persons::find_by_email_ci(&application_store, email)
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("{email} is a fixture identity"));
            let membership =
                store::firms::membership_for_person(&application_store, person.id, firm.id)
                    .await
                    .unwrap();
            assert_eq!(membership.is_some(), should_belong, "{email} membership");
        }
    })
    .await;
}

/// A respelled firm name renames the anchor a deployment already holds —
/// same row, Firm, and Brands — rather than seeding a second anchor beside it.
#[tokio::test]
async fn a_respelled_firm_name_renames_the_existing_anchor_in_place() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;
        let seed = || {
            store::seed::seed_environment_with(
                &application_store,
                &storage,
                DeploymentEnvironment::Production,
                store::seed::BrandSeed::Neon,
            )
        };
        seed().await.unwrap();
        let (former, current) = store::seed::RENAMED_FIRM_ENTITIES[0];
        assert_eq!(current, store::seed::FIRM_ENTITY_NAME);
        let current_key = current.to_lowercase();
        let anchor = store::entities::firm_anchor_holder(&application_store, &current_key)
            .await
            .unwrap()
            .expect("the seed anchors the firm");
        let firm = store::firms::find_by_entity_id(&application_store, anchor)
            .await
            .unwrap()
            .expect("the anchor wears its Firm");

        // Put the database back in the shape a deployment seeded under the
        // former spelling holds.
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        sqlx::query("UPDATE entity SET name = $2, firm_anchor_key = $3 WHERE id = $1")
            .bind(anchor)
            .bind(former)
            .bind(former.to_lowercase())
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE firm SET name = $2 WHERE id = $1")
            .bind(firm.id)
            .bind(former)
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE brand SET legal_entity = $2 WHERE firm_id = $1")
            .bind(firm.id)
            .bind(former)
            .execute(pg.pool())
            .await
            .unwrap();

        for _ in 0..2 {
            seed().await.unwrap();
            let named: Vec<(uuid::Uuid, String, Option<String>)> = sqlx::query_as(
                "SELECT id, name, firm_anchor_key FROM entity WHERE name = $1 OR name = $2",
            )
            .bind(former)
            .bind(current)
            .fetch_all(pg.pool())
            .await
            .unwrap();
            assert_eq!(
                named,
                [(anchor, current.to_string(), Some(current_key.clone()))],
                "one anchor row, renamed in place"
            );
            let renamed = store::firms::find_by_entity_id(&application_store, anchor)
                .await
                .unwrap()
                .expect("the renamed anchor keeps its Firm");
            assert_eq!((renamed.id, renamed.name.as_str()), (firm.id, current));
            let firms = store::firms::all(&application_store).await.unwrap();
            assert_eq!(firms.len(), 2);
            assert!(firms
                .iter()
                .any(|firm| firm.name == "Neon Law" && firm.status == "suspended"));
            let legal_entities: Vec<Option<String>> =
                sqlx::query_scalar("SELECT legal_entity FROM brand WHERE firm_id = $1")
                    .bind(firm.id)
                    .fetch_all(pg.pool())
                    .await
                    .unwrap();
            assert!(!legal_entities.is_empty());
            assert!(
                legal_entities
                    .iter()
                    .all(|name| name.as_deref() == Some(current)),
                "{legal_entities:?}"
            );
        }
    })
    .await;
}

/// The brand binary's entry point applies the production seed, and the sample
/// portfolio is a separate layer on top of it.
#[tokio::test]
async fn the_startup_seed_holds_no_sample_matter_until_the_portfolio_layer_runs() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;
        store::seed::seed_environment(
            &application_store,
            &storage,
            DeploymentEnvironment::Production,
            store::seed::BrandSeed::Neon,
        )
        .await
        .unwrap();
        assert!(projects::all(&application_store).await.unwrap().is_empty());

        let report = store::seed::seed_sample_portfolio(&application_store, &storage)
            .await
            .unwrap();
        let seeded = projects::all(&application_store).await.unwrap();
        for code in store::seed::sample_matter_codes() {
            assert!(seeded.iter().any(|project| project.code == code), "{code}");
        }
        assert_eq!(report.projects_inserted, seeded.len());
    })
    .await;
}

/// A sample participation that drifted in a persisted database is restored on the next boot.
#[tokio::test]
async fn a_drifted_sample_participation_is_restored_on_the_next_boot() {
    store::test_support::with_postgres(async {
        let application_store = store::application_store::ApplicationStore::uninitialized();
        let storage = storage().await;
        let seed = || {
            store::seed::seed_environment_with(
                &application_store,
                &storage,
                DeploymentEnvironment::Dev,
                store::seed::BrandSeed::Neon,
            )
        };
        seed().await.unwrap();
        let clerk = persons::find_by_email_ci(&application_store, "clerk@neonlaw.com")
            .await
            .unwrap()
            .unwrap();
        let matter =
            projects::find_by_code(&application_store, store::seed::SAMPLE_LITIGATION_CODE)
                .await
                .unwrap()
                .unwrap();
        let seeded = projects::participation_for_person(&application_store, clerk.id, matter.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(seeded.participation, "clerk");
        projects::update_participation(&application_store, seeded.id, clerk.id, "lawyer")
            .await
            .unwrap();

        let report = seed().await.unwrap();
        let restored = projects::participation_for_person(&application_store, clerk.id, matter.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (restored.id, restored.participation.as_str()),
            (seeded.id, "clerk")
        );
        assert_eq!(report.person_project_roles_inserted, 0);
    })
    .await;
}
