use super::*;

async fn postgres_fixture() -> (crate::postgres::PostgresDb, ApplicationStore, Uuid, Uuid) {
    use crate::postgres::fixtures::{activate_application, firm_for_notation, workflow_fixture};
    use crate::postgres::fixtures::{connect, fresh_schema};

    let (options, database) = fresh_schema().await;
    let pg = connect(&options, &database).await;
    activate_application(&pg).await;
    let (person, notation, _) = workflow_fixture(&pg).await;
    let (firm, project) = firm_for_notation(&pg, notation).await;
    crate::test_support::seed_project_brand(&pg, firm, "neon").await;
    sqlx::query("UPDATE person SET name = 'A. Client', title = 'Founder', profile_image_url = '/images/testimonial.webp' WHERE id = $1")
        .bind(person)
        .execute(pg.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE project SET name = 'Published matter', brand = 'neon' WHERE id = $1")
        .bind(project)
        .execute(pg.pool())
        .await
        .unwrap();
    (
        pg,
        crate::application_store::ApplicationStore::uninitialized(),
        person,
        project,
    )
}

async fn with_postgres<T>(
    pg: crate::postgres::PostgresDb,
    future: impl std::future::Future<Output = T>,
) -> T {
    crate::postgres::PostgresDb::with_test_db(
        pg.clone(),
        crate::postgres::tenancy::with_test_authority(
            pg.clone(),
            true,
            crate::postgres::matter::with_test_db(pg, future),
        ),
    )
    .await
}

#[tokio::test]
async fn published_reads_require_consent_and_publication() {
    let (pg, application_store, person, project) = postgres_fixture().await;
    with_postgres(pg.clone(), async {
        for (quote, published_at, display_order) in [
            ("Published quote.", Some("2026-06-24T00:00:00Z".into()), 1),
            ("Draft quote.", None, 0),
        ] {
            find_or_create(
                &application_store,
                &NewTestimonial {
                    project_id: project,
                    person_id: person,
                    quote,
                    attribution_label: None,
                    consented_at: Some("2026-06-23T00:00:00Z".into()),
                    published_at,
                    display_order,
                },
            )
            .await
            .unwrap();
        }
        let rows = published_for_home(&application_store, 10).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].quote, "Published quote.");
        assert_eq!(
            published_for_brand(&application_store, "neon", Some(10))
                .await
                .unwrap(),
            rows
        );
        assert!(
            published_for_brand(&application_store, "delete-your-data", Some(10))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            published_for_brand(&application_store, "neon", None)
                .await
                .unwrap(),
            rows
        );
        let public = format!("{:?}", rows[0]);
        assert!(
            !public.contains("Published matter"),
            "public testimonial data must not carry its matter title"
        );
        assert!(
            !public.contains("A. Client"),
            "public projection must not carry the stored Person name: {public}"
        );
        assert!(
            !public.contains("Founder"),
            "public projection must not fall back to the stored Person title: {public}"
        );
        assert!(
            !public.contains("/images/testimonial.webp"),
            "public projection must not carry a profile image: {public}"
        );
        assert!(rows[0].attribution_label.is_none());
    })
    .await;
    pg.pool().close().await;
}

