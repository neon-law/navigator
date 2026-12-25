//! The matter page's timeline rows: every [Docket
//! Entry](../../docs/glossary/docket-entry.md) on the matter's cases joined
//! with every open [Deadline](../../docs/glossary/deadline.md), in date
//! order, rendered through the matter calendar.
//!
//! The docket records what exists and the Deadlines module answers what is
//! due; this join is the one view that reads both side by side. Nothing here
//! derives a date: an entry's date is the one the court set (`scheduled_on`)
//! or the one it was filed on, and a deadline's is the stored due instant.
//! Each time reads on its governing clock with New York's beside it.

#[cfg(feature = "server")]
use crate::project_calendar::CalendarEvent;

/// The status cell of a docket entry row.
#[cfg(feature = "server")]
fn entry_status(entry: &store::cases::DocketEntry, superseded: bool) -> String {
    if superseded {
        return "Superseded".to_string();
    }
    if !store::cases::is_on_court_docket(entry) {
        return "Activity".to_string();
    }
    match entry.kind.as_str() {
        "hearing" => "Hearing".to_string(),
        "trial" => "Trial".to_string(),
        _ if store::cases::is_source_pending(entry) => "Source pending".to_string(),
        _ => "Filed".to_string(),
    }
}

/// A free-text filed date as the calendar prints it: a date the parser
/// reads is printed as `18 Dec 26`; anything else is shown as recorded.
#[cfg(feature = "server")]
fn filed_date(raw: &str) -> String {
    let raw = raw.trim();
    chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .or_else(|_| chrono::NaiveDate::parse_from_str(raw, "%m/%d/%Y"))
        .or_else(|_| chrono::NaiveDate::parse_from_str(raw, "%m/%d/%y"))
        .map_or_else(
            |_| raw.to_string(),
            |date| date.format("%-d %b %y").to_string(),
        )
}

/// A moment as the calendar prints it: `22 Dec 26, 10 AM PT (1 PM ET)`.
#[cfg(feature = "server")]
pub(crate) fn timed_date(
    at: chrono::DateTime<chrono::Utc>,
    zone: store::projects::CalendarZone,
) -> String {
    let local = at.with_timezone(&zone);
    format!(
        "{}, {}",
        local.format("%-d %b %y"),
        crate::project_deadlines::moment_label(local)
    )
}

/// The docket entries and open deadlines of one matter as calendar rows,
/// soonest first. An entry dated by the court (a hearing or trial) sorts by
/// that date; a filing sorts by the date it was filed; an undated entry
/// sorts first, so it is never hidden below the fold.
#[cfg(feature = "server")]
#[must_use]
pub fn timeline_events(
    entries: &[store::cases::DocketEntry],
    deadlines: &[store::project_deadlines::Deadline],
    project: &str,
    entity: &str,
    clocks: &store::deadline_clocks::DeadlineClocks,
) -> Vec<CalendarEvent> {
    let superseded: std::collections::HashSet<uuid::Uuid> = entries
        .iter()
        .filter_map(|entry| entry.supersedes)
        .collect();
    let mut rows: Vec<(Option<chrono::DateTime<chrono::Utc>>, String, CalendarEvent)> = entries
        .iter()
        .map(|entry| {
            let scheduled = entry.scheduled_on;
            let filed = entry
                .filed_or_served_on
                .as_deref()
                .and_then(parse_filed_date);
            let sort_date = scheduled.or(filed.map(|date| {
                chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(
                    date.and_hms_opt(0, 0, 0).unwrap_or_default(),
                    chrono::Utc,
                )
            }));
            let date = entry.scheduled_on.map_or_else(
                || {
                    entry
                        .filed_or_served_on
                        .as_deref()
                        .map(filed_date)
                        .unwrap_or_default()
                },
                |when| timed_date(when, clocks.court()),
            );
            let event = CalendarEvent {
                date: date.clone(),
                sort_date: sort_date.map(|when| when.to_rfc3339()),
                event: if store::cases::is_on_court_docket(entry) {
                    format!("{} · {}", entry.court_reference(), entry.title)
                } else {
                    entry.title.clone()
                },
                status: entry_status(entry, superseded.contains(&entry.id)),
                project: project.to_string(),
                entity: entity.to_string(),
            };
            (sort_date, date, event)
        })
        .collect();
    for deadline in deadlines
        .iter()
        .filter(|row| row.status == store::project_deadlines::STATUS_OPEN)
    {
        let due = chrono::DateTime::parse_from_rfc3339(&deadline.due_at).ok();
        let due_sort_date = due.map(|due| due.with_timezone(&chrono::Utc));
        let date = due.map_or_else(
            || deadline.due_at.clone(),
            |due| match &deadline.due_on {
                Some(day) if day.cutoff.is_none() => day.date.format("%-d %b %y").to_string(),
                _ => timed_date(due.to_utc(), clocks.zone(deadline)),
            },
        );
        let authority = if deadline.authority.trim().is_empty() {
            crate::project_deadlines::authority_kind_label(&deadline.authority_kind).to_string()
        } else {
            deadline.authority.clone()
        };
        let event = CalendarEvent {
            date: date.clone(),
            sort_date: due_sort_date.map(|due| due.to_rfc3339()),
            event: authority,
            status: format!(
                "Deadline · {}",
                crate::project_deadlines::role_label(&deadline.calendar_role)
            ),
            project: project.to_string(),
            entity: entity.to_string(),
        };
        rows.push((due_sort_date, date, event));
    }
    rows.sort_by(|(a, a_display, _), (b, b_display, _)| {
        a.cmp(b).then_with(|| a_display.cmp(b_display))
    });
    rows.into_iter().map(|(_, _, event)| event).collect()
}

