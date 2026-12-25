use super::*;

#[tokio::test]
async fn configured_authority_fails_closed_when_postgres_is_unavailable() {
    const CASE: &str = "NAVIGATOR_POSTGRES_PEOPLE_UNAVAILABLE_TEST_CASE";
    if std::env::var(CASE).as_deref() != Ok("child") {
        let mut child =
            std::process::Command::new(std::env::current_exe().expect("test executable"));
        child
            .args([
                "--exact",
                "postgres::people::tests::configured_authority_fails_closed_when_postgres_is_unavailable",
                "--nocapture",
            ])
            .env(CASE, "child")
            .env("NAVIGATOR_POSTGRES_HOST", "127.0.0.1")
            .env("NAVIGATOR_POSTGRES_PORT", "1")
            .env("NAVIGATOR_POSTGRES_USER", "postgres")
            .env("NAVIGATOR_POSTGRES_PASSWORD", "synthetic")
            .env("NAVIGATOR_POSTGRES_DATABASE", "smoke")
            .env("NAVIGATOR_POSTGRES_SSLMODE", "disable");
        let output = child
            .output()
            .expect("launch isolated unavailable-PostgreSQL test");
        assert!(
            output.status.success(),
            "isolated fail-closed test failed:\n{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    // Applying the schema reads the Firm anchor, which this configuration
    // refuses too; the accessors below are refused before any query.
    let application_store = crate::application_store::ApplicationStore::uninitialized();
    assert!(matches!(
        crate::persons::find_by_id(&application_store, Uuid::nil()).await,
        Err(PersonError::Postgres(_))
    ));
    assert!(matches!(
        crate::addresses::list_all(&application_store).await,
        Err(crate::addresses::AddressError::Authority(
            crate::postgres::identity::AuthorityError::Unavailable(_)
        ))
    ));
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario drives every PostgreSQL People helper and its guard rails"
)]
async fn postgres_people_helpers_read_filter_write_and_guard_columns() {
    let (options, database) = crate::postgres::fixtures::fresh_schema().await;
    let pg = crate::postgres::fixtures::connect(&options, &database).await;
    crate::postgres::fixtures::activate_application(&pg).await;
    Box::pin(PostgresDb::with_test_db(pg.clone(), async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();

        let owner = super::create(
            &pg,
            &application_store,
            &NewPerson::new(
                "Helper Owner",
                format!("helper-owner-{}@example.test", Uuid::now_v7()),
            ),
        )
        .await
        .unwrap();
        let lawyer = super::create(
            &pg,
            &application_store,
            &NewPerson::new(
                "Helper Lawyer",
                format!("helper-lawyer-{}@example.test", Uuid::now_v7()),
            ),
        )
        .await
        .unwrap();
        let client = super::create(
            &pg,
            &application_store,
            &NewPerson::new(
                "Helper Client",
                format!("helper-client-{}@example.test", Uuid::now_v7()),
            ),
        )
        .await
        .unwrap();
        assert_eq!(client.role, Role::Client);
        super::set_role(&pg, &application_store, owner.id, Role::Owner)
            .await
            .unwrap()
            .unwrap();
        super::set_role(&pg, &application_store, lawyer.id, Role::Lawyer)
            .await
            .unwrap()
            .unwrap();
        // The client keeps the default role; give the owner and lawyer phones.
        super::set_text(
            &pg,
            &application_store,
            owner.id,
            "phone",
            Some("+15555550001"),
        )
        .await
        .unwrap()
        .unwrap();
        super::set_text(
            &pg,
            &application_store,
            lawyer.id,
            "phone",
            Some("+15555550002"),
        )
        .await
        .unwrap()
        .unwrap();

        // Reads: case-insensitive email, subject lookup, id batch, phone filter,
        // and role filter all agree with what was written.
        let mixed_case = owner.email.to_uppercase();
        assert_eq!(
            super::by_email(&pg, &mixed_case).await.unwrap().unwrap().id,
            owner.id
        );
        assert!(super::by_email(&pg, "missing-helper@example.test")
            .await
            .unwrap()
            .is_none());
        super::link_subject(
            &pg,
            &application_store,
            owner.id,
            "oidc_subject",
            "helper-owner-subject",
            false,
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            super::by_subject(&pg, "oidc_subject", "helper-owner-subject", false)
                .await
                .unwrap()
                .unwrap()
                .id,
            owner.id
        );
        let many = super::many_by_ids(&pg, &[owner.id, lawyer.id, Uuid::new_v4()])
            .await
            .unwrap();
        assert_eq!(many.len(), 2);
        let with_phone = super::all_with_phone(&pg).await.unwrap();
        assert_eq!(with_phone.len(), 2);
        assert_eq!(super::by_role(&pg, Role::Owner).await.unwrap().len(), 1);
        assert_eq!(super::by_role(&pg, Role::Client).await.unwrap().len(), 1);

        // The whole directory reads in name order; filtered pages are
        // `directory_page`'s, covered below.
        let directory = super::directory(&pg, false).await.unwrap();
        assert_eq!(directory.len(), 3);
        assert!(directory
            .windows(2)
            .all(|pair| pair[0].name <= pair[1].name));
        let limited = super::search(&pg, Some("helper"), None, 2).await.unwrap();
        assert_eq!(limited.len(), 2);

        // The default DRI prefers the highest authority tier, tie-broken by id.
        assert_eq!(super::default_firm_dri(&pg).await.unwrap(), Some(owner.id));

        // Admission requires a persisted identity.
        assert_eq!(
            super::mailbox_holder(&pg, &owner.email).await.unwrap(),
            Some(owner.id)
        );
        assert!(!super::is_admitted(&pg, Uuid::new_v4()).await.unwrap());

        // A deactivated person (former employee) cannot sign in, every session they hold ends, and the person pickers
        // leave them out; reactivating restores all of it.
        assert!(super::is_admitted(&pg, lawyer.id).await.unwrap());
        sqlx::query("UPDATE person SET deactivated_at=now(), deactivated_by=$2 WHERE id=$1")
            .bind(lawyer.id)
            .bind(owner.id)
            .execute(&pg.0)
            .await
            .unwrap();
        assert!(
            !super::is_admitted(&pg, lawyer.id).await.unwrap(),
            "no sign-in"
        );
        let revoked: Option<chrono::DateTime<chrono::Utc>> =
            sqlx::query_scalar("SELECT sessions_revoked_at FROM person WHERE id=$1")
                .bind(lawyer.id)
                .fetch_one(&pg.0)
                .await
                .unwrap();
        assert!(revoked.is_some(), "their sessions end");
        assert_eq!(
            super::directory(&pg, false).await.unwrap().len(),
            2,
            "pickers leave them out"
        );
        assert_eq!(
            super::directory(&pg, true).await.unwrap().len(),
            3,
            "exports keep them"
        );
        sqlx::query("UPDATE person SET deactivated_at=NULL, deactivated_by=NULL WHERE id=$1")
            .bind(lawyer.id)
            .execute(&pg.0)
            .await
            .unwrap();
        assert!(
            super::is_admitted(&pg, lawyer.id).await.unwrap(),
            "reactivated"
        );
        assert_eq!(super::directory(&pg, false).await.unwrap().len(), 3);

        // Guard rails: unsupported columns and subjects are refused, not written.
        assert!(
            super::set_text(&pg, &application_store, owner.id, "name", Some("Nope"))
                .await
                .is_err()
        );
        assert!(
            super::set_flag(&pg, &application_store, owner.id, "bogus_flag", true)
                .await
                .is_err()
        );
        assert!(super::link_subject(
            &pg,
            &application_store,
            owner.id,
            "bogus_subject",
            "x",
            false
        )
        .await
        .is_err());

        // Flag, contact, and edit writes move the authoritative row and project.
        let flagged = super::set_flag(&pg, &application_store, owner.id, "email_confirmed", true)
            .await
            .unwrap()
            .unwrap();
        assert!(flagged.email_confirmed);
        assert!(
            super::by_id(&pg, owner.id)
                .await
                .unwrap()
                .unwrap()
                .email_confirmed
        );
        assert!(
            crate::persons::find_by_id(&application_store, owner.id)
                .await
                .unwrap()
                .unwrap()
                .email_confirmed
        );
        let contacted = super::update_contact(
            &pg,
            &application_store,
            lawyer.id,
            &crate::persons::ContactUpdate {
                name: "Helper Lawyer Renamed".into(),
                title: Some("Senior Partner".into()),
                phone: Some("+15555550003".into()),
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(contacted.name, "Helper Lawyer Renamed");
        assert_eq!(contacted.title.as_deref(), Some("Senior Partner"));
        let edited = super::edit(
            &pg,
            &application_store,
            lawyer.id,
            &PersonEdit {
                given_name: Some(Some("Helper".into())),
                family_name: Some(Some("Lawyer".into())),
                linkedin_url: Some(Some("https://www.linkedin.com/in/helper-lawyer".into())),
                ..PersonEdit::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(edited.given_name.as_deref(), Some("Helper"));
        assert_eq!(edited.family_name.as_deref(), Some("Lawyer"));

        // The adopt-legacy subject link migrates an OIDC subject to a provider
        // column and clears the legacy claim in the same statement.
        let adopted = super::link_subject(
            &pg,
            &application_store,
            owner.id,
            "microsoft_subject",
            "helper-owner-subject",
            true,
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            adopted.microsoft_subject.as_deref(),
            Some("helper-owner-subject")
        );
        assert_eq!(adopted.oidc_subject, None);

        // find_or_create is a no-op on an existing email and creates otherwise.
        let found = super::find_or_create(
            &pg,
            &application_store,
            &NewPerson::new("Helper Owner Again", &owner.email),
        )
        .await
        .unwrap();
        assert_eq!(found.id, owner.id);
        let created_again = super::find_or_create(
            &pg,
            &application_store,
            &NewPerson::new(
                "Helper Second",
                format!("helper-second-{}@example.test", Uuid::now_v7()),
            ),
        )
        .await
        .unwrap();
        assert_ne!(created_again.id, owner.id);

        // Delete removes the row and its mailbox claim; the projection runs.
        super::delete(&pg, &application_store, created_again.id)
            .await
            .unwrap();
        assert!(super::by_id(&pg, created_again.id).await.unwrap().is_none());
        assert_eq!(
            super::mailbox_holder(&pg, &created_again.email)
                .await
                .unwrap(),
            None
        );
        pg.0.close().await;
    }))
    .await;
}

#[tokio::test]
async fn directory_views_join_firm_names_and_scope_to_visible_people() {
    let (options, database) = crate::postgres::fixtures::fresh_schema().await;
    let pg = crate::postgres::fixtures::connect(&options, &database).await;
    crate::postgres::fixtures::activate_application(&pg).await;
    PostgresDb::with_test_db(pg.clone(), async {
    let application_store = crate::application_store::ApplicationStore::uninitialized();
    let person = |name: &str| NewPerson::new(name, format!("{}@example.test", Uuid::now_v7()));
    let member = super::create(&pg, &application_store, &person("Directory Member"))
        .await
        .unwrap();
    let participant = super::create(&pg, &application_store, &person("Directory Participant"))
        .await
        .unwrap();
    let stranger = super::create(&pg, &application_store, &person("Directory Stranger"))
        .await
        .unwrap();

    let (jurisdiction, entity_type, entity) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (first, second, project) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::raw_sql(AssertSqlSafe(format!(
        "INSERT INTO jurisdiction (id,name,code) VALUES ('{jurisdiction}','Synthetic Jurisdiction','TST');
         INSERT INTO entity_type (id,name) VALUES ('{entity_type}','Synthetic Entity');
         INSERT INTO entity (id,name,entity_type_id,jurisdiction_id) VALUES ('{entity}','Synthetic Entity','{entity_type}','{jurisdiction}');
         INSERT INTO firm (id,name,slug,status) VALUES ('{first}','First Firm','first-firm','active'), ('{second}','Second Firm','second-firm','active');
         INSERT INTO person_firm_role (person_id,firm_id,membership,inserted_at) VALUES
             ('{}','{second}','lawyer',now() - interval '1 day'), ('{}','{first}','lawyer',now());
         INSERT INTO project (id,code,name,status,entity_id,firm_id) VALUES ('{project}','synthetic-matter','Synthetic Matter','open','{entity}','{first}');
         INSERT INTO person_project_role (person_id,project_id,participation) VALUES ('{}','{project}','client');",
        member.id, member.id, participant.id
    )))
    .execute(&pg.0)
    .await
    .unwrap();

    let params = |query: &str| {
        crate::listing::ListParams::parse(query, &crate::firms::PEOPLE_DIRECTORY).unwrap()
    };
    let ids = |page: &crate::listing::Page<(Person, Vec<String>)>| -> Vec<Uuid> {
        page.items.iter().map(|(p, _)| p.id).collect()
    };

    // Everyone, name order, each with Firm names in membership order.
    let everyone = super::directory_page(&pg, &params(""), None).await.unwrap();
    assert_eq!(ids(&everyone), vec![member.id, participant.id, stranger.id]);
    assert_eq!(everyone.items[0].1, vec!["Second Firm", "First Firm"]);
    assert!(everyone.items[1].1.is_empty());
    assert!(everyone.next.is_none() && everyone.prev.is_none());

    // An Admin of the first Firm sees its member and its matter's participant.
    let scoped = super::directory_page(&pg, &params("sort=-name"), Some(&[first]))
        .await
        .unwrap();
    assert_eq!(ids(&scoped), vec![participant.id, member.id]);
    assert_eq!(scoped.items[1].1, vec!["First Firm"]);

    let numbered = super::directory_page(
        &pg, &params("filter[name]=Directory&sort=-name&page[size]=1&page[offset]=1"), Some(&[first])
    ).await.unwrap();
    assert_eq!(numbered.total, Some(2));
    assert_eq!(ids(&numbered), vec![member.id]);
    assert_eq!(numbered.items[0].1, vec!["First Firm"]);

    // Filters still apply, match literally, and no Firm admits nobody.
    let filtered = super::directory_page(&pg, &params("filter[name]=PARTICIPANT"), Some(&[first]))
        .await
        .unwrap();
    assert_eq!(ids(&filtered), vec![participant.id]);
    let literal = super::directory_page(&pg, &params("filter[name]=Directory%25"), None)
        .await
        .unwrap();
    assert!(literal.items.is_empty());
    assert!(super::directory_page(&pg, &params(""), Some(&[]))
        .await
        .unwrap()
        .items
        .is_empty());
    pg.0.close().await;
    }).await;
}

/// `page[offset]` counts the directory and returns that slice. A request past
/// the end lands on the last page.
#[tokio::test]
async fn directory_offset_pages_report_the_total_and_the_slice() {
    let (options, database) = crate::postgres::fixtures::fresh_schema().await;
    let pg = crate::postgres::fixtures::connect(&options, &database).await;
    crate::postgres::fixtures::activate_application(&pg).await;
    PostgresDb::with_test_db(pg.clone(), async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        for name in [
            "Row 1", "Row 2", "Row 2", "Row 2", "Row 3", "Row 4", "Row 5",
        ] {
            let input = NewPerson::new(name, format!("{}@example.test", Uuid::now_v7()));
            super::create(&pg, &application_store, &input)
                .await
                .unwrap();
        }
        let parse = |query: &str| {
            crate::listing::ListParams::parse(query, &crate::firms::PEOPLE_DIRECTORY).unwrap()
        };
        let ids = |page: &crate::listing::Page<(Person, Vec<String>)>| {
            page.items
                .iter()
                .map(|(person, _)| person.id)
                .collect::<Vec<_>>()
        };
        let all =
            super::directory_page(&pg, &parse("sort=name&page[size]=10&page[offset]=0"), None)
                .await
                .unwrap();
        assert_eq!(all.total, Some(7));
        assert_eq!(all.items.len(), 7);
        let middle =
            super::directory_page(&pg, &parse("sort=name&page[size]=3&page[offset]=3"), None)
                .await
                .unwrap();
        assert_eq!(middle.total, Some(7));
        assert!(middle.next.is_none() && middle.prev.is_none());
        assert_eq!(ids(&middle), ids(&all)[3..6]);
        let past =
            super::directory_page(&pg, &parse("sort=name&page[size]=3&page[offset]=100"), None)
                .await
                .unwrap();
        assert_eq!(past.total, Some(7));
        assert_eq!(ids(&past), ids(&all)[6..]);
        pg.0.close().await;
    })
    .await;
}

/// Keyset pages walk the whole directory forward and back without a gap or a
/// repeat — through tied names, under each sort direction.
#[tokio::test]
async fn directory_pages_walk_every_row_once_in_both_directions() {
    let (options, database) = crate::postgres::fixtures::fresh_schema().await;
    let pg = crate::postgres::fixtures::connect(&options, &database).await;
    crate::postgres::fixtures::activate_application(&pg).await;
    PostgresDb::with_test_db(pg.clone(), async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        let mut created = Vec::new();
        for name in [
            "Row 1", "Row 2", "Row 2", "Row 2", "Row 3", "Row 4", "Row 5",
        ] {
            let input = NewPerson::new(name, format!("{}@example.test", Uuid::now_v7()));
            created.push(
                super::create(&pg, &application_store, &input)
                    .await
                    .unwrap(),
            );
        }
        for sort in ["name", "-name", "email", "name,-email"] {
            let parse = |query: String| {
                crate::listing::ListParams::parse(&query, &crate::firms::PEOPLE_DIRECTORY).unwrap()
            };
            let mut forward = Vec::new();
            let mut pages = Vec::new();
            let mut query = format!("sort={sort}&page[size]=3");
            loop {
                let page = super::directory_page(&pg, &parse(query.clone()), None)
                    .await
                    .unwrap();
                forward.extend(page.items.iter().map(|(p, _)| p.id));
                pages.push(page.items.len());
                let Some(next) = page.next.clone() else { break };
                query = format!("sort={sort}&page[size]=3&page[after]={next}");
            }
            assert_eq!(pages, vec![3, 3, 1], "{sort}");
            let mut unique = forward.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(
                unique.len(),
                created.len(),
                "{sort}: no row twice, none missed"
            );

            // Walking back from the last page retraces the same rows.
            let last = super::directory_page(&pg, &parse(query.clone()), None)
                .await
                .unwrap();
            let prev = last.prev.expect("the last page links back");
            let back = super::directory_page(
                &pg,
                &parse(format!("sort={sort}&page[size]=3&page[before]={prev}")),
                None,
            )
            .await
            .unwrap();
            let back_ids: Vec<_> = back.items.iter().map(|(p, _)| p.id).collect();
            assert_eq!(back_ids, forward[3..6].to_vec(), "{sort}");
            assert!(back.next.is_some() && back.prev.is_some(), "{sort}");
        }
        pg.0.close().await;
    })
    .await;
}

#[tokio::test]
async fn email_is_citext_matching_any_case_and_keeping_the_entered_casing() {
    let (options, database) = crate::postgres::fixtures::fresh_schema().await;
    let pg = crate::postgres::fixtures::connect(&options, &database).await;
    crate::postgres::fixtures::activate_application(&pg).await;
    PostgresDb::with_test_db(pg.clone(), async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        let entered = format!("Cased.Person-{}@Example.test", Uuid::now_v7());
        let person = super::create(
            &pg,
            &application_store,
            &NewPerson::new("Cased Person", &entered),
        )
        .await
        .unwrap();
        assert_eq!(person.email, entered);

        // A lookup in any case finds the row and returns the casing entered.
        let found = super::by_email(&pg, &entered.to_lowercase())
            .await
            .unwrap()
            .expect("a differently-cased lookup finds the Person");
        assert_eq!(
            (found.id, found.email.as_str()),
            (person.id, entered.as_str())
        );
        let query = format!("filter[email]={}", entered.to_uppercase());
        let params =
            crate::listing::ListParams::parse(&query, &crate::firms::PEOPLE_DIRECTORY).unwrap();
        let filtered = super::directory_page(&pg, &params, None).await.unwrap();
        assert_eq!(filtered.items.len(), 1);

        // A case variant is the same mailbox: the unique index refuses it.
        assert!(matches!(
            super::create(
                &pg,
                &application_store,
                &NewPerson::new("Variant", entered.to_uppercase())
            )
            .await,
            Err(PersonError::EmailTaken)
        ));

        // A change only in letter case is written, and the mailbox stays put.
        let recased = entered.to_lowercase();
        let edited = super::edit(
            &pg,
            &application_store,
            person.id,
            &PersonEdit {
                email: Some(recased.clone()),
                ..PersonEdit::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(edited.email, recased);
        assert_eq!(
            super::mailbox_holder(&pg, &entered).await.unwrap(),
            Some(person.id)
        );
        pg.0.close().await;
    })
    .await;
}

#[tokio::test]
async fn editing_the_email_to_a_secondary_promotes_it_and_keeps_the_old_primary() {
    let (options, database) = crate::postgres::fixtures::fresh_schema().await;
    let pg = crate::postgres::fixtures::connect(&options, &database).await;
    crate::postgres::fixtures::activate_application(&pg).await;
    PostgresDb::with_test_db(pg.clone(), async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        let person = super::create(
            &pg,
            &application_store,
            &NewPerson::new("Moving Lawyer", "lawyer@old-firm.example.test"),
        )
        .await
        .unwrap();
        super::add_alias(
            &pg,
            &application_store,
            person.id,
            "lawyer@new-firm.example.test",
        )
        .await
        .unwrap();

        let edited = super::edit(
            &pg,
            &application_store,
            person.id,
            &PersonEdit {
                email: Some(" Lawyer@New-Firm.example.test ".into()),
                ..PersonEdit::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(edited.email, "Lawyer@New-Firm.example.test");
        assert_eq!(
            super::aliases(&pg, person.id).await.unwrap(),
            vec!["lawyer@old-firm.example.test".to_string()]
        );
        for address in [
            "lawyer@old-firm.example.test",
            "lawyer@new-firm.example.test",
        ] {
            assert_eq!(
                super::mailbox_holder(&pg, address).await.unwrap(),
                Some(person.id)
            );
        }
        pg.0.close().await;
    })
    .await;
}

#[tokio::test]
async fn firm_scoped_lookups_and_creates_see_only_firm_members() {
    let (options, database) = crate::postgres::fixtures::fresh_schema().await;
    let pg = crate::postgres::fixtures::connect(&options, &database).await;
    crate::postgres::fixtures::activate_application(&pg).await;
    PostgresDb::with_test_db(pg.clone(), async {
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        let person = |name: &str| NewPerson::new(name, format!("{}@example.test", Uuid::now_v7()));
        let member = super::create(&pg, &application_store, &person("Scoped Member"))
            .await
            .unwrap();
        let firm = Uuid::new_v4();
        sqlx::query("INSERT INTO firm (id,name,slug,status) VALUES ($1,'Scoped Firm','scoped-firm','active')")
            .bind(firm)
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO person_firm_role (person_id,firm_id,membership) VALUES ($1,$2,'clerk')")
            .bind(member.id)
            .bind(firm)
            .execute(pg.pool())
            .await
            .unwrap();

        let clients = super::by_role_and_firm(&pg, Role::Client, firm).await.unwrap();
        assert_eq!(clients.iter().map(|row| row.id).collect::<Vec<_>>(), [member.id]);
        assert!(super::by_role_and_firm(&pg, Role::Owner, firm)
            .await
            .unwrap()
            .is_empty());
        assert!(super::directory_by_id(&pg, member.id, None)
            .await
            .unwrap()
            .is_some());
        assert!(super::directory_by_id(&pg, member.id, Some(&[Uuid::new_v4()]))
            .await
            .unwrap()
            .is_none());

        let existing = super::find_or_create(&pg, &application_store, &NewPerson::new(
            "Another Name",
            member.email.to_uppercase(),
        ))
        .await
        .unwrap();
        assert_eq!(existing.id, member.id);
        assert!(matches!(
            super::create(&pg, &application_store, &NewPerson::new("Twin", member.email.clone())).await,
            Err(PersonError::EmailTaken)
        ));
        assert!(matches!(
            super::create_with_origin(&pg, &person("Unvouched Client"), Some((firm, member.id))).await,
            Err(PersonError::WriteReturnedNothing)
        ));
        let (origin, admin) =
            crate::test_support::seed_firm_with_new_brand(&application_store, "sample-origin").await;
        let vouched =
            super::create_with_origin(&pg, &person("Vouched Client"), Some((origin, admin)))
                .await
                .unwrap();
        let recorded: Option<Uuid> =
            sqlx::query_scalar("SELECT originating_firm_id FROM person WHERE id=$1")
                .bind(vouched.id)
                .fetch_one(pg.pool())
                .await
                .unwrap();
        assert_eq!(recorded, Some(origin));
    })
    .await;
}

#[tokio::test]
async fn a_sign_in_subject_already_held_is_refused_by_provider() {
    crate::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let application_store = crate::application_store::ApplicationStore::uninitialized();
        let holder = |subject: &str| {
            let mut input =
                NewPerson::new("Subject Holder", format!("{}@example.test", Uuid::now_v7()));
            input.oidc_subject = Some(format!("oidc-{subject}"));
            input.microsoft_subject = Some(format!("microsoft-{subject}"));
            input.apple_subject = Some(format!("apple-{subject}"));
            input
        };
        let suffix = Uuid::now_v7().simple().to_string();
        super::create(&pg, &application_store, &holder(&suffix))
            .await
            .unwrap();
        let mut oidc = holder("fresh-oidc");
        oidc.oidc_subject = Some(format!("oidc-{suffix}"));
        assert!(matches!(
            super::create(&pg, &application_store, &oidc).await,
            Err(PersonError::OidcSubjectTaken)
        ));
        let mut microsoft = holder("fresh-microsoft");
        microsoft.microsoft_subject = Some(format!("microsoft-{suffix}"));
        assert!(matches!(
            super::create(&pg, &application_store, &microsoft).await,
            Err(PersonError::MicrosoftSubjectTaken)
        ));
        let mut apple = holder("fresh-apple");
        apple.apple_subject = Some(format!("apple-{suffix}"));
        assert!(matches!(
            super::create(&pg, &application_store, &apple).await,
            Err(PersonError::AppleSubjectTaken)
        ));
    })
    .await;
}

#[tokio::test]
async fn writes_to_a_missing_person_return_nothing_and_the_directory_searches_former_members() {
    let (options, database) = crate::postgres::fixtures::fresh_schema().await;
    let pg = crate::postgres::fixtures::connect(&options, &database).await;
    crate::postgres::fixtures::activate_application(&pg).await;
    PostgresDb::with_test_db(pg.clone(), async {
        let store = crate::application_store::ApplicationStore::uninitialized();
        let missing = Uuid::now_v7();
        let phone = super::set_text(&pg, &store, missing, "phone", Some("+1 555 0100")).await;
        assert!(phone.unwrap().is_none());
        let flag = super::set_flag(&pg, &store, missing, "is_admitted", true).await;
        assert!(flag.unwrap().is_none());
        let role = super::set_role(&pg, &store, missing, Role::Lawyer).await;
        assert!(role.unwrap().is_none());
        let subject =
            super::link_subject(&pg, &store, missing, "oidc_subject", "synthetic", false).await;
        assert!(subject.unwrap().is_none());
        let edited = super::edit(&pg, &store, missing, &PersonEdit::default()).await;
        assert!(edited.unwrap().is_none());
        let contact = crate::persons::ContactUpdate {
            name: "Nobody".into(),
            title: None,
            phone: None,
        };
        let updated = super::update_contact(&pg, &store, missing, &contact).await;
        assert!(updated.unwrap().is_none());

        let current = NewPerson::new("Searchable Current", "searchable-current@example.test");
        let current = super::create(&pg, &store, &current).await.unwrap();
        let former = NewPerson::new("Searchable Former", "searchable-former@example.test");
        let former = super::create(&pg, &store, &former).await.unwrap();
        sqlx::query("UPDATE person SET deactivated_at = now(), deactivated_by = $2 WHERE id = $1")
            .bind(former.id)
            .bind(current.id)
            .execute(&pg.0)
            .await
            .unwrap();
        let middle = PersonEdit {
            middle_name: Some(Some("Quill".into())),
            ..PersonEdit::default()
        };
        let named = super::edit(&pg, &store, current.id, &middle).await.unwrap();
        assert_eq!(named.unwrap().middle_name.as_deref(), Some("Quill"));

        // Another Person's address is refused as an alias, never taken.
        let taken = super::add_alias(&pg, &store, current.id, &former.email).await;
        assert!(matches!(taken, Err(PersonError::EmailTaken)));

        let parse = |query: &str| {
            crate::listing::ListParams::parse(query, &crate::firms::PEOPLE_DIRECTORY).unwrap()
        };
        let found = super::directory_page(&pg, &parse("filter[search]=searchable"), None)
            .await
            .unwrap();
        assert_eq!(found.items.len(), 1);
        assert_eq!(found.items[0].0.id, current.id);
        let query = parse("filter[search]=SEARCHABLE-FORMER&filter[status]=former");
        let departed = super::directory_page(&pg, &query, None).await.unwrap();
        assert_eq!(departed.items.len(), 1);
        assert_eq!(departed.items[0].0.id, former.id);
        pg.0.close().await;
    })
    .await;
}

/// The merge rechecks both records under its own lock, so a person who left
/// or was promoted since the lawyer looked is not merged.
#[tokio::test]
async fn a_merge_rechecks_the_people_it_locks() {
    crate::test_support::with_postgres(async {
        let pg = PostgresDb::application().await.unwrap();
        let store = crate::application_store::ApplicationStore::uninitialized();
        let mut people = Vec::new();
        for (email, role) in [
            ("kept@example.test", Role::Owner),
            ("dropped@example.test", Role::Client),
        ] {
            let input = NewPerson::with_role("Sample Contact", email, role);
            let created = super::create(&pg, &store, &input).await.unwrap();
            people.push(created.id);
        }
        let (kept, dropped) = (people[0], people[1]);
        let missing = merge_rows(&pg, kept, Uuid::now_v7()).await;
        assert!(matches!(
            missing,
            Err(crate::person_merge::PersonMergeError::NotFound(_))
        ));
        let outranked = merge_rows_with_actor(&pg, kept, dropped, Some(Role::Lawyer)).await;
        assert!(matches!(
            outranked,
            Err(crate::person_merge::PersonMergeError::Governance)
        ));
        let left = crate::persons::find_by_id(&store, dropped).await.unwrap();
        assert!(left.is_some());
    })
    .await;
}
