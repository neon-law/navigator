//! Write hearing objectives and outcome reports through the Deadline's Project.

use axum::extract::{FromRequest, Path, RawForm, State};
use axum::response::Redirect;
use axum::{Form, Json};
use model::hearing_work::{
    BriefInput, CoverageAction, HearingRevision, HearingWork, ObjectiveResult, ReportInput,
};
use model::project_deadlines::HearingMode;
use serde::Deserialize;
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Write {
    Brief {
        revision: HearingRevision,
        brief: Box<BriefInput>,
    },
    Objectives {
        lines: Vec<String>,
        #[serde(default)]
        dry_run: bool,
    },
    OfferCoverage {
        offer_id: Uuid,
        substitute: Uuid,
    },
    AcceptCoverage {
        offer_id: Uuid,
    },
    Report {
        report: ReportInput,
        #[serde(default)]
        dry_run: bool,
    },
}

pub(crate) async fn write(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, deadline)): Path<(Uuid, Uuid)>,
    Json(request): Json<Write>,
) -> Result<Json<HearingWork>, ApiError> {
    Ok(Json(
        apply(&state, &session, project, deadline, request).await?,
    ))
}

#[derive(Deserialize)]
pub(crate) struct WorkForm {
    action: String,
    objective1: Option<String>,
    objective2: Option<String>,
    objective3: Option<String>,
    offer_id: Option<Uuid>,
    substitute: Option<Uuid>,
    appeared: Option<bool>,
    mode: Option<HearingMode>,
    appearances: Option<String>,
    order: Option<String>,
    next_at: Option<String>,
    result1: Option<ObjectiveResult>,
    result2: Option<ObjectiveResult>,
    result3: Option<ObjectiveResult>,
    brief_starts_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    brief_sequence: Option<i64>,
    source_document_id: Option<Uuid>,
    department: Option<String>,
    meeting_id: Option<String>,
    passcode: Option<String>,
    dial_in: Option<String>,
    client_attendance: Option<String>,
    client_confirmed: Option<String>,
    client_phone: Option<String>,
    opposition: Option<String>,
    hearing_scope: Option<String>,
    outside_scope: Option<String>,
    what_to_bring: Option<String>,
    stipulations: Option<String>,
    /// The File-Ready documents checked on the form, one `paper` pair each.
    #[serde(skip)]
    papers: Vec<String>,
}