/// Add dated activity to the docket rows already collected for this matter.
#[cfg(feature = "server")]
pub(crate) async fn matter_activity<'a>(
    db: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
    events: &mut Vec<CalendarEvent>,
    deadlines: &[store::project_deadlines::Deadline],
    documents: &[store::assets::Asset],
    communications: impl Iterator<Item = &'a crate::lawyer_project_communications::CommunicationRow>,
    zone: store::projects::CalendarZone,
) -> Result<(), String> {
    for row in communications {
        let title = row
            .subject
            .as_deref()
            .or(row.counterparty.as_deref())
            .unwrap_or(&row.channel);
        events.push(activity(&row.occurred_at, title, &row.channel, zone));
    }
    for doc in documents {
        events.push(activity(
            &doc.inserted_at.to_rfc3339(),
            doc.filename.as_deref().unwrap_or("Document"),
            "Document filed",
            zone,
        ));
    }
    for deadline in deadlines {
        let title = deadline.title.as_deref().unwrap_or(&deadline.authority);
        events.push(activity(&deadline.inserted_at, title, "Deadline set", zone));
        if deadline.status == store::project_deadlines::STATUS_COMPLETE {
            events.push(activity(
                &deadline.updated_at,
                title,
                "Deadline complete",
                zone,
            ));
        }
    }
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(|e| e.to_string())?;
    for event in store::project_calendar::recorded_events(&pg, project_id)
        .await
        .map_err(|e| e.to_string())?
    {
        if let Some(at) = event.start.as_ref().and_then(store::ics::IcsTime::instant) {
            events.push(activity(
                &at.to_rfc3339(),
                &event.summary,
                CALENDAR_EVENT,
                zone,
            ));
        }
    }
    let notations = store::notations::list_by_project(db, project_id)
        .await
        .map_err(|e| e.to_string())?;
    let ids = notations.iter().map(|n| n.id).collect::<Vec<_>>();
    let signatures = store::signatures::completed_for_notations(db, &ids)
        .await
        .map_err(|e| e.to_string())?;
    if !signatures.is_empty() {
        let ids = notations.iter().map(|n| n.template_id).collect::<Vec<_>>();
        let templates = store::templates::find_by_ids(db, &ids)
            .await
            .map_err(|e| e.to_string())?;
        for sig in signatures {
            let at = sig
                .signed_at
                .expect("invariant: the query reads signed rows only");
            let title = notations
                .iter()
                .find(|n| n.id == sig.notation_id)
                .and_then(|n| templates.iter().find(|t| t.id == n.template_id))
                .map_or("Notation", |template| template.title.as_str());
            events.push(activity(&at, title, "Notation signed", zone));
        }
    }
    Ok(())
}

/// The status of a Project Calendar event on the Timeline.
pub(crate) const CALENDAR_EVENT: &str = "Calendar event";

#[cfg(feature = "server")]
fn activity(
    at: &str,
    title: &str,
    kind: &str,
    zone: store::projects::CalendarZone,
) -> CalendarEvent {
    let utc = chrono::DateTime::parse_from_rfc3339(at)
        .ok()
        .map(|t| t.to_utc());
    CalendarEvent {
        date: utc.map_or_else(|| at.to_owned(), |t| timed_date(t, zone)),
        sort_date: utc.map(|t| t.to_rfc3339()),
        event: title.to_string(),
        status: kind.to_string(),
        ..Default::default()
    }
}

