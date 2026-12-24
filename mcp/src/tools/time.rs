//! Time Entries in the authenticated Firm catalog.
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::{json, Value};
use store::application_store::ApplicationStore;
use store::time_entries::{self, NewTimeEntry, TimeEntry, TimeEntryEdit, TimeEntrySource};
use uuid::Uuid;

use super::{chat_records, Identity, ToolError};

pub(super) const RECORD: &str = "record_time";
pub(super) const EDIT: &str = "edit_time";
pub(super) const LIST: &str = "list_time";
pub(super) const RATE: &str = "attorney_rate";

pub(super) fn descriptors() -> [Value; 4] {
    let id = json!({"type":"string","format":"uuid"});
    let date = json!({"type":"string","format":"date"});
    [
        json!({"name":RECORD,"description":"Record one unbilled Time Entry with its effective Attorney Rate and a repeat-safe request ID.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["project_id","request_id","performed_on","narrative","charge"],
                "properties":{"project_id":id,"request_id":id,"performed_on":date,"narrative":{"type":"string"},
                    "charge":{"enum":["bill","no-charge"]},"timekeeper_id":id,
                    "minutes":{"type":"integer"},"hours_tenths":{"type":"integer"}}}}),
        json!({"name":EDIT,"description":"Correct an unbilled Time Entry while preserving its frozen rate.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["project_id","entry_id"],
                "properties":{"project_id":id,"entry_id":id,"performed_on":date,"narrative":{"type":"string"},
                    "minutes":{"type":"integer"},"hours_tenths":{"type":"integer"}}}}),
        json!({"name":LIST,"description":"Read the Project's Time Entries, including billing status, frozen rate, and amount.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["project_id"],
                "properties":{"project_id":id}}}),
        json!({"name":RATE,"description":"Read the Attorney Rate in force for an authorized timekeeper on the given date.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["project_id","performed_on"],
                "properties":{"project_id":id,"performed_on":date,"timekeeper_id":id}}}),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectArgs {
    project_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RateArgs {
    project_id: Uuid,
    performed_on: NaiveDate,
    timekeeper_id: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Charge {
    Bill,
    NoCharge,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordArgs {
    project_id: Uuid,
    request_id: Uuid,
    performed_on: NaiveDate,
    timekeeper_id: Option<Uuid>,
    charge: Charge,
    narrative: String,
    minutes: Option<i32>,
    hours_tenths: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    project_id: Uuid,
    entry_id: Uuid,
    performed_on: Option<NaiveDate>,
    narrative: Option<String>,
    minutes: Option<i32>,
    hours_tenths: Option<i32>,
}

fn parse<T: serde::de::DeserializeOwned>(arguments: &Value) -> Result<T, ToolError> {
    serde_json::from_value(arguments.clone())
        .map_err(|error| ToolError::InvalidArguments(error.to_string()))
}

fn duration(minutes: Option<i32>, hours_tenths: Option<i32>) -> Result<Option<i32>, ToolError> {
    match (minutes, hours_tenths) {
        (minutes, None) => Ok(minutes),
        (None, Some(tenths)) => tenths
            .checked_mul(6)
            .map(Some)
            .ok_or_else(|| ToolError::InvalidArguments("Invalid duration.".into())),
        _ => Err(ToolError::InvalidArguments(
            "Use minutes or hours_tenths.".into(),
        )),
    }
}

async fn project_store(
    db: &ApplicationStore,
    actor: Identity,
    firm: Uuid,
    project_id: Uuid,
) -> Result<store::postgres::PostgresDb, ToolError> {
    if chat_records::projects(db, actor, firm, Some(project_id))
        .await?
        .is_empty()
    {
        return Err(ToolError::NotFound("Project".into()));
    }
    db.postgres()
        .await
        .map_err(|error| ToolError::Database(error.to_string()))
}

async fn timekeeper(
    actor: Identity,
    firm: Uuid,
    requested: Option<Uuid>,
) -> Result<Uuid, ToolError> {
    let requested = requested.unwrap_or(actor.person_id);
    if requested == actor.person_id {
        return Ok(requested);
    }
    if store::firm_principals::principal_firm_ids(actor.person_id)
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?
        .contains(&firm)
        && store::firm_principals::rate_people(firm)
            .await
            .map_err(|error| ToolError::Database(error.to_string()))?
            .iter()
            .any(|person| person.id == requested)
    {
        Ok(requested)
    } else {
        Err(ToolError::NotFound("Timekeeper".into()))
    }
}

fn output(message: &str, payload: &Value) -> Value {
    json!({"content":[{"type":"text","text":message}],"structuredContent":payload})
}

fn entry_view(entry: &TimeEntry, source: Option<&str>) -> Value {
    let (rate, amount) = if entry.billable {
        (
            entry.rate_cents_per_hour,
            time_entries::entry_amount_cents(entry.minutes, entry.rate_cents_per_hour),
        )
    } else {
        (0, 0)
    };
    json!({"entry":entry,"rate_cents_per_hour":rate,"amount_cents":amount,
        "rate_source":if entry.billable { source.filter(|source| *source != "not_billable").unwrap_or("not_recorded") } else { "not_billable" }})
}

fn entry_error(error: &time_entries::TimeEntryError) -> ToolError {
    match error {
        time_entries::TimeEntryError::NotFound | time_entries::TimeEntryError::NotParticipant => {
            ToolError::NotFound(error.to_string())
        }
        time_entries::TimeEntryError::Invalid(_) | time_entries::TimeEntryError::Conflict => {
            ToolError::InvalidArguments(error.to_string())
        }
        _ => ToolError::Database(error.to_string()),
    }
}

async fn single_entry(
    pg: &store::postgres::PostgresDb,
    entry: &TimeEntry,
    message: &str,
) -> Result<Value, ToolError> {
    let sources = time_entries::recorded_rate_sources(pg, entry.project_id)
        .await
        .map_err(|error| entry_error(&error))?;
    let id = entry.id;
    Ok(output(
        message,
        &entry_view(entry, sources.get(&id).map(String::as_str)),
    ))
}

pub(super) async fn record(
    db: &ApplicationStore,
    actor: Identity,
    firm: Uuid,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: RecordArgs = parse(arguments)?;
    let pg = project_store(db, actor, firm, args.project_id).await?;
    let attorney_id = timekeeper(actor, firm, args.timekeeper_id).await?;
    let minutes = duration(args.minutes, args.hours_tenths)?
        .ok_or_else(|| ToolError::InvalidArguments("Provide minutes or hours_tenths.".into()))?;
    if args.request_id.is_nil() {
        return Err(ToolError::InvalidArguments(
            "Provide a non-nil request ID.".into(),
        ));
    }
    let entry = time_entries::create_connector_entry(
        &pg,
        firm,
        args.project_id,
        actor.person_id,
        args.request_id,
        NewTimeEntry {
            attorney_id,
            performed_on: args.performed_on,
            minutes,
            description: args.narrative,
            activity: None,
            billable: matches!(args.charge, Charge::Bill),
            rate_cents_per_hour: 0,
            source: TimeEntrySource::Manual,
        },
    )
    .await
    .map_err(|error| entry_error(&error))?;
    single_entry(&pg, &entry, "Time Entry recorded.").await
}

pub(super) async fn edit(
    db: &ApplicationStore,
    actor: Identity,
    firm: Uuid,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: EditArgs = parse(arguments)?;
    let pg = project_store(db, actor, firm, args.project_id).await?;
    let before = time_entries::find_by_id(&pg, args.entry_id)
        .await
        .map_err(|error| entry_error(&error))?;
    if before.project_id != args.project_id {
        return Err(ToolError::NotFound("Time Entry".into()));
    }
    timekeeper(actor, firm, Some(before.attorney_id)).await?;
    let change = TimeEntryEdit {
        performed_on: args.performed_on.unwrap_or(before.performed_on),
        minutes: duration(args.minutes, args.hours_tenths)?.unwrap_or(before.minutes),
        description: args.narrative.unwrap_or(before.description),
        activity: before.activity,
        billable: before.billable,
        rate_when_newly_billable: None,
    };
    let entry = time_entries::edit(&pg, args.entry_id, actor.person_id, &change)
        .await
        .map_err(|error| entry_error(&error))?;
    single_entry(&pg, &entry, "Time Entry updated.").await
}

pub(super) async fn list(
    db: &ApplicationStore,
    actor: Identity,
    firm: Uuid,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: ProjectArgs = parse(arguments)?;
    let pg = project_store(db, actor, firm, args.project_id).await?;
    let entries = time_entries::list_for_project(&pg, args.project_id)
        .await
        .map_err(|error| entry_error(&error))?;
    let sources = time_entries::recorded_rate_sources(&pg, args.project_id)
        .await
        .map_err(|error| entry_error(&error))?;
    let entries: Vec<_> = entries
        .iter()
        .map(|entry| {
            let id = entry.id;
            entry_view(entry, sources.get(&id).map(String::as_str))
        })
        .collect();
    Ok(output("Time Entries read.", &json!({"entries":entries})))
}

pub(super) async fn rate(
    db: &ApplicationStore,
    actor: Identity,
    firm: Uuid,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: RateArgs = parse(arguments)?;
    let pg = project_store(db, actor, firm, args.project_id).await?;
    let attorney = timekeeper(actor, firm, args.timekeeper_id).await?;
    let rate =
        time_entries::connector_rate(&pg, firm, args.project_id, attorney, args.performed_on)
            .await
            .map_err(|error| entry_error(&error))?;
    Ok(output("Attorney Rate read.", &json!({"rate":rate})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_duration_is_minutes_or_tenths_of_an_hour_but_not_both() {
        assert_eq!(duration(Some(42), None).unwrap(), Some(42));
        assert_eq!(duration(None, None).unwrap(), None);
        assert_eq!(duration(None, Some(5)).unwrap(), Some(30));
        for (minutes, tenths) in [(None, Some(i32::MAX)), (Some(6), Some(1))] {
            assert!(matches!(
                duration(minutes, tenths),
                Err(ToolError::InvalidArguments(_))
            ));
        }
    }

    #[test]
    fn time_entry_failures_read_as_the_tool_error_a_caller_can_act_on() {
        use time_entries::TimeEntryError;
        for error in [TimeEntryError::NotFound, TimeEntryError::NotParticipant] {
            assert!(matches!(entry_error(&error), ToolError::NotFound(_)));
        }
        for error in [
            TimeEntryError::Invalid("synthetic"),
            TimeEntryError::Conflict,
        ] {
            assert!(matches!(
                entry_error(&error),
                ToolError::InvalidArguments(_)
            ));
        }
        assert!(matches!(
            entry_error(&TimeEntryError::Database(sqlx::Error::PoolTimedOut)),
            ToolError::Database(_)
        ));
        assert_eq!(
            output("Recorded.", &json!({"minutes": 6}))["content"][0]["text"],
            "Recorded."
        );
    }

    async fn grant_principal(m: &crate::test_fixtures::FirmMatter) {
        sqlx::query("UPDATE person_firm_role SET is_principal=true WHERE person_id=$1")
            .bind(m.lawyer)
            .execute(m.pg.pool())
            .await
            .unwrap();
    }

    fn actor(m: &crate::test_fixtures::FirmMatter) -> Identity {
        Identity {
            person_id: m.lawyer,
            role: store::persons::Role::Lawyer,
        }
    }

    #[tokio::test]
    async fn time_is_recorded_only_for_a_visible_project_and_a_timekeeper_the_caller_answers_for() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let who = actor(&m);
            let base = json!({"project_id":m.project,"request_id":Uuid::new_v4(),
                "performed_on":"2026-01-15","narrative":"Review a synthetic filing",
                "charge":"no-charge"});
            let refused = record(&m.db, who, m.firm, &base).await.unwrap_err();
            assert!(matches!(refused, ToolError::InvalidArguments(m) if m == "Provide minutes or hours_tenths."));
            let mut unknown = base.clone();
            unknown["unknown"] = json!(true);
            let refused = record(&m.db, who, m.firm, &unknown).await.unwrap_err();
            assert!(matches!(refused, ToolError::InvalidArguments(_)));

            let colleague = store::persons::create(
                &m.db,
                &store::persons::NewPerson::with_role(
                    "Synthetic Colleague",
                    crate::test_fixtures::email(),
                    store::persons::Role::Lawyer,
                ),
            )
            .await
            .unwrap()
            .id;
            sqlx::query("INSERT INTO person_firm_role (person_id, firm_id, membership) VALUES ($1, $2, 'lawyer')")
                .bind(colleague)
                .bind(m.firm)
                .execute(m.pg.pool())
                .await
                .unwrap();
            let rate_for = json!({"project_id":m.project,"performed_on":"2026-01-15",
                "timekeeper_id":colleague});
            let refused = rate(&m.db, who, m.firm, &rate_for).await.unwrap_err();
            assert!(matches!(refused, ToolError::NotFound(m) if m == "Timekeeper"));
            grant_principal(&m).await;
            let read = rate(&m.db, who, m.firm, &rate_for).await.unwrap();
            assert_eq!(read["structuredContent"], json!({"rate":null}));
        })
        .await;
    }

    #[tokio::test]
    async fn a_time_entry_is_edited_only_through_its_own_project() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let who = actor(&m);
            let recorded = record(
                &m.db,
                who,
                m.firm,
                &json!({"project_id":m.project,"request_id":Uuid::new_v4(),"minutes":12,
                    "performed_on":"2026-01-15","narrative":"Review a synthetic filing",
                    "charge":"no-charge"}),
            )
            .await
            .unwrap();
            let entry = recorded["structuredContent"]["entry"]["id"].clone();
            let other =
                store::test_support::seed_project_on_firm(&m.db, Some(m.firm), "Second matter")
                    .await
                    .id;
            crate::test_fixtures::participate(&m.db, other, m.lawyer).await;
            let change =
                |project: Uuid| json!({"project_id":project,"entry_id":entry,"minutes":18});
            let refused = edit(&m.db, who, m.firm, &change(other)).await.unwrap_err();
            assert!(matches!(refused, ToolError::NotFound(m) if m == "Time Entry"));
            let mut absent = change(m.project);
            absent["entry_id"] = json!(Uuid::new_v4());
            let refused = edit(&m.db, who, m.firm, &absent).await.unwrap_err();
            assert!(matches!(refused, ToolError::NotFound(_)));

            store::test_support::refuse_writes(&m.pg, "time_entry").await;
            assert!(edit(&m.db, who, m.firm, &change(m.project)).await.is_err());
            store::test_support::accept_writes(&m.pg, "time_entry").await;
            let listed = list(&m.db, who, m.firm, &json!({"project_id":m.project}))
                .await
                .unwrap();
            assert!(listed["structuredContent"]
                .to_string()
                .contains("\"minutes\":12"));

            store::test_support::hide_table(&m.pg, "time_entry").await;
            let failed = list(&m.db, who, m.firm, &json!({"project_id":m.project})).await;
            assert!(matches!(failed, Err(ToolError::Database(_))));
            store::test_support::restore_table(&m.pg, "time_entry").await;
            store::test_support::hide_table(&m.pg, "attorney_rate").await;
            let failed = rate(
                &m.db,
                who,
                m.firm,
                &json!({"project_id":m.project,"performed_on":"2026-01-15"}),
            )
            .await;
            assert!(matches!(failed, Err(ToolError::Database(_))));
            store::test_support::restore_table(&m.pg, "attorney_rate").await;
        })
        .await;
    }

    #[tokio::test]
    async fn a_database_that_goes_away_mid_read_is_a_database_error() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let who = actor(&m);
            let read = json!({"project_id":m.project});
            assert!(list(&m.db, who, m.firm, &read).await.is_ok());
            let answers = store::faulty_postgres::answers_as_the_pool_closes(&m.pg, &|| {
                Box::pin(async {
                    match list(&m.db, who, m.firm, &read).await {
                        Ok(_) => false,
                        Err(error) => {
                            assert!(matches!(error, ToolError::Database(_)), "{error:?}");
                            true
                        }
                    }
                })
            })
            .await;
            let (last, earlier) = answers.split_last().unwrap();
            assert!(!last, "nothing follows the last statement");
            assert!(earlier.iter().all(|refused| *refused), "{answers:?}");
        })
        .await;
    }
}