#[tokio::test]
async fn public_projection_uses_chosen_attribution_and_omits_blank_identity() {
    let (pg, application_store, person, project) = postgres_fixture().await;
    sqlx::query("UPDATE person SET name = 'Stored Identity', title = 'Stored Title', profile_image_url = '/images/stored-identity.webp' WHERE id = $1")
        .bind(person)
        .execute(pg.pool())
        .await
        .unwrap();
    with_postgres(pg.clone(), async {
        find_or_create(
            &application_store,
            &NewTestimonial {
                project_id: project,
                person_id: person,
                quote: "Use the label I chose.",
                attribution_label: Some("Chosen Label".into()),
                consented_at: Some("2026-06-23T00:00:00Z".into()),
                published_at: Some("2026-06-24T00:00:00Z".into()),
                display_order: 1,
            },
        )
        .await
        .unwrap();
        find_or_create(
            &application_store,
            &NewTestimonial {
                project_id: project,
                person_id: person,
                quote: "Publish the quote without a name.",
                attribution_label: None,
                consented_at: Some("2026-06-23T00:00:00Z".into()),
                published_at: Some("2026-06-25T00:00:00Z".into()),
                display_order: 2,
            },
        )
        .await
        .unwrap();
        let rows = published_for_home(&application_store, 10).await.unwrap();
        assert_eq!(rows.len(), 2);
        let chosen = rows
            .iter()
            .find(|row| row.quote == "Use the label I chose.")
            .expect("chosen attribution row");
        assert_eq!(chosen.attribution_label.as_deref(), Some("Chosen Label"));
        let blank = rows
            .iter()
            .find(|row| row.quote == "Publish the quote without a name.")
            .expect("blank attribution row");
        assert!(blank.attribution_label.is_none());
        let public = format!("{rows:?}");
        for leaked in [
            "Stored Identity",
            "Stored Title",
            "/images/stored-identity.webp",
        ] {
            assert!(
                !public.contains(leaked),
                "public projection leaked `{leaked}`: {public}"
            );
        }
    })
    .await;
    pg.pool().close().await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // walk the same testimonial through consent and both publication commands
async fn testimonial_publication_requires_admin_participation_and_current_consent() {
    use crate::persons::{NewPerson, Role};
    use crate::test_support::{ensure_person, seed_project_on_firm, with_required_postgres};

    with_required_postgres(async {
        let db = ApplicationStore::uninitialized();
        let project = seed_project_on_firm(&db, None, "Sample endorsement matter").await;
        let mut people = Vec::new();
        for (email, role) in [
            ("endorsement-client@example.test", Role::Client),
            ("endorsement-lawyer@example.test", Role::Lawyer),
            ("endorsement-clerk@example.test", Role::Clerk),
            ("endorsement-admin@example.test", Role::Admin),
            ("endorsement-owner@example.test", Role::Owner),
            ("endorsement-outsider@example.test", Role::Admin),
        ] {
            let person = ensure_person(&db, &NewPerson::with_role("Synthetic participant", email, role)).await;
            if email != "endorsement-outsider@example.test" {
                projects::add_participation(&db, project.id, person.id, role.as_str()).await.unwrap();
            }
            people.push(person.id);
        }
        let [client, lawyer, clerk, admin, owner, outsider] =
            [people[0], people[1], people[2], people[3], people[4], people[5]];
        projects::designate_dri(&db, project.id, client, projects::DriSide::Client).await.unwrap();
        let project_id = project.id;
        let save = |quote, request_public| {
            let db = &db;
            async move {
                save_for_client_dri(db, client, project_id, &TestimonialSubmission {
                    quote, attribution_label: Some("Sample attribution".into()), request_public,
                }).await
            }
        };
        let initial = save("A sample endorsement.", false).await.unwrap();
        for (actor, role) in [(admin, Role::Admin), (owner, Role::Owner)] {
            assert!(matches!(publish(&db, Some(actor), role, initial.id).await, Err(TestimonialError::NotConsented)));
        }
        let current = save("A sample endorsement.", true).await.unwrap();
        for (actor, role) in [
            (Some(client), Role::Client), (Some(lawyer), Role::Lawyer), (Some(clerk), Role::Clerk),
            (Some(outsider), Role::Admin), (None, Role::Owner),
        ] {
            assert!(matches!(publish(&db, actor, role, current.id).await, Err(TestimonialError::NotAuthorized)));
            assert!(matches!(unpublish(&db, actor, role, current.id).await, Err(TestimonialError::NotAuthorized)));
        }
        assert!(publish(&db, Some(admin), Role::Admin, current.id).await.unwrap().published_at.is_some());
        let hidden = unpublish(&db, Some(owner), Role::Owner, current.id).await.unwrap();
        assert_eq!(hidden.consented_at, current.consented_at);
        assert!(hidden.published_at.is_none());
        assert!(publish(&db, Some(owner), Role::Owner, current.id).await.unwrap().published_at.is_some());
        let revised = save("A revised sample endorsement.", true).await.unwrap();
        assert!(revised.published_at.is_none());
        assert_eq!(revised.id, current.id);

        let pg = crate::postgres::PostgresDb::application().await.unwrap();
        let revise_during_approval = format!(
            "UPDATE testimonial SET quote = 'Concurrent sample edit.', consented_at = clock_timestamp(), published_at = NULL WHERE id='{}'",
            revised.id,
        );
        let refused = crate::faulty_postgres::refused_after_interleaving(
            &pg, "UPDATE testimonial AS t", &revise_during_approval,
            &mut |db, _| Box::pin(async move {
                matches!(publish(&db, Some(admin), Role::Admin, revised.id).await, Err(TestimonialError::NotConsented))
            }),
        ).await;
        assert!(refused);
        let edited = for_person_project(&db, client, project.id).await.unwrap().unwrap();
        assert!(edited.published_at.is_none());
        let approved = publish(&db, Some(admin), Role::Admin, edited.id).await.unwrap();
        assert_eq!(approved.quote, "Concurrent sample edit.");
        assert!(approved.published_at.is_some());
    }).await;
}