#[cfg(feature = "server")]
pub(crate) fn parse_filed_date(raw: &str) -> Option<chrono::NaiveDate> {
    let raw = raw.trim();
    chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .or_else(|_| chrono::NaiveDate::parse_from_str(raw, "%m/%d/%Y"))
        .or_else(|_| chrono::NaiveDate::parse_from_str(raw, "%m/%d/%y"))
        .ok()
}

#[cfg(all(test, feature = "server"))]
pub(crate) mod tests {
    use super::timeline_events;
    use store::cases::DocketEntry;
    use store::deadline_clocks::DeadlineClocks;
    use store::project_deadlines::Deadline;
    use uuid::Uuid;

    pub(crate) fn entry(
        number: &str,
        kind: &str,
        filed: Option<&str>,
        scheduled: Option<&str>,
    ) -> DocketEntry {
        DocketEntry {
            id: Uuid::now_v7(),
            case_id: Uuid::nil(),
            entry_number: Some(number.to_string()),
            kind: kind.to_string(),
            title: format!("Entry {number}"),
            party: None,
            filed_or_served_on: filed.map(str::to_string),
            scheduled_on: scheduled.map(|s| s.parse().unwrap()),
            supersedes: None,
            document_asset_id: None,
            notation_id: None,
            stamp_case_number: None,
            stamp_entry_number: None,
            stamp_filed_on: None,
            integrity_checked_at: None,
            integrity_source_sha256_hex: None,
            integrity_matched: None,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    fn deadline(due_at: &str, status: &str) -> Deadline {
        Deadline {
            id: Uuid::now_v7(),
            project_id: Uuid::nil(),
            title: None,
            description: None,
            hearing: None,
            effort_minutes: 0,
            effort_source: None,
            due_on: None,
            due_at: due_at.to_string(),
            authority_kind: "court_order".to_string(),
            authority: "Order setting briefing schedule".to_string(),
            source: "lawyer".to_string(),
            source_document_id: None,
            owner_person_id: None,
            status: status.to_string(),
            calendar_role: "firm".to_string(),
            category: Some("court".to_string()),
            internal_lead_days: Some(7),
            client_lead_days: None,
            replay_key: None,
            inserted_at: String::new(),
            updated_at: String::new(),
            calendar_sequence: None,
            calendar_review_pending: false,
            satisfied_by_efiling_id: None,
            filing: None,
        }
    }

    #[test]
    fn entries_and_open_deadlines_interleave_in_date_order() {
        let mut continued = entry("14", "hearing", None, Some("2027-04-01T09:00:00Z"));
        let prior = entry("13", "hearing", None, Some("2027-03-15T09:00:00Z"));
        continued.supersedes = Some(prior.id);
        let rows = timeline_events(
            &[
                entry("12", "motion", Some("3/5/2026"), None),
                prior,
                continued,
            ],
            &[
                deadline("2026-11-02T17:00:00-08:00", "open"),
                deadline("2026-01-01T17:00:00-08:00", "complete"),
            ],
            "Sample matter",
            "Sample LLC",
            &eastern(),
        );
        let cells: Vec<(&str, &str)> = rows
            .iter()
            .map(|row| (row.date.as_str(), row.status.as_str()))
            .collect();
        assert_eq!(
            cells,
            [
                ("5 Mar 26", "Source pending"),
                ("2 Nov 26, 8 PM ET", "Deadline · Our deadline"),
                ("15 Mar 27, 5 AM ET", "Superseded"),
                ("1 Apr 27, 5 AM ET", "Hearing"),
            ]
        );
        assert_eq!(rows[0].event, "D.I. 12 · Entry 12");
        assert_eq!(rows[1].event, "Order setting briefing schedule");
    }

    fn eastern() -> DeadlineClocks {
        DeadlineClocks::calendar_only(store::projects::FIRM_CLOCK)
    }

    #[test]
    fn each_time_reads_on_the_matters_clock_with_new_yorks_beside_it() {
        let pacific =
            DeadlineClocks::calendar_only(store::projects::CalendarZone::America__Los_Angeles);
        let on = |cutoff| {
            Some(store::project_deadlines::DueOn {
                date: "2026-12-24".parse().unwrap(),
                timezone: store::projects::CalendarZone::America__Los_Angeles,
                cutoff,
            })
        };
        let mut cutoff = deadline("2026-12-25T01:00:00+00:00", "open");
        cutoff.due_on = on(chrono::NaiveTime::from_hms_opt(17, 0, 0));
        let mut all_day = deadline("2026-12-25T08:00:00+00:00", "open");
        all_day.due_on = on(None);
        let rows = timeline_events(
            &[entry("14", "hearing", None, Some("2026-07-14T17:00:00Z"))],
            &[
                deadline("2026-12-22T18:00:00+00:00", "open"),
                deadline("2026-12-23T06:00:00+00:00", "open"),
                cutoff,
                all_day,
            ],
            "m",
            "e",
            &pacific,
        );
        let dates: Vec<&str> = rows.iter().map(|row| row.date.as_str()).collect();
        assert_eq!(
            dates,
            [
                "14 Jul 26, 10 AM PT (1 PM ET)",
                "22 Dec 26, 10 AM PT (1 PM ET)",
                "22 Dec 26, 10 PM PT (1 AM ET, Wed, Dec 23)",
                "24 Dec 26, 5 PM PT (8 PM ET)",
                "24 Dec 26",
            ]
        );
    }

    #[test]
    fn an_entry_off_the_courts_docket_is_activity_without_a_docket_number() {
        let rows = timeline_events(
            &[
                entry("E1", "discovery_request", Some("2026-03-05"), None),
                entry("12", "motion", Some("2026-03-06"), None),
            ],
            &[],
            "Sample matter",
            "Sample LLC",
            &eastern(),
        );
        assert_eq!(rows[0].event, "Entry E1");
        assert_eq!(rows[0].status, "Activity");
        assert_eq!(rows[1].event, "D.I. 12 · Entry 12");
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One seeded matter, read through each view.
    async fn matter_activity_includes_communications_deadline_changes_and_only_this_matters_signatures(
    ) {
        store::test_support::with_required_postgres(async {
            let db = store::test_support::uninitialized_store();
            let project =
                store::test_support::seed_project_on_firm(&db, None, "Synthetic event stream")
                    .await;
            let signer = store::test_support::dri_person(&db).await;
            store::test_support::seed_signed_onboarding(&db, project.id, signer).await;
            let communication = crate::lawyer_project_communications::CommunicationRow {
                id: "example".into(),
                channel: "email_outbound".into(),
                direction: "outbound".into(),
                subject: Some("Proposal".into()),
                author_name: None,
                counterparty: None,
                body: String::new(),
                occurred_at: "2026-01-03T12:00:00-06:00".into(),
                ..Default::default()
            };
            let completed = deadline("2026-01-02T12:00:00Z", "complete");
            let mut events = Vec::new();
            super::matter_activity(
                &db,
                project.id,
                &mut events,
                &[completed],
                &[],
                std::iter::once(&communication),
                store::projects::FIRM_CLOCK,
            )
            .await
            .unwrap();
            assert!(events.iter().any(|e| e.event == "Proposal"
                && e.sort_date.as_deref() == Some("2026-01-03T18:00:00+00:00")));
            for status in ["Deadline set", "Deadline complete", "Notation signed"] {
                assert!(events.iter().any(|e| e.status == status), "{events:?}");
            }
            let mut other = vec![];
            super::matter_activity(
                &db,
                Uuid::new_v4(),
                &mut other,
                &[],
                &[],
                std::iter::empty(),
                store::projects::FIRM_CLOCK,
            )
            .await
            .unwrap();
            assert!(other.is_empty());
            let filed = crate::sections::engagement::tests::server::asset(
                "order.pdf",
                "filing",
                "internal",
                1,
            );
            super::matter_activity(
                &db,
                Uuid::new_v4(),
                &mut other,
                &[],
                &[filed],
                std::iter::empty(),
                store::projects::FIRM_CLOCK,
            )
            .await
            .unwrap();
            assert_eq!(other.len(), 1);
            assert_eq!(other[0].event, "order.pdf");
            assert_eq!(other[0].status, "Document filed");
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(store::test_support::MemoryStorage::default());
            let filed = store::assets::ingest_content(&db, &storage, b"synthetic", "text/plain")
                .await
                .unwrap();
            let mut filed = store::assets::find_by_id(&db, filed).await.unwrap().unwrap();
            filed.filename = None;
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            sqlx::query(
                "INSERT INTO project_calendar_event_backup (project_id,firm_id,calendar_id,resource_href,etag,ics) \
                 VALUES ($1,$2,'cal','/a.ics','1',$3)",
            )
            .bind(project.id)
            .bind(store::test_support::seed_firm_with_new_brand(&db, "timeline-backup").await.0)
            .bind("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a@example.test\r\nSUMMARY:Client meeting\r\nDTSTART:20261212T170000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")
            .execute(pg.pool())
            .await
            .unwrap();
            let mut with_document = Vec::new();
            super::matter_activity(
                &db,
                project.id,
                &mut with_document,
                &[],
                &[filed],
                std::iter::once(&communication),
                store::projects::FIRM_CLOCK,
            )
            .await
            .unwrap();
            assert!(with_document
                .iter()
                .any(|e| e.event == "Document" && e.status == "Document filed"));
            assert!(with_document.iter().any(|e| e.event == "Client meeting"));
            for table in ["project_calendar_event_backup", "notation", "signature", "template"] {
                store::test_support::hide_table(&pg, table).await;
                let refused = super::matter_activity(
                    &db,
                    project.id,
                    &mut Vec::new(),
                    &[],
                    &[],
                    std::iter::once(&communication),
                    store::projects::FIRM_CLOCK,
                )
                .await;
                assert!(refused.is_err());
                store::test_support::restore_table(&pg, table).await;
            }
            let read = || async {
                let clock = store::projects::FIRM_CLOCK;
                let mut events = Vec::new();
                super::matter_activity(&db, project.id, &mut events, &[], &[], std::iter::once(&communication), clock)
                    .await
                    .map(|()| events)
            };
            let closing = store::faulty_postgres::answers_as_the_pool_closes(&pg, &|| {
                Box::pin(async { read().await.is_err() })
            }).await;
            assert!(closing.contains(&true));
            // An event or a signature that carries no time is not placed on the Timeline.
            let timed = read().await.unwrap().len();
            sqlx::raw_sql(
                "UPDATE signature SET signed_at = NULL; \
                 UPDATE project_calendar_event_backup SET ics = regexp_replace(ics, 'DTSTART[^\r\n]*[\r\n]*', '')",
            )
            .execute(pg.pool())
            .await
            .unwrap();
            assert!(read().await.unwrap().len() < timed);
            pg.pool().close().await;
            assert!(read().await.is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn matter_activity_carries_the_project_calendars_events() {
        store::test_support::with_required_postgres(async {
            let db = store::test_support::uninitialized_store();
            let (project, firm) = store::test_support::seed_calendar_project().await;
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            sqlx::query(
                "INSERT INTO project_calendar_event_backup (project_id,firm_id,calendar_id,resource_href,etag,ics) \
                 VALUES ($1,$2,'cal','/a.ics','1',$3)",
            )
            .bind(project)
            .bind(firm)
            .bind("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a@example.test\r\nSUMMARY:Client meeting\r\nDTSTART:20261212T170000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")
            .execute(pg.pool())
            .await
            .unwrap();
            let mut events = Vec::new();
            super::matter_activity(&db, project, &mut events, &[], &[], std::iter::empty(), store::projects::FIRM_CLOCK)
                .await
                .unwrap();
            assert!(events.iter().any(|e| e.event == "Client meeting"
                && e.status == super::CALENDAR_EVENT
                && e.sort_date.as_deref() == Some("2026-12-12T17:00:00+00:00")));
        })
        .await;
    }

    #[test]
    fn an_undated_entry_sorts_first_and_is_never_hidden() {
        let rows = timeline_events(
            &[entry("1", "other", None, None)],
            &[deadline("2026-11-02T17:00:00-08:00", "open")],
            "m",
            "e",
            &eastern(),
        );
        assert_eq!(rows[0].event, "D.I. 1 · Entry 1");
        assert_eq!(rows[0].date, "");
    }

    #[test]
    fn a_filed_entry_with_its_document_and_loose_dates_print_as_recorded() {
        let mut filed = entry("20", "motion", Some("1/2/26"), None);
        filed.document_asset_id = Some(Uuid::now_v7());
        let mut undated = deadline("not a date", "open");
        undated.authority = "  ".to_string();
        let loose = entry("21", "motion", Some(" early spring "), None);
        let rows = timeline_events(
            &[filed, loose],
            &[undated],
            "Sample matter",
            "Sample LLC",
            &eastern(),
        );
        assert!(rows.iter().any(|row| row.date == "early spring"));
        let filed = rows.iter().find(|row| row.status == "Filed").unwrap();
        assert_eq!(filed.date, "2 Jan 26");
        let undated = rows.iter().find(|row| row.date == "not a date").unwrap();
        assert_eq!(
            undated.event,
            crate::project_deadlines::authority_kind_label("court_order")
        );
    }
}
