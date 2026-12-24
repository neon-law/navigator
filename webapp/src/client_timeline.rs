//! The client's Timeline tab: what a client may follow of their matter, in date order. Three sources only:
//!
//! - the **public docket**: numbered court entries with verified filed PDFs, shared by default;
//! - **communication with the other side**: client-visible messages from or to a counterparty or opposing counsel,
//!   never a firm-internal note or an unshared call;
//! - **events the client is invited to** on the Project Calendar.
//!
//! The firm's own Timeline (`crate::matter_redesign::MatterTimeline`) shows everything else.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// Where a client Timeline row comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientTimelineKind {
    Docket,
    OtherSide,
    Event,
}

impl ClientTimelineKind {
    fn label(self) -> &'static str {
        match self {
            Self::Docket => "Court docket",
            Self::OtherSide => "Other side",
            Self::Event => "Calendar",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Docket => "docket",
            Self::OtherSide => "other-side",
            Self::Event => "event",
        }
    }
}

/// One dated row on the client's Timeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientTimelineRow {
    /// `YYYY-MM-DD`, for order and display.
    pub date: String,
    pub kind: ClientTimelineKind,
    pub title: String,
    pub detail: String,
    /// The shared Document, for a docket entry that has one.
    pub href: Option<String>,
}

/// What the client Timeline is built from, already read for this matter.
#[cfg(feature = "server")]
pub struct ClientTimelineInputs<'a> {
    pub project_id: uuid::Uuid,
    pub code: &'a str,
    pub entries: &'a [store::cases::DocketEntry],
    pub cases: &'a [store::cases::Case],
    pub assets: &'a [store::assets::Asset],
    /// The client-visible thread (`store::communications::for_project_client_visible`).
    pub communications: &'a [store::communications::Communication],
    /// The matter's counterparty participants, by person id and lowercased email.
    pub counterparties: &'a [(uuid::Uuid, String)],
    pub events: &'a [store::ics::IcsEvent],
    /// The reading client's lowercased email; `None` sees no calendar events.
    pub invitee: Option<&'a str>,
}

#[cfg(feature = "server")]
fn docket_row(
    inputs: &ClientTimelineInputs<'_>,
    entry: &store::cases::DocketEntry,
) -> Option<ClientTimelineRow> {
    let number = entry.entry_number.as_deref()?;
    if entry.integrity_matched == Some(false)
        || entry
            .stamp_entry_number
            .as_deref()
            .is_some_and(|stamp| stamp != number)
    {
        return None;
    }
    if let Some(stamped) = entry.stamp_case_number.as_deref() {
        let docket = inputs.cases.iter().find(|case| case.id == entry.case_id)?;
        if !docket
            .docket_number
            .as_deref()
            .is_some_and(|case| store::cases::same_docket_number(case, stamped))
        {
            return None;
        }
    }
    let id = entry.document_asset_id?;
    inputs.assets.iter().find(|asset| {
        asset.id == id
            && asset.project_id == Some(inputs.project_id)
            && asset.visibility == store::documents::visibility::CLIENT
            && matches!(
                asset.kind.as_deref(),
                Some("filing" | "pleading" | "order" | "exhibit" | "transcript")
            )
            && asset.content_type == "application/pdf"
            && asset.deleted_at.is_none()
    })?;
    let date = match entry.scheduled_on {
        Some(at) => at.date_naive(),
        None => crate::project_timeline::parse_filed_date(entry.filed_or_served_on.as_deref()?)?,
    };
    Some(ClientTimelineRow {
        date: date.to_string(),
        kind: ClientTimelineKind::Docket,
        title: entry.title.clone(),
        detail: entry.court_reference(),
        href: Some(format!("/portal/projects/{}/documents/{id}", inputs.code)),
    })
}

