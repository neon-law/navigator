//! Associate an accepted Provider copy with its own court case and Docket Entry.

use chrono::NaiveDate;
use serde::Serialize;
use store::{assets, cases, cm_ecf_stamp, documents, efiling_transactions};
use uuid::Uuid;

use crate::api::{ApiError, ApiState};

#[derive(Serialize)]
#[serde(rename_all = "snake_case", tag = "outcome")]
pub(super) enum Link {
    Linked {
        entry_id: Uuid,
        number_pending: bool,
    },
    NeedsReview {
        reason: &'static str,
    },
}

fn review(reason: &'static str) -> Link {
    Link::NeedsReview { reason }
}

fn describe(entry: &cases::DocketEntry) -> Link {
    Link::Linked {
        entry_id: entry.id,
        number_pending: entry.entry_number.is_none(),
    }
}

fn filing_evidence(
    bytes: &[u8],
    case: &str,
    filed_on: &str,
) -> Result<Option<cm_ecf_stamp::CmEcfStamp>, &'static str> {
    pdf::validate_pdf(bytes).map_err(|_| "the linked court copy fails PDF validation")?;
    let text = pdf::passage::read_text(bytes).map_err(|_| "the court copy has no readable text")?;
    if let Some(stamp) = crate::docket_api::court_stamp(bytes, &text) {
        // Chrono's four-digit format also accepts two digits as an absolute year.
        let date = ["%m/%d/%y", "%m/%d/%Y"]
            .iter()
            .find_map(|format| NaiveDate::parse_from_str(&stamp.filed_on, format).ok());
        if !cases::same_docket_number(&stamp.case_number, case)
            || date.map(|date| date.to_string()).as_deref() != Some(filed_on)
        {
            return Err("the court stamp contradicts the recorded case or filing date");
        }
        return Ok(Some(stamp));
    }
    if text.split_whitespace().any(|word| {
        word.trim_matches([':', ',', '.', '(', ')'])
            .eq_ignore_ascii_case(case)
    }) {
        Ok(None)
    } else {
        Err("the linked court copy does not identify the recorded case")
    }
}

async fn verify_copy(
    state: &ApiState,
    filing: &efiling_transactions::EfilingTransaction,
    asset: &assets::Asset,
    filed_on: &str,
) -> Result<Result<Option<cm_ecf_stamp::CmEcfStamp>, &'static str>, ApiError> {
    if asset.project_id != Some(filing.project_id)
        || asset.deleted_at.is_some()
        || asset.kind.as_deref() != Some("filing")
        || asset.content_type != "application/pdf"
    {
        return Ok(Err(
            "the conformed copy is not an active filing PDF on this Project",
        ));
    }
    let object = state
        .storage
        .get(&asset.storage_key)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    if !documents::verify_independent_copy(&asset.sha256_hex, &object.bytes) {
        return Ok(Err("the filed copy does not match its stored revision"));
    }
    Ok(filing_evidence(
        &object.bytes,
        &filing.case_number,
        filed_on,
    ))
}

