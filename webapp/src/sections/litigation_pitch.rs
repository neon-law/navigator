//! Display the authored pitch and the exact onboarding Draft's fee terms.

use super::SectionRow;
use std::{collections::BTreeMap, sync::Arc};
use views::harvard_outline::{parse, Unit, UnitKind};

#[derive(Debug, Clone, Default)]
pub(super) struct Pitch {
    pub headline: Vec<SectionRow>,
    pub claims: Vec<SectionRow>,
    pub decisions: Vec<SectionRow>,
    pub fees: Vec<SectionRow>,
}

fn read_blocks(body: &str, mut section: impl FnMut(&Unit, &[Unit])) {
    let units = parse(body).units;
    for (index, heading) in units
        .iter()
        .enumerate()
        .filter(|(_, unit)| unit.kind == UnitKind::Heading)
    {
        let end = units[index + 1..]
            .iter()
            .position(|unit| unit.kind == UnitKind::Heading)
            .map_or(units.len(), |next| index + 1 + next);
        section(heading, &units[index + 1..end]);
    }
}

fn text_of(units: &[Unit]) -> String {
    units
        .iter()
        .map(|unit| unit.markdown.trim())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn authored_pitch(body: &str) -> Pitch {
    let mut pitch = Pitch::default();
    read_blocks(body, |heading, units| {
        let text = text_of(units);
        let key = heading.markdown.trim();
        if key.eq_ignore_ascii_case("recommendation") && !text.is_empty() {
            pitch.headline.push(SectionRow {
                label: text,
                ..SectionRow::default()
            });
        } else if key.eq_ignore_ascii_case("next steps") {
            pitch.decisions.extend(
                units
                    .iter()
                    .filter(|unit| !unit.markdown.trim().is_empty())
                    .map(|unit| SectionRow {
                        label: unit.markdown.clone(),
                        ..SectionRow::default()
                    }),
            );
        } else if let Some(title) = key
            .strip_prefix("Claim: ")
            .filter(|title| !title.trim().is_empty())
        {
            let mut detail = Vec::new();
            let mut status = String::new();
            for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
                if let Some(exposure) = line.strip_prefix("Exposure: ") {
                    status = exposure.to_string();
                } else {
                    detail.push(line);
                }
            }
            pitch.claims.push(SectionRow {
                label: title.to_string(),
                detail: detail.join(" "),
                status,
            });
        }
    });
    pitch
}

fn fee_heading(heading: &str) -> bool {
    let heading = heading.trim().to_ascii_lowercase();
    matches!(
        heading.as_str(),
        "fees" | "plan coverage and fees" | "fee structure" | "fees and costs"
    )
}

fn fee_terms(body: &str, answers: &BTreeMap<String, String>) -> Vec<SectionRow> {
    let mut rows = Vec::new();
    let labels = views::notation::display_answers(body, answers);
    read_blocks(body, |heading, units| {
        if !fee_heading(&heading.markdown) {
            return;
        }
        let text = views::notation::fill_with_display(&text_of(units), answers, &labels);
        if text.trim().is_empty() || !rules::final_document::scan(&text).is_empty() {
            return;
        }
        rows.push(SectionRow {
            label: heading.markdown.clone(),
            detail: text.replace("**", ""),
            ..SectionRow::default()
        });
    });
    rows
}

pub(super) async fn is_official(
    db: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
    code: &str,
) -> Result<bool, String> {
    store::projects::onboarding_status(db, project_id, code)
        .await
        .map(|status| status == store::projects::OnboardingStatus::Official)
}

pub(super) async fn load(
    db: &store::application_store::ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    project: uuid::Uuid,
    draft: Option<&str>,
) -> Result<Pitch, String> {
    let Some(code) = draft.and_then(super::notations::draft_code) else {
        return Ok(Pitch::default());
    };
    let Some(template) = store::templates::resolve_exact(db, Some(project), &code)
        .await
        .map_err(|e| e.to_string())?
    else {
        return Ok(Pitch::default());
    };
    let published = store::templates::body(db, storage, &template)
        .await
        .map_err(|e| e.to_string())?;
    let mut pitch = authored_pitch(&published);
    pitch.fees = read_onboarding_fees(db, storage, project).await?;
    Ok(pitch)
}