/// The rows, oldest first.
#[cfg(feature = "server")]
#[must_use]
pub fn rows(inputs: &ClientTimelineInputs<'_>) -> Vec<ClientTimelineRow> {
    let day = |at: &str| {
        chrono::DateTime::parse_from_rfc3339(at)
            .map(|at| at.to_utc().date_naive().to_string())
            .ok()
    };
    let mut rows: Vec<ClientTimelineRow> = inputs
        .entries
        .iter()
        .filter(|entry| store::cases::is_on_court_docket(entry))
        .filter_map(|entry| docket_row(inputs, entry))
        .collect();
    let other_side = |message: &store::communications::Communication| {
        message.counterparty_role.as_deref()
            == Some(store::communications::counterparty_role::OPPOSING_COUNSEL)
            || inputs.counterparties.iter().any(|(id, email)| {
                message.author_person_id == Some(*id)
                    || message.counterparty.as_deref().is_some_and(|address| {
                        address.to_ascii_lowercase().contains(email.as_str())
                    })
            })
    };
    rows.extend(
        inputs
            .communications
            .iter()
            .filter(|message| other_side(message))
            .filter_map(|message| {
                Some(ClientTimelineRow {
                    date: day(&message.occurred_at)?,
                    kind: ClientTimelineKind::OtherSide,
                    title: message
                        .subject
                        .clone()
                        .unwrap_or_else(|| "Message".to_owned()),
                    detail: message.counterparty.clone().unwrap_or_default(),
                    href: None,
                })
            }),
    );
    if let Some(invitee) = inputs.invitee {
        rows.extend(
            inputs
                .events
                .iter()
                .filter(|event| event.participants.contains(invitee))
                .filter_map(|event| {
                    let start = event.start.as_ref()?;
                    let date = start
                        .date()
                        .or_else(|| start.instant().map(|at| at.to_utc().date_naive()))?;
                    let title = event
                        .summary
                        .strip_prefix(inputs.code)
                        .and_then(|rest| rest.strip_prefix(':'))
                        .unwrap_or(&event.summary)
                        .trim();
                    Some(ClientTimelineRow {
                        date: date.to_string(),
                        kind: ClientTimelineKind::Event,
                        title: title.to_owned(),
                        detail: start
                            .instant()
                            .filter(|_| start.date().is_none())
                            .map_or_else(
                                || "All day".to_owned(),
                                |at| at.to_utc().format("%H:%M UTC").to_string(),
                            ),
                        href: None,
                    })
                }),
        );
    }
    rows.sort_by(|a, b| a.date.cmp(&b.date));
    rows
}

/// Read this matter's client Timeline for the reading client.
///
/// # Errors
/// A store read fails.
#[cfg(feature = "server")]
pub async fn load(
    application_store: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
    code: &str,
    client: Option<uuid::Uuid>,
) -> Result<Vec<ClientTimelineRow>, String> {
    let error = |e: &dyn std::fmt::Display| e.to_string();
    let cases = store::cases::for_project(application_store, project_id)
        .await
        .map_err(|e| error(&e))?;
    let entries = store::cases::docket_for_project(application_store, project_id)
        .await
        .map_err(|e| error(&e))?;
    let assets = store::assets::for_project(application_store, project_id)
        .await
        .map_err(|e| error(&e))?;
    let communications =
        store::communications::for_project_client_visible(application_store, project_id)
            .await
            .map_err(|e| error(&e))?;
    let participations = store::projects::participations_for_project(application_store, project_id)
        .await
        .map_err(|e| error(&e))?;
    let counterparty_ids: Vec<uuid::Uuid> = participations
        .iter()
        .filter(|row| row.participation == "counterparty")
        .map(|row| row.person_id)
        .collect();
    let mut people = counterparty_ids.clone();
    people.extend(client);
    let people = store::persons::find_by_ids(application_store, &people)
        .await
        .map_err(|e| error(&e))?;
    let emails: std::collections::BTreeMap<uuid::Uuid, String> = people
        .iter()
        .map(|person| (person.id, person.email.trim().to_ascii_lowercase()))
        .collect();
    let mut counterparties: Vec<(uuid::Uuid, String)> = emails.clone().into_iter().collect();
    counterparties.retain(|(id, _)| counterparty_ids.contains(id));
    let invitee = client.and_then(|id| emails.get(&id).cloned());
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(|e| error(&e))?;
    let events = store::project_calendar::recorded_events(&pg, project_id)
        .await
        .map_err(|e| error(&e))?;
    Ok(rows(&ClientTimelineInputs {
        project_id,
        code,
        entries: &entries,
        cases: &cases,
        assets: &assets,
        communications: &communications,
        counterparties: &counterparties,
        events: &events,
        invitee: invitee.as_deref(),
    }))
}