pub(super) async fn link(
    state: &ApiState,
    filing: &efiling_transactions::EfilingTransaction,
    actor: Uuid,
) -> Result<Link, ApiError> {
    let (Some(asset), Some(filed_on)) = (filing.conformed_document_id, filing.filed_on.as_deref())
    else {
        return Ok(review("pair the stamped copy and confirm the filed date"));
    };
    if filing.needs_entered_order {
        return Ok(review(
            "obtain the entered order before linking the court copy",
        ));
    }
    let db = &state.application_store;
    let case_rows = cases::for_project(db, filing.project_id)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    let mut matches = case_rows.iter().filter(|case| {
        case.docket_number
            .as_deref()
            .is_some_and(|number| cases::same_docket_number(number, &filing.case_number))
    });
    let Some(case) = matches.next().filter(|_| matches.next().is_none()) else {
        return Ok(review("verify the unique court case for this filing"));
    };
    if case.forum.as_deref().is_some_and(|forum| {
        !forum.trim().is_empty()
            && !filing.court.trim().is_empty()
            && !forum.trim().eq_ignore_ascii_case(filing.court.trim())
    }) {
        return Ok(review(
            "the filing names a different court than the matching case",
        ));
    }
    let Some(copy) = assets::find_by_id(db, asset)
        .await
        .map_err(ApiError::Asset)?
    else {
        return Ok(review("the conformed copy no longer resolves"));
    };
    let stamp = match verify_copy(state, filing, &copy, filed_on).await? {
        Ok(stamp) => stamp,
        Err(reason) => return Ok(review(reason)),
    };
    let entries = cases::docket(db, case.id)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    let existing = entries
        .iter()
        .find(|entry| entry.document_asset_id == Some(asset));
    let already_linked = existing.is_some();
    if let Some(entry) = existing {
        if stamp
            .as_ref()
            .is_none_or(|stamp| entry.entry_number.as_deref() == Some(stamp.entry_number.as_str()))
        {
            return Ok(describe(entry));
        }
        if entry.entry_number.is_some() {
            return Ok(review(
                "the court stamp differs from the linked Docket Entry number",
            ));
        }
    }
    let fallback_title = copy
        .description
        .as_deref()
        .or(copy.filename.as_deref())
        .unwrap_or("Conformed filing");
    let new = cases::NewDocketEntry {
        case_id: case.id,
        entry_number: stamp.as_ref().map(|stamp| stamp.entry_number.as_str()),
        kind: existing
            .and_then(|entry| cases::EntryKind::parse(&entry.kind))
            .unwrap_or(cases::EntryKind::Other),
        title: existing.map_or(fallback_title, |entry| entry.title.as_str()),
        party: existing.and_then(|entry| entry.party.as_deref()),
        filed_or_served_on: existing
            .and_then(|entry| entry.filed_or_served_on.as_deref())
            .or(Some(filed_on)),
        scheduled_on: existing.and_then(|entry| entry.scheduled_on),
        supersedes: None,
        document_asset_id: Some(asset),
        notation_id: None,
    };
    let entry = if new.entry_number.is_some() {
        cases::ensure_entry(db, &new).await
    } else {
        cases::record_requested_entry(db, &new, filing.id, actor).await
    }
    .map_err(|error| ApiError::Db(error.to_string()))?;
    if entry.document_asset_id != Some(asset) {
        return Ok(review(
            "another copy already occupies the related Docket Entry",
        ));
    }
    let entry = crate::docket_api::capture_stamp(state, filing.project_id, entry).await?;
    if !already_linked {
        crate::docket_api::share_verified_court_copy(state, filing.project_id, &entry, true)
            .await?;
    }
    Ok(describe(&entry))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_copy_requires_the_matching_case_and_filed_date() {
        let stamped = pdf::render("Case SAMPLE-42 Document 17 Filed 12/04/26 Page 1 of 1").unwrap();
        let stamp = filing_evidence(&stamped, "SAMPLE-42", "2026-12-04")
            .unwrap()
            .unwrap();
        assert_eq!(stamp.entry_number, "17");
        assert!(filing_evidence(&stamped, "SAMPLE-43", "2026-12-04").is_err());
        assert!(filing_evidence(&stamped, "SAMPLE-42", "2026-12-05").is_err());
        let long_year =
            pdf::render("Case SAMPLE-42 Document 17 Filed 12/04/2026 Page 1 of 1").unwrap();
        assert_eq!(
            filing_evidence(&long_year, "SAMPLE-42", "2026-12-04")
                .unwrap()
                .unwrap()
                .entry_number,
            "17"
        );
        let unnumbered = pdf::render("Court filing for case SAMPLE-42").unwrap();
        assert!(filing_evidence(&unnumbered, "SAMPLE-42", "2026-12-04")
            .unwrap()
            .is_none());
        assert_eq!(
            filing_evidence(&unnumbered, "SAMPLE-43", "2026-12-04").err(),
            Some("the linked court copy does not identify the recorded case")
        );
    }
    /// A court copy is linked once every record it depends on was read and
    /// written. Until then each failure is an error, and a contradiction asks
    /// for review.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_court_copy_links_only_when_every_record_it_needs_is_read_and_written() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Court copy matter",
                "court-copy@example.test",
            )
            .await;
            let actor = session.person_id.unwrap();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let case = cases::open_case(
                &db,
                &cases::NewCase {
                    project_id: project.id,
                    caption: "Synthetic case",
                    forum: None,
                    jurisdiction: None,
                    docket_number: Some("SAMPLE-42"),
                    judge: None,
                    posture: "unknown",
                },
            )
            .await
            .unwrap();
            let file = async |filename: &str, text: &str| {
                documents::ingest_bytes(
                    &db,
                    &state.storage,
                    &documents::IngestArgs {
                        project_id: project.id,
                        source: "upload",
                        filename,
                        kind: "filing",
                        content_type: "application/pdf",
                        description: None,
                        visibility: documents::visibility::INTERNAL,
                        secondary_storage_key: None,
                    },
                    &pdf::render(text).unwrap(),
                )
                .await
                .unwrap()
            };
            let copy = file(
                "2026.12.04_synthetic-filing.pdf",
                "Case SAMPLE-42 Document 17 Filed 12/04/26 Page 1 of 1",
            )
            .await;
            let filing =
                |filed_on: &str, document: Uuid| -> efiling_transactions::EfilingTransaction {
                    serde_json::from_value(serde_json::json!({
                        "id": Uuid::new_v4(), "project_id": project.id, "transaction_id": "sample",
                        "efsp": "sample", "court": "Synthetic Court", "case_number": "SAMPLE-42",
                        "submitted_document_id": null, "status": "accepted", "filed_on": filed_on,
                        "accepted_on": null, "conformed_document_id": document,
                        "needs_entered_order": false, "note": "",
                        "inserted_at": "2026-12-04T00:00:00Z", "updated_at": "2026-12-04T00:00:00Z",
                    }))
                    .unwrap()
                };
            let reason = |link: Link| serde_json::to_value(link).unwrap()["reason"].clone();
            let gone = link(&state, &filing("2026-12-04", Uuid::new_v4()), actor).await;
            assert_eq!(
                reason(gone.unwrap()),
                "the conformed copy no longer resolves"
            );
            let late = link(&state, &filing("2026-12-05", copy.asset_id), actor).await;
            assert_eq!(
                reason(late.unwrap()),
                "the court stamp contradicts the recorded case or filing date"
            );
            let mut unstored = state.clone();
            unstored.storage = std::sync::Arc::new(store::test_support::MemoryStorage::default());
            let unread = link(&unstored, &filing("2026-12-04", copy.asset_id), actor).await;
            assert!(matches!(unread, Err(ApiError::Db(_))));

            let mut unpaired = filing("2026-12-04", copy.asset_id);
            unpaired.conformed_document_id = None;
            assert_eq!(
                reason(link(&state, &unpaired, actor).await.unwrap()),
                "pair the stamped copy and confirm the filed date"
            );
            let mut unentered = filing("2026-12-04", copy.asset_id);
            unentered.needs_entered_order = true;
            assert_eq!(
                reason(link(&state, &unentered, actor).await.unwrap()),
                "obtain the entered order before linking the court copy"
            );

            // A lawyer already filed this copy under an unnumbered entry; the
            // stamp numbers it and keeps the lawyer's words.
            cases::record_entry(
                &db,
                &cases::NewDocketEntry {
                    case_id: case.id,
                    entry_number: None,
                    kind: cases::EntryKind::Motion,
                    title: "Synthetic motion",
                    party: Some("Plaintiff"),
                    filed_or_served_on: Some("2026-12-04"),
                    scheduled_on: None,
                    supersedes: None,
                    document_asset_id: Some(copy.asset_id),
                    notation_id: None,
                },
            )
            .await
            .unwrap();
            let accepted = filing("2026-12-04", copy.asset_id);
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let mut state = state.clone();
                state.application_store = db;
                let accepted = accepted.clone();
                Box::pin(async move { link(&state, &accepted, actor).await.is_err() })
            })
            .await;
            assert_eq!(unreported, [""; 0]);
            let entries = cases::docket(&db, case.id).await.unwrap();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].entry_number.as_deref(), Some("17"));
            assert_eq!(entries[0].title, "Synthetic motion");
            assert_eq!(entries[0].party.as_deref(), Some("Plaintiff"));

            // A copy with no court number gets an entry of its own, and a
            // second copy of a numbered entry never displaces the first.
            let plain = file(
                "2026.12.04_synthetic-notice.pdf",
                "Court filing for case SAMPLE-42",
            )
            .await;
            let linked = link(&state, &filing("2026-12-04", plain.asset_id), actor).await;
            assert!(matches!(
                linked,
                Ok(Link::Linked {
                    number_pending: true,
                    ..
                })
            ));
            let entries = cases::docket(&db, case.id).await.unwrap();
            assert!(entries
                .iter()
                .any(|entry| entry.document_asset_id == Some(plain.asset_id)));
            let second = file(
                "2026.12.04_synthetic-duplicate.pdf",
                "Case SAMPLE-42 Document 17 Filed 12/04/26 Page 1 of 1. Second copy.",
            )
            .await;
            let occupied = link(&state, &filing("2026-12-04", second.asset_id), actor).await;
            assert_eq!(
                reason(occupied.unwrap()),
                "another copy already occupies the related Docket Entry"
            );

            // A linked copy whose Docket Entry has no number yet takes the court stamp's.
            sqlx::query("UPDATE case_docket_entry SET entry_number=NULL WHERE entry_number='17'")
                .execute(pg.pool())
                .await
                .unwrap();
            let numbered = link(&state, &accepted, actor).await;
            assert!(matches!(
                numbered,
                Ok(Link::Linked {
                    number_pending: false,
                    ..
                })
            ));

            // A record that contradicts the filing is left for a lawyer.
            for (contradiction, expected) in [
                (
                    "UPDATE case_docket_entry SET entry_number='18' WHERE entry_number='17'",
                    "the court stamp differs from the linked Docket Entry number",
                ),
                (
                    "UPDATE \"case\" SET forum='Another Synthetic Court'",
                    "the filing names a different court than the matching case",
                ),
                (
                    "UPDATE \"case\" SET docket_number=NULL",
                    "verify the unique court case for this filing",
                ),
            ] {
                sqlx::query(contradiction).execute(pg.pool()).await.unwrap();
                let held = link(&state, &accepted, actor).await.unwrap();
                assert_eq!(reason(held), expected);
            }
        })
        .await;
    }
}