impl WorkForm {
    /// Read the posted form. A checked paper repeats its name, which a typed form cannot hold.
    async fn read(raw: axum::body::Bytes) -> Result<Self, ApiError> {
        let papers = url::form_urlencoded::parse(&raw)
            .filter(|(name, _)| name == "paper")
            .map(|(_, id)| id.into_owned())
            .collect();
        let request = axum::http::Request::post("/")
            .header(
                axum::http::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(axum::body::Body::from(raw))
            .map_err(|error| ApiError::DeadlineInvalid(error.to_string()))?;
        let Form(form) = Form::<Self>::from_request(request, &())
            .await
            .map_err(|error| ApiError::DeadlineInvalid(error.to_string()))?;
        Ok(Self { papers, ..form })
    }

    fn into_brief(self) -> Result<Write, ApiError> {
        let brief = BriefInput {
            source_document_id: self
                .source_document_id
                .ok_or_else(|| ApiError::DeadlineInvalid("select a source document".into()))?,
            department: self.department,
            meeting_id: self.meeting_id,
            passcode: self.passcode,
            dial_in: self.dial_in,
            client_attendance: self.client_attendance,
            client_confirmed: self
                .client_confirmed
                .as_deref()
                .filter(|value| !value.is_empty())
                .map(str::parse)
                .transpose()
                .map_err(|_| {
                    ApiError::DeadlineInvalid("choose a client confirmation status".into())
                })?,
            client_phone: self.client_phone,
            opposition: self.opposition,
            hearing_scope: self.hearing_scope,
            outside_scope: self.outside_scope,
            what_to_bring: self.what_to_bring,
            stipulations: self.stipulations,
            paper_ids: self
                .papers
                .iter()
                .map(|id| id.parse())
                .collect::<Result<_, _>>()
                .map_err(|_| ApiError::DeadlineInvalid("choose File-Ready documents".into()))?,
        };
        let revision = HearingRevision {
            starts_at: self.brief_starts_at.ok_or_else(|| {
                ApiError::DeadlineInvalid("reload the court date before saving the brief".into())
            })?,
            calendar_sequence: self.brief_sequence,
        };
        Ok(Write::Brief {
            revision,
            brief: Box::new(brief),
        })
    }
}

pub(crate) async fn submit(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(deadline): Path<Uuid>,
    RawForm(raw): RawForm,
) -> Result<Redirect, ApiError> {
    let form = WorkForm::read(raw).await?;
    let row = store::project_deadlines::find_by_id(&state.application_store, deadline)
        .await
        .map_err(crate::deadlines_api::map_deadline)?
        .ok_or(ApiError::NotFound)?;
    let project = crate::item_drawer::project(&state, row.project_id).await?;
    let zone = store::projects::calendar_timezone(&state.application_store, &project)
        .await
        .map_err(crate::item_drawer::db_error)?;
    let request = match form.action.as_str() {
        "brief" => form.into_brief()?,
        "objectives" => Write::Objectives {
            lines: [form.objective1, form.objective2, form.objective3]
                .into_iter()
                .flatten()
                .filter(|line| !line.trim().is_empty())
                .collect(),
            dry_run: false,
        },
        "offer_coverage" => Write::OfferCoverage {
            offer_id: form.offer_id.ok_or_else(|| {
                ApiError::DeadlineInvalid("reload the court date before offering coverage".into())
            })?,
            substitute: form
                .substitute
                .ok_or_else(|| ApiError::DeadlineInvalid("choose a participating lawyer".into()))?,
        },
        "accept_coverage" => Write::AcceptCoverage {
            offer_id: form.offer_id.ok_or_else(|| {
                ApiError::DeadlineInvalid("reload the court date before accepting coverage".into())
            })?,
        },
        "report" if form.appeared == Some(true) => {
            let next_at = form
                .next_at
                .as_deref()
                .filter(|date| !date.trim().is_empty())
                .map(|date| next_date(date, zone))
                .transpose()?;
            Write::Report {
                report: ReportInput {
                    mode: form.mode.unwrap_or_default(),
                    appearances: form.appearances.unwrap_or_default(),
                    results: [form.result1, form.result2, form.result3]
                        .into_iter()
                        .flatten()
                        .collect(),
                    order: form.order.unwrap_or_default(),
                    next_at,
                },
                dry_run: false,
            }
        }
        _ => {
            return Err(ApiError::DeadlineInvalid(
                "confirm you appeared before filing the report".into(),
            ))
        }
    };
    apply(&state, &session, row.project_id, deadline, request).await?;
    Ok(Redirect::to(&model::hearing_coverage::hearing_href(
        deadline,
    )))
}

/// The next date as the form posts it: local to the matter, unless it names its own offset.
fn next_date(
    raw: &str,
    zone: chrono_tz::Tz,
) -> Result<chrono::DateTime<chrono::FixedOffset>, ApiError> {
    use chrono::TimeZone as _;
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .or_else(|| {
            let local = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M").ok()?;
            Some(zone.from_local_datetime(&local).earliest()?.fixed_offset())
        })
        .ok_or_else(|| ApiError::DeadlineInvalid("That next date could not be read.".into()))
}

async fn apply(
    state: &ApiState,
    session: &crate::session::SessionData,
    project: Uuid,
    deadline: Uuid,
    request: Write,
) -> Result<HearingWork, ApiError> {
    let actor = crate::court_dates_api::project_reviewer(state, session, project).await?;
    let pg = crate::court_dates_api::database().await?;
    let now = chrono::Utc::now();
    let work = match request {
        Write::Brief { brief, revision } => {
            let assets = store::assets::for_project(&state.application_store, project)
                .await
                .map_err(|error| ApiError::Db(error.to_string()))?;
            if !crate::hearing_coverage::brief_source(&assets, brief.source_document_id)
                || !brief
                    .paper_ids
                    .iter()
                    .all(|id| crate::hearing_coverage::file_ready_paper(&assets, *id).is_some())
            {
                return Err(ApiError::DeadlineInvalid(
                    "select a source and current File-Ready papers from this Project".into(),
                ));
            }
            store::hearing_work::brief(&pg, project, deadline, actor, revision, *brief, now).await
        }
        Write::OfferCoverage {
            offer_id,
            substitute,
        } => {
            let action = CoverageAction::Offer {
                offer_id,
                substitute,
            };
            store::hearing_work::coverage(&pg, project, deadline, actor, action, now).await
        }
        Write::AcceptCoverage { offer_id } => {
            let action = CoverageAction::Accept { offer_id };
            store::hearing_work::coverage(&pg, project, deadline, actor, action, now).await
        }
        Write::Objectives { lines, dry_run } => {
            store::hearing_work::objectives(&pg, project, deadline, actor, lines, now, dry_run)
                .await
        }
        Write::Report { report, dry_run } => {
            let matter = store::projects::find_by_id(&state.application_store, project)
                .await
                .map_err(|error| ApiError::Db(error.to_string()))?
                .ok_or(ApiError::NotFound)?;
            let published = store::deadline_proposals::published_timezones(&pg, &[deadline])
                .await
                .map_err(crate::court_dates_api::map_error)?;
            let zone = if let Some(zone) = published.get(&deadline) {
                *zone
            } else {
                store::projects::calendar_timezone(&state.application_store, &matter)
                    .await
                    .map_err(|error| ApiError::Db(error.to_string()))?
            };
            store::hearing_work::report(&pg, project, deadline, actor, report, zone, now, dry_run)
                .await
        }
    };
    work.map_err(map_error)
}

fn map_error(error: store::hearing_work::Error) -> ApiError {
    use store::hearing_work::Error;
    match error {
        Error::NotFound => ApiError::NotFound,
        Error::Forbidden => ApiError::Forbidden,
        Error::Invalid(message) => ApiError::DeadlineInvalid(message.to_owned()),
        Error::Review(error) => crate::court_dates_api::map_error(error),
        Error::Storage(error) => ApiError::Db(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each refusal keeps its meaning at the API: absent, forbidden, invalid,
    /// or an outage.
    #[test]
    fn a_hearing_refusal_keeps_its_meaning() {
        use store::hearing_work::Error;
        assert!(matches!(map_error(Error::NotFound), ApiError::NotFound));
        assert!(matches!(map_error(Error::Forbidden), ApiError::Forbidden));
        assert!(matches!(
            map_error(Error::Invalid("synthetic")),
            ApiError::DeadlineInvalid(message) if message == "synthetic"
        ));
        assert!(matches!(
            map_error(Error::Storage(sqlx::Error::PoolClosed)),
            ApiError::Db(_)
        ));
        assert!(matches!(
            map_error(Error::Review(store::deadline_proposals::Error::NotFound)),
            ApiError::NotFound
        ));
    }

    #[tokio::test]
    async fn the_form_carries_every_checked_paper() {
        let (source, first, second) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let body = format!(
            "action=brief&source_document_id={source}&brief_starts_at=2026-09-14T09%3A00%3A00%2B00%3A00\
             &paper={first}&paper={second}"
        );
        let form = super::WorkForm::read(body.into()).await.ok().unwrap();
        let super::Write::Brief { brief, .. } = form.into_brief().ok().unwrap() else {
            panic!("the form saves the brief");
        };
        assert_eq!(brief.paper_ids, [first, second]);
        let form = super::WorkForm::read(
            format!("action=brief&source_document_id={source}&paper=lunch").into(),
        );
        assert!(form.await.ok().unwrap().into_brief().is_err());
        assert!(
            super::WorkForm::read("action=report&appeared=perhaps".into())
                .await
                .is_err()
        );
    }

    #[test]
    fn the_next_date_is_local_to_the_matter() {
        let zone = chrono_tz::America::New_York;
        for raw in ["2030-01-08T09:30", "2030-01-08T09:30:00-05:00"] {
            assert_eq!(
                super::next_date(raw, zone).unwrap().to_rfc3339(),
                "2030-01-08T09:30:00-05:00"
            );
        }
        assert!(super::next_date("tomorrow", zone).is_err());
    }

    /// A Project's documents that cannot be read stop a brief as an outage.
    #[tokio::test]
    async fn an_unreadable_store_saves_no_hearing_work() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Heard matter",
                "hearing-lawyer@example.test",
            )
            .await;
            let new = crate::item_drawer::drawer_tests::new_deadline(
                project.id,
                ("hearing", "hearing"),
                "2031-03-10T14:00:00Z",
            );
            let hearing = store::project_deadlines::create(&db, &new).await.unwrap().id;
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let brief = format!(
                "action=brief&source_document_id={}&brief_starts_at=2026-09-14T09%3A00%3A00%2B00%3A00",
                Uuid::now_v7()
            );
            let post = async || {
                let form = WorkForm::read(brief.clone().into()).await?;
                apply(&state, &session, project.id, hearing, form.into_brief()?).await
            };
            assert!(matches!(post().await, Err(ApiError::DeadlineInvalid(_))));
            store::test_support::hide_table(&pg, "asset").await;
            let lost = post().await;
            store::test_support::restore_table(&pg, "asset").await;
            assert!(matches!(lost, Err(ApiError::Db(_))));

            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let (mut state, session) = (state.clone(), session.clone());
                state.application_store = db;
                let report = Write::Report {
                    report: ReportInput {
                        mode: model::project_deadlines::HearingMode::Remote,
                        appearances: "Counsel appeared".into(),
                        results: Vec::new(),
                        order: "Taken under submission".into(),
                        next_at: None,
                    },
                    dry_run: true,
                };
                Box::pin(async move {
                    let reported = apply(&state, &session, project.id, hearing, report).await;
                    matches!(reported, Err(ApiError::Db(_)))
                })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
        })
        .await;
    }
}