/// The client's Timeline: one dated list, each row badged with where it comes from.
#[component]
pub fn ClientTimeline(rows: Vec<ClientTimelineRow>) -> Element {
    rsx! {
        section { class: "portal-section client-timeline", "aria-labelledby": "client-timeline-heading",
            h2 { id: "client-timeline-heading", "Timeline" }
            p { class: "nav-muted",
                "Your case's public court docket, messages with the other side, and calendar events you are invited to."
            }
            if rows.is_empty() {
                p { class: "nav-empty", "Nothing to show yet." }
            } else {
                ol { class: "client-timeline__list",
                    for (n, row) in rows.iter().enumerate() {
                        li { key: "{n}", class: "client-timeline__row", "data-kind": row.kind.key(),
                            time { datetime: "{row.date}", "{row.date}" }
                            span { class: "nav-badge", "{row.kind.label()}" }
                            if let Some(href) = row.href.as_deref() {
                                a { href: "{href}", strong { "{row.title}" } }
                            } else {
                                strong { "{row.title}" }
                            }
                            if !row.detail.is_empty() {
                                span { class: "nav-muted", " · {row.detail}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::{rows, ClientTimelineInputs, ClientTimelineKind};

    /// The page says it could not load rather than showing a Timeline with
    /// records missing.
    #[tokio::test]
    async fn an_unreadable_record_fails_the_whole_timeline() {
        store::test_support::with_postgres(async {
            let db = store::test_support::uninitialized_store();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (firm, _) =
                store::test_support::seed_firm_with_new_brand(&db, "client-timeline").await;
            let project =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Timeline matter").await;
            let opponent = store::test_support::dri_person(&db).await;
            store::projects::add_participation(&db, project.id, opponent, "counterparty")
                .await
                .unwrap();
            let load = || super::load(&db, project.id, "acme", None);
            assert_eq!(load().await, Ok(Vec::new()));
            for table in [
                "asset",
                "communication",
                "person_project_role",
                "person",
                "project_calendar_event_backup",
            ] {
                store::test_support::hide_table(&pg, table).await;
                let refused = load().await;
                store::test_support::restore_table(&pg, table).await;
                assert!(refused.is_err(), "{table}");
            }
            // `case` is a reserved word, so its rename is quoted here.
            for (from, to) in [("\"case\"", "hidden_case"), ("hidden_case", "\"case\"")] {
                sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                    "ALTER TABLE {from} RENAME TO {to}"
                )))
                .execute(pg.pool())
                .await
                .unwrap();
                assert_eq!(load().await.is_err(), to == "hidden_case");
            }
            // A counterparty deleted meanwhile leaves the rest of the Timeline.
            let gone = format!(
                "SET session_replication_role = replica; DELETE FROM person WHERE id = '{opponent}'; \
                 SET session_replication_role = DEFAULT"
            );
            let id = project.id;
            let refused = store::faulty_postgres::refused_after_interleaving(
                &pg,
                "FROM person WHERE",
                &gone,
                &mut |db, _| {
                    Box::pin(async move { super::load(&db, id, "acme", None).await.is_err() })
                },
            )
            .await;
            assert!(!refused);
            let closing = store::faulty_postgres::answers_as_the_pool_closes(&pg, &|| {
                Box::pin(async { load().await.is_err() })
            })
            .await;
            assert!(closing.contains(&true));
        })
        .await;
    }

    fn message(
        author: Option<uuid::Uuid>,
        counterparty: &str,
        role: Option<&str>,
        subject: &str,
    ) -> store::communications::Communication {
        serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::now_v7(), "project_id": uuid::Uuid::nil(), "channel": "email_inbound",
            "direction": "inbound", "author_person_id": author, "counterparty": counterparty,
            "counterparty_role": role, "subject": subject, "body": "", "occurred_at": "2026-12-03T12:00:00-08:00",
            "agreements": [], "inserted_at": "2026-12-03T20:00:00Z", "updated_at": "2026-12-03T20:00:00Z",
        }))
        .unwrap()
    }

    #[test]
    fn the_client_sees_the_other_side_and_events_they_are_invited_to() {
        let entries = [
            crate::project_timeline::tests::entry("4", "motion", Some("2026-12-01"), None),
            crate::project_timeline::tests::entry(
                "5",
                "hearing",
                None,
                Some("2026-12-20T17:00:00Z"),
            ),
        ];
        let opponent = uuid::Uuid::from_u128(9);
        let communications = [
            message(
                Some(opponent),
                "Opposing <opp@example.test>",
                None,
                "Settlement offer",
            ),
            message(
                None,
                "counsel@example.test",
                Some("opposing_counsel"),
                "Meet and confer",
            ),
            message(None, "court@example.test", Some("court"), "Clerk notice"),
            message(
                None,
                "client@example.test",
                Some("client"),
                "Client question",
            ),
        ];
        let calendar = |uid: &str, summary: &str, who: &str| {
            let raw = format!(
                "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{summary}\r\nDTSTART;VALUE=DATE:20261215\r\nATTENDEE:mailto:{who}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
            );
            store::ics::events(&raw).remove(0)
        };
        let mut wordless = message(None, "", Some("opposing_counsel"), "");
        wordless.subject = None;
        wordless.counterparty = None;
        wordless.occurred_at = "2026-12-02T12:00:00-08:00".into();
        let communications = [communications.as_slice(), &[wordless]].concat();
        let events = [
            calendar("a", "acme: Prep session", "client@example.test"),
            calendar("b", "acme: Strategy (firm only)", "lawyer@example.test"),
        ];
        let rows = rows(&ClientTimelineInputs {
            project_id: uuid::Uuid::nil(),
            code: "acme",
            entries: &entries,
            cases: &[],
            assets: &[],
            communications: &communications,
            counterparties: &[(opponent, "opp@example.test".to_owned())],
            events: &events,
            invitee: Some("client@example.test"),
        });
        let seen: Vec<_> = rows
            .iter()
            .map(|row| (row.date.as_str(), row.kind, row.title.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                ("2026-12-02", ClientTimelineKind::OtherSide, "Message"),
                (
                    "2026-12-03",
                    ClientTimelineKind::OtherSide,
                    "Settlement offer"
                ),
                (
                    "2026-12-03",
                    ClientTimelineKind::OtherSide,
                    "Meet and confer"
                ),
                ("2026-12-15", ClientTimelineKind::Event, "Prep session"),
            ]
        );
    }

    #[test]
    fn the_client_timeline_withholds_restricted_invalid_and_cross_project_filings() {
        let project_id = uuid::Uuid::from_u128(1);
        let read_asset = |project_id, visibility: &str, kind: &str| {
            serde_json::from_value::<store::assets::Asset>(serde_json::json!({
                "id": uuid::Uuid::now_v7(), "project_id": project_id,
                "storage_key": "synthetic", "content_type": "application/pdf",
                "byte_size": 12, "sha256_hex": "0".repeat(64), "kind": kind, "visibility": visibility,
                "inserted_at": "2026-12-03T20:00:00Z", "updated_at": "2026-12-03T20:00:00Z",
            }))
            .unwrap()
        };
        let assets = [
            read_asset(project_id, "client", "filing"),
            read_asset(project_id, "internal", "filing"),
            read_asset(uuid::Uuid::from_u128(2), "client", "filing"),
            read_asset(project_id, "client", "draft"),
            read_asset(project_id, "client", "exhibit"),
        ];
        let linked = |number, asset: &store::assets::Asset| {
            let mut entry =
                crate::project_timeline::tests::entry(number, "motion", Some("2026-12-01"), None);
            entry.document_asset_id = Some(asset.id);
            entry
        };
        let mut mismatch = linked("8", &assets[0]);
        mismatch.integrity_matched = Some(false);
        let mut pending = linked("9", &assets[0]);
        pending.entry_number = None;
        let mut wrong_number = linked("10", &assets[0]);
        wrong_number.stamp_entry_number = Some("11".into());
        let mut wrong_case = linked("11", &assets[0]);
        wrong_case.stamp_case_number = Some("SYNTHETIC-FOREIGN".into());
        let entries = [
            linked("4", &assets[0]),
            linked("5", &assets[1]),
            linked("6", &assets[2]),
            linked("7", &assets[3]),
            mismatch,
            pending,
            wrong_number,
            wrong_case,
            linked("4-1", &assets[4]),
        ];
        let rows = rows(&ClientTimelineInputs {
            project_id,
            code: "sample",
            entries: &entries,
            cases: &[],
            assets: &assets,
            communications: &[],
            counterparties: &[],
            events: &[],
            invitee: None,
        });
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "Entry 4");
        assert_eq!(rows[1].title, "Entry 4-1");
        for (row, asset) in rows.iter().zip([&assets[0], &assets[4]]) {
            assert_eq!(
                row.href.as_deref(),
                Some(format!("/portal/projects/sample/documents/{}", asset.id).as_str())
            );
        }
    }

    #[test]
    fn a_stamped_filing_shows_only_under_its_own_docket_number() {
        let project_id = uuid::Uuid::from_u128(1);
        let asset: store::assets::Asset = serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::now_v7(), "project_id": project_id,
            "storage_key": "synthetic", "content_type": "application/pdf",
            "byte_size": 12, "sha256_hex": "0".repeat(64), "kind": "order", "visibility": "client",
            "inserted_at": "2026-12-03T20:00:00Z", "updated_at": "2026-12-03T20:00:00Z",
        }))
        .unwrap();
        let case = store::cases::Case {
            id: uuid::Uuid::from_u128(3),
            project_id,
            caption: "Example v. Sample".into(),
            forum: None,
            jurisdiction: None,
            docket_number: Some("A-26-000001-C".into()),
            judge: None,
            posture: "plaintiff".into(),
            status: "open".into(),
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        let stamped = |number, stamp: &str| {
            let mut entry = crate::project_timeline::tests::entry(
                number,
                "motion",
                None,
                Some("2026-12-20T17:00:00Z"),
            );
            entry.case_id = case.id;
            entry.document_asset_id = Some(asset.id);
            entry.stamp_case_number = Some(stamp.into());
            entry
        };
        let entries = [
            stamped("12", "a-26-000001-c"),
            stamped("13", "A-26-999999-C"),
        ];
        let rows = rows(&ClientTimelineInputs {
            project_id,
            code: "sample",
            entries: &entries,
            cases: std::slice::from_ref(&case),
            assets: std::slice::from_ref(&asset),
            communications: &[],
            counterparties: &[],
            events: &[],
            invitee: None,
        });
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Entry 12");
        assert_eq!(rows[0].date, "2026-12-20");
    }

    #[tokio::test]
    async fn a_matter_with_nothing_shared_reads_an_empty_timeline_for_its_client() {
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, uninitialized_store, with_postgres,
        };
        with_postgres(async {
            let db = uninitialized_store();
            let (firm, _) = seed_firm_with_new_brand(&db, "client-timeline").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Timeline matter").await;
            let client = store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Sample Contact",
                    "sample.contact@example.com",
                    store::persons::Role::Client,
                ),
            )
            .await
            .unwrap();
            store::projects::designate_dri(
                &db,
                matter.id,
                client.id,
                store::projects::DriSide::Client,
            )
            .await
            .unwrap();
            let rows = super::load(&db, matter.id, &matter.code, Some(client.id))
                .await
                .unwrap();
            assert!(rows.is_empty());
            // A record that cannot be read refuses the whole Timeline rather than showing a partial one.
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            store::cases::open_case(
                &db,
                &store::cases::NewCase {
                    project_id: matter.id,
                    caption: "Example v. Sample",
                    forum: None,
                    jurisdiction: None,
                    docket_number: None,
                    judge: None,
                    posture: "plaintiff",
                },
            )
            .await
            .unwrap();
            for table in [
                "case_docket_entry",
                "asset",
                "communication",
                "person_project_role",
                "person",
                "project_calendar_event_backup",
            ] {
                store::test_support::hide_table(&pg, table).await;
                let refused = super::load(&db, matter.id, &matter.code, Some(client.id)).await;
                assert!(refused.is_err());
                store::test_support::restore_table(&pg, table).await;
            }
            let recovered = super::load(&db, matter.id, &matter.code, Some(client.id)).await;
            assert!(recovered.unwrap().is_empty());
        })
        .await;
    }
}