async fn read_onboarding_fees(
    db: &store::application_store::ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    project: uuid::Uuid,
) -> Result<Vec<SectionRow>, String> {
    if let Some(notation) = store::notations::live_onboarding(db, project)
        .await
        .map_err(|e| e.to_string())?
    {
        let body = store::notations::pinned_body(db, storage, &notation)
            .await
            .map_err(|e| e.to_string())?;
        let projection =
            workflows::notation_session::render_answer_projection(db, Some(storage), notation.id)
                .await
                .map_err(|e| e.to_string())?;
        return Ok(fee_terms(&body, &projection.confirmed_primitive_values()));
    }

    let templates = store::templates::list_for_project(db, project)
        .await
        .map_err(|e| e.to_string())?;
    let mut onboarding = templates
        .iter()
        .filter(|template| store::projects::template_opens_a_matter(template.kind.as_deref()));
    match (onboarding.next(), onboarding.next()) {
        (Some(template), None) => {
            let body = store::templates::body(db, storage, template)
                .await
                .map_err(|e| e.to_string())?;
            Ok(fee_terms(&body, &BTreeMap::default()))
        }
        _ => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authored_pitch_does_not_take_fee_terms_from_the_pitch_draft() {
        let pitch = authored_pitch("## Recommendation\n\nReview the claim.\n\n### Claim: Contract\n\nAuthority: Sample section 2\n\nExposure: 100–200\n\n## Fees\n\nUnverified amount.\n\n## Next steps\n\nProvide the agreement.");
        assert_eq!(pitch.headline[0].label, "Review the claim.");
        assert_eq!(pitch.claims[0].label, "Contract");
        assert_eq!(pitch.claims[0].detail, "Authority: Sample section 2");
        assert_eq!(pitch.claims[0].status, "100–200");
        assert_eq!(pitch.decisions[0].label, "Provide the agreement.");
        assert!(pitch.fees.is_empty());
    }

    #[test]
    fn fee_summary_reads_only_resolved_onboarding_fee_sections() {
        let source = "## I. Scope\n\nPrivate scope.\n\n## II. Fees\n\nThe flat fee is {{custom_usd__fee}}.\n\n## III. Conflicts\n\nOther discussion.";
        assert!(fee_terms(source, &BTreeMap::new()).is_empty());
        let terms = fee_terms(
            source,
            &BTreeMap::from([("custom_usd__fee".into(), "250".into())]),
        );
        assert_eq!(terms[0].detail.trim(), "The flat fee is $250.");
    }

    #[cfg(feature = "server")]
    async fn file_draft(
        db: &store::application_store::ApplicationStore,
        storage: &Arc<dyn cloud::StorageService>,
        project: uuid::Uuid,
        code: &str,
        kind: Option<&str>,
        text: &str,
    ) -> uuid::Uuid {
        let asset_id = store::assets::ingest_content(db, storage, text.as_bytes(), "text/markdown")
            .await
            .unwrap();
        store::templates::save_version(
            db,
            Some(project),
            code,
            store::templates::Version {
                title: code.into(),
                respondent_type: "person".into(),
                asset_id: Some(asset_id),
                form_code: None,
                kind: kind.map(str::to_owned),
                source_commit_sha: Some("synthetic-draft-commit".into()),
            },
        )
        .await
        .unwrap()
        .into_model()
        .id
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn authored_pitch_uses_the_pinned_onboarding_terms_and_verified_execution() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let storage: Arc<dyn cloud::StorageService> =
                Arc::new(store::test_support::MemoryStorage::default());
            let project = store::test_support::seed_project(&db, "Synthetic pitch").await;
            let person = store::test_support::dri_person(&db).await;
            let draft = Some("drafts/synthetic-pitch.md");
            assert!(load(&db, &storage, project.id, None).await.unwrap().headline.is_empty());
            assert!(load(&db, &storage, project.id, draft).await.unwrap().headline.is_empty());
            assert!(!is_official(&db, project.id, &project.code).await.unwrap());

            file_draft(&db, &storage, project.id, "synthetic-pitch", None,
                "## Recommendation\n\nReview the agreement.\n\n## Fees\n\nThe pitch offers no fee terms.").await;
            let pitch = load(&db, &storage, project.id, draft).await.unwrap();
            assert_eq!(pitch.headline[0].label, "Review the agreement.");
            assert!(pitch.fees.is_empty());

            let fee = file_draft(&db, &storage, project.id, "synthetic-engagement", Some("onboarding"),
                "## Fees\n\nThe flat fee is {{custom_text__pitch_fee}}.\n\nThe consultation is included.").await;
            let fallback = load(&db, &storage, project.id, draft).await.unwrap();
            assert!(fallback.fees.is_empty(), "an unresolved placeholder is not a fee quote");
            let run = store::notations::create(
                &db, &store::notations::NewNotation::new(fee, person, project.id, "BEGIN"),
            ).await.unwrap();
            let state = "custom_text__pitch_fee";
            let question = store::questions::find_or_create(
                &db, &store::questions::NewQuestion::new(state, "Flat fee", "text"),
            ).await.unwrap();
            let proposal = store::answers::NewAnswer::new(question.id, person, store::answers::primitive("900"))
                .in_notation(run.id, state)
                .authored_by(store::answers::SOURCE_EXTRACTED, None);
            store::answers::record(&db, &proposal).await.unwrap();
            assert!(load(&db, &storage, project.id, draft).await.unwrap().fees.is_empty());
            let confirmed = store::answers::NewAnswer::new(question.id, person, store::answers::primitive("250"))
                .in_notation(run.id, state);
            store::answers::record(&db, &confirmed).await.unwrap();
            file_draft(&db, &storage, project.id, "synthetic-engagement", Some("onboarding"),
                "## Fees\n\nNew quote for future runs.").await;
            let pitch = load(&db, &storage, project.id, draft).await.unwrap();
            assert_eq!(pitch.fees[0].detail, "The flat fee is 250.\n\nThe consultation is included.");

            let provider = store::signatures::SignatureProvider::DocuSign;
            let envelope = uuid::Uuid::new_v4().to_string();
            store::signatures::record_request(&db, run.id, provider, &envelope).await.unwrap();
            assert!(!is_official(&db, project.id, &project.code).await.unwrap());
            assert!(store::signatures::stamp_signed(
                &db, provider, &envelope, "2026-01-01T00:00:00Z",
            ).await.unwrap());
            assert!(is_official(&db, project.id, &project.code).await.unwrap());
        }).await;
    }

    /// A Draft or onboarding Template whose wording cannot be read refuses the pitch rather than showing it
    /// without its fees.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn an_unreadable_draft_or_fee_source_refuses_the_pitch() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let storage: Arc<dyn cloud::StorageService> =
                Arc::new(store::test_support::MemoryStorage::default());
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let project = store::test_support::seed_project(&db, "Synthetic pitch").await;
            let person = store::test_support::dri_person(&db).await;
            let draft = Some("drafts/synthetic-pitch.md");
            for table in ["template", "notation"] {
                file_draft(
                    &db,
                    &storage,
                    project.id,
                    "synthetic-pitch",
                    None,
                    "## Recommendation\n\nReview.",
                )
                .await;
                store::test_support::hide_table(&pg, table).await;
                assert!(load(&db, &storage, project.id, draft).await.is_err());
                store::test_support::restore_table(&pg, table).await;
            }

            // Nor does it omit a read of the fee source the matter's own notation pins.
            let fee = file_draft(
                &db,
                &storage,
                project.id,
                "synthetic-fees",
                Some("onboarding"),
                "## Fees\n\nThe flat fee is $250.",
            )
            .await;
            let run = store::notations::create(
                &db,
                &store::notations::NewNotation::new(fee, person, project.id, "BEGIN"),
            )
            .await
            .unwrap();
            let id = project.id;
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let storage = storage.clone();
                Box::pin(async move { load(&db, &storage, id, draft).await.is_err() })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
            sqlx::query("DELETE FROM notation WHERE id = $1")
                .bind(run.id)
                .execute(pg.pool())
                .await
                .unwrap();
            // Without a live onboarding notation the fees come from the matter's one onboarding template.
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let storage = storage.clone();
                Box::pin(async move { load(&db, &storage, id, draft).await.is_err() })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
            sqlx::query("DELETE FROM template WHERE id = $1")
                .bind(fee)
                .execute(pg.pool())
                .await
                .unwrap();

            let unread = store::test_support::seed_unpinned_project_template(
                &db,
                project.id,
                "synthetic-engagement",
                "Unread engagement",
                "person",
                Some("onboarding"),
            )
            .await;
            assert!(load(&db, &storage, project.id, draft).await.is_err());
            store::notations::create(
                &db,
                &store::notations::NewNotation::new(unread.id, person, project.id, "BEGIN"),
            )
            .await
            .unwrap();
            assert!(load(&db, &storage, project.id, draft).await.is_err());

            store::test_support::seed_unpinned_project_template(
                &db,
                project.id,
                "synthetic-unread-pitch",
                "Unread pitch",
                "person",
                None,
            )
            .await;
            let unread_pitch = Some("drafts/synthetic-unread-pitch.md");
            assert!(load(&db, &storage, project.id, unread_pitch).await.is_err());
        })
        .await;
    }
}