#[cfg(test)]
mod render_tests {
    use super::{ClientTimeline, ClientTimelineKind, ClientTimelineProps, ClientTimelineRow};
    use dioxus::prelude::*;

    fn render(rows: Vec<ClientTimelineRow>) -> String {
        let mut dom = VirtualDom::new_with_props(ClientTimeline, ClientTimelineProps { rows });
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[test]
    fn each_row_is_badged_with_its_source_and_links_only_a_shared_document() {
        let html = render(vec![
            ClientTimelineRow {
                date: "2026-03-01".into(),
                kind: ClientTimelineKind::Docket,
                title: "Complaint filed".into(),
                detail: "Entry 1".into(),
                href: Some("/portal/projects/sample-litigation/documents/1".into()),
            },
            ClientTimelineRow {
                date: "2026-03-02".into(),
                kind: ClientTimelineKind::OtherSide,
                title: "Letter from opposing counsel".into(),
                detail: String::new(),
                href: None,
            },
            ClientTimelineRow {
                date: "2026-03-03".into(),
                kind: ClientTimelineKind::Event,
                title: "Status conference".into(),
                detail: "All day".into(),
                href: None,
            },
        ]);
        for (key, label) in [
            ("docket", "Court docket"),
            ("other-side", "Other side"),
            ("event", "Calendar"),
        ] {
            assert!(html.contains(&format!("data-kind=\"{key}\"")), "{key}");
            assert!(html.contains(label), "{label}");
        }
        assert!(html.contains(r#"href="/portal/projects/sample-litigation/documents/1""#));
        assert_eq!(html.matches("<a ").count(), 1);
        assert!(html.contains(" · Entry 1"));
        assert!(!html.contains("Nothing to show yet."));
    }

    #[test]
    fn an_empty_timeline_says_so() {
        assert!(render(Vec::new()).contains("Nothing to show yet."));
    }
}
