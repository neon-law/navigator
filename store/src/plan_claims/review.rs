//! The lawyer's check of one Legal Plan Claim before submission (LAW-662).
//!
//! The review reads the claim, the Project's other claims, its recorded
//! time, its court record, and the packet facts. It writes nothing. The
//! lawyer accepts the provider's terms, certifies, signs, and submits.
use serde::Serialize;
use sqlx::Row;

use super::{Authorization, ClaimError, ClaimState, Service, Stage, Uuid};
use crate::{claim_packets, postgres::PostgresDb};
use chrono::{NaiveDate, Utc};

/// Steps the review leaves to the lawyer in the provider's own form.
pub const LAWYER_STEPS: [&str; 4] = [
    "accept the provider's terms",
    "certify the claim",
    "sign",
    "submit",
];

/// The verified fee terms, by shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum Fee {
    FixedFee {
        reference: String,
        cents: i32,
    },
    CappedHours {
        reference: String,
        rate_cents_per_hour: i32,
        covered_minutes: i32,
        pending_minutes: i32,
        /// Confirmed minutes beyond the cap, which the plan does not pay.
        minutes_over_cap: i32,
    },
    Unverified,
}

/// Recorded time against the minutes the claim states.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TimeCheck {
    /// The minutes on the claim, from linked Time Entries or the lawyer's attestation.
    pub confirmed_minutes: Option<i32>,
    /// `time_entries` when the claim links Time Entries, else `attested`.
    pub source: &'static str,
    /// Unbilled Time Entries on or before completion that no other claim uses.
    pub itemized_minutes: i64,
    pub itemized_entries: usize,
    /// Confirmed minus itemized, when the two differ.
    pub difference_minutes: Option<i64>,
}

/// Another claim on the Project's plan case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PriorClaim {
    pub id: Uuid,
    pub benefit: String,
    pub performed_on: NaiveDate,
    pub stage: Stage,
    pub provider_reference: Option<String>,
    /// The same benefit and completion date, or a shared Time Entry.
    pub duplicate: bool,
}

/// The court record for a case that proceeds by complaint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CourtRecord {
    /// The verified case number from the Project's caption.
    pub case_number: Option<String>,
    pub court: Option<String>,
    /// The earliest court-stamped filing on the Project.
    pub stamped_filing: Option<Uuid>,
    pub stamped_filing_name: Option<String>,
}

/// How the case began, as the lawyer states it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Citation {
    /// The lawyer gave no charging document; the review does not guess.
    NotStated,
    Cited {
        number: String,
    },
    /// No separate citation exists: the case proceeds by complaint.
    NoneByComplaint {
        court_record: CourtRecord,
    },
}

/// One field the provider's form takes, with its value when known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Prefill {
    pub field: &'static str,
    pub value: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Review {
    pub claim_id: Uuid,
    pub plan: String,
    pub plan_case_number: String,
    pub matter: String,
    pub service: Service,
    pub benefit: String,
    pub completed_on: NaiveDate,
    pub stage: Stage,
    pub fee: Fee,
    pub verified_cents: Option<i64>,
    pub time: TimeCheck,
    pub prior_claims: Vec<PriorClaim>,
    pub citation: Citation,
    pub prefill: Vec<Prefill>,
    pub file_with: Option<String>,
    pub evidence_ready: Vec<String>,
    /// Required facts or documents still missing.
    pub needs_evidence: Vec<String>,
    /// What the provider may refuse that the review cannot check.
    pub provider_checks: Vec<String>,
    pub ready: bool,
    pub lawyer_steps: [&'static str; 4],
}

/// What the lawyer states about how the case began.
#[derive(Debug, Clone, Default)]
pub struct CaseStart {
    pub citation: Option<String>,
    pub by_complaint: bool,
}

pub(super) struct Facts<'a> {
    pub id: Uuid,
    pub plan: &'a str,
    pub plan_case_number: &'a str,
    pub state: &'a ClaimState,
    pub others: &'a [(Uuid, ClaimState)],
    pub itemized: (i64, usize),
    pub court: CourtRecord,
    pub start: CaseStart,
    pub packet: &'a claim_packets::ClaimPacket,
}

fn fee(state: &ClaimState) -> Fee {
    match &state.work.authorization {
        None => Fee::Unverified,
        Some(Authorization::FixedFee { reference, cents }) => Fee::FixedFee {
            reference: reference.clone(),
            cents: *cents,
        },
        Some(Authorization::CappedHours {
            reference,
            rate_cents_per_hour,
            covered_minutes,
            pending_minutes,
        }) => Fee::CappedHours {
            reference: reference.clone(),
            rate_cents_per_hour: *rate_cents_per_hour,
            covered_minutes: *covered_minutes,
            pending_minutes: *pending_minutes,
            minutes_over_cap: state
                .work
                .attorney_minutes
                .map_or(0, |minutes| (minutes - covered_minutes).max(0)),
        },
    }
}

fn dollars(cents: i64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

/// Assemble the review from gathered facts. Pure, so each shape is testable.
#[allow(clippy::too_many_lines)] // One pass names every check the lawyer reads.
pub(super) fn assess(facts: Facts<'_>) -> Result<Review, ClaimError> {
    let Facts {
        id,
        plan,
        plan_case_number,
        state,
        others,
        itemized,
        court,
        start,
        packet,
    } = facts;
    let work = &state.work;
    let verified_cents = work.estimate()?;
    let mut needs = Vec::new();
    let fee = fee(state);
    if fee == Fee::Unverified {
        needs.push("verified fee terms: a fixed fee or capped hourly authorization".to_owned());
    }
    if work.attorney_minutes.is_none() {
        needs.push("actual attorney minutes or linked Time Entries".to_owned());
    }
    let source = if work.time_entry_ids.is_empty() {
        "attested"
    } else {
        "time_entries"
    };
    let difference = work
        .attorney_minutes
        .filter(|_| source == "attested")
        .map(|confirmed| i64::from(confirmed) - itemized.0)
        .filter(|difference| *difference != 0);
    let prior_claims: Vec<PriorClaim> = others
        .iter()
        .map(|(other_id, other)| PriorClaim {
            id: *other_id,
            benefit: other.work.benefit.clone(),
            performed_on: other.work.performed_on,
            stage: other.stage,
            provider_reference: other.provider_reference.clone(),
            duplicate: (other.work.benefit.eq_ignore_ascii_case(&work.benefit)
                && other.work.performed_on == work.performed_on)
                || other
                    .work
                    .time_entry_ids
                    .iter()
                    .any(|entry| work.time_entry_ids.contains(entry)),
        })
        .collect();
    let duplicates = prior_claims.iter().filter(|claim| claim.duplicate).count();
    if duplicates > 0 {
        needs.push(format!(
            "confirm this is not a duplicate of {duplicates} other claim(s) for the same work"
        ));
    }
    let mut provider_checks = Vec::new();
    let mut evidence_ready: Vec<String> = packet
        .proofs
        .iter()
        .map(|proof| proof.filename.clone())
        .collect();
    needs.extend(
        packet
            .missing_proof
            .iter()
            .map(|proof| format!("{proof:?} proof filed on the Project")),
    );
    let citation = match start {
        CaseStart {
            citation: Some(number),
            by_complaint: false,
        } => Citation::Cited { number },
        CaseStart {
            by_complaint: true, ..
        } => {
            if court.case_number.is_none() {
                needs.push("the verified court case number on the Project caption".to_owned());
            }
            match &court.stamped_filing_name {
                Some(name) => evidence_ready.push(name.clone()),
                None => needs.push("the court-stamped complaint filed on the Project".to_owned()),
            }
            provider_checks.push(
                "The case has no citation number. If the provider's form requires one, stop \
                 and ask the provider what it accepts; never enter the court case number as a \
                 citation number."
                    .to_owned(),
            );
            Citation::NoneByComplaint {
                court_record: court,
            }
        }
        CaseStart { .. } => Citation::NotStated,
    };
    if packet.member_id.is_none() {
        needs.push("the plan member ID on the Project".to_owned());
    }
    if state.stage != Stage::Completed && state.stage != Stage::Prepared {
        needs.push(format!(
            "the claim is already {:?}; record a correction instead",
            state.stage
        ));
    }
    let amount = verified_cents.map(dollars);
    let prefill = vec![
        Prefill {
            field: "member_name",
            value: packet.member_name.clone(),
        },
        Prefill {
            field: "member_id",
            value: packet.member_id.clone(),
        },
        Prefill {
            field: "case_number",
            value: Some(plan_case_number.to_owned()),
        },
        Prefill {
            field: "benefit_code",
            value: Some(work.benefit.clone()),
        },
        Prefill {
            field: "completed_on",
            value: Some(work.performed_on.to_string()),
        },
        Prefill {
            field: "attorney_minutes",
            value: work.attorney_minutes.map(|minutes| minutes.to_string()),
        },
        Prefill {
            field: "claim_amount",
            value: amount,
        },
        Prefill {
            field: "attorney_name",
            value: packet.responsible_lawyer.clone(),
        },
    ];
    Ok(Review {
        claim_id: id,
        plan: plan.to_owned(),
        plan_case_number: plan_case_number.to_owned(),
        matter: packet.matter_code.clone(),
        service: work.service,
        benefit: work.benefit.clone(),
        completed_on: work.performed_on,
        stage: state.stage,
        fee,
        verified_cents,
        time: TimeCheck {
            confirmed_minutes: work.attorney_minutes,
            source,
            itemized_minutes: itemized.0,
            itemized_entries: itemized.1,
            difference_minutes: difference,
        },
        prior_claims,
        citation,
        prefill,
        file_with: packet.file_with.clone(),
        evidence_ready,
        ready: needs.is_empty() && verified_cents.is_some(),
        needs_evidence: needs,
        provider_checks,
        lawyer_steps: LAWYER_STEPS,
    })
}

/// Review one claim on `project` before the lawyer submits it.
///
/// # Errors
/// [`ClaimError::NotFound`] outside the Project and Firm; a database failure.
pub async fn review(
    pg: &PostgresDb,
    project: Uuid,
    firm: Uuid,
    claim: Uuid,
    start: CaseStart,
) -> Result<Review, ClaimError> {
    let packet = claim_packets::read(pg, project, firm, claim).await?;
    let mut connection = pg.pool().acquire().await?;
    let rows = super::claim_rows(&mut connection, project, firm).await?;
    let ((id, _, _, plan_case_number, state), plan) = rows
        .iter()
        .find(|((id, ..), _)| *id == claim)
        .ok_or(ClaimError::NotFound)?;
    let others: Vec<(Uuid, ClaimState)> = rows
        .iter()
        .filter(|((other, _, _, case, _), _)| other != id && case == plan_case_number)
        .map(|((other, .., state), _)| (*other, state.0.clone()))
        .collect();
    let today = Utc::now().date_naive();
    let itemized: (i64, i64) = if state.work.time_entry_ids.is_empty() {
        sqlx::query_as(
            "SELECT coalesce(sum(t.minutes),0)::bigint, count(*) FROM time_entry t
             WHERE t.project_id=$1 AND t.performed_on <= least($2,$3)
               AND t.billing_status='unbilled'
               AND NOT EXISTS (SELECT 1 FROM legal_plan_claim c WHERE c.project_id=$1
                   AND (c.state->'work'->'time_entry_ids') ? t.id::text)",
        )
        .bind(project)
        .bind(state.work.performed_on)
        .bind(today)
        .fetch_one(&mut *connection)
        .await?
    } else {
        sqlx::query_as(
            "SELECT coalesce(sum(minutes),0)::bigint, count(*) FROM time_entry
             WHERE project_id=$1 AND id=ANY($2)",
        )
        .bind(project)
        .bind(&state.work.time_entry_ids)
        .fetch_one(&mut *connection)
        .await?
    };
    let court = court_record(&mut connection, project).await?;
    assess(Facts {
        id: *id,
        plan,
        plan_case_number,
        state,
        others: &others,
        itemized: (itemized.0, usize::try_from(itemized.1).unwrap_or_default()),
        court,
        start,
        packet: &packet,
    })
}

async fn court_record(
    connection: &mut sqlx::PgConnection,
    project: Uuid,
) -> Result<CourtRecord, sqlx::Error> {
    let caption = sqlx::query("SELECT case_number, court FROM matter_caption WHERE project_id=$1")
        .bind(project)
        .fetch_optional(&mut *connection)
        .await?;
    let stamped = sqlx::query(
        "SELECT a.id, coalesce(a.slug,a.filename) AS name FROM efiling_transactions e
         JOIN asset a ON a.id=e.conformed_document_id
         WHERE e.project_id=$1 AND a.project_id=$1 AND a.deleted_at IS NULL
         ORDER BY e.inserted_at, e.id LIMIT 1",
    )
    .bind(project)
    .fetch_optional(&mut *connection)
    .await?;
    Ok(CourtRecord {
        case_number: caption
            .as_ref()
            .map(|row| row.try_get::<String, _>("case_number"))
            .transpose()?
            .filter(|number| !number.trim().is_empty()),
        court: caption
            .as_ref()
            .map(|row| row.try_get::<Vec<String>, _>("court"))
            .transpose()?
            .map(|court| court.join(", "))
            .filter(|court| !court.is_empty()),
        stamped_filing: stamped.as_ref().map(|row| row.try_get("id")).transpose()?,
        stamped_filing_name: stamped
            .as_ref()
            .map(|row| row.try_get::<Option<String>, _>("name"))
            .transpose()?
            .flatten(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan_claims::Work;

    fn packet() -> claim_packets::ClaimPacket {
        claim_packets::ClaimPacket {
            claim_id: Uuid::nil(),
            claim_stage: "completed",
            plan_name: "ARAG".into(),
            form_title: "ARAG claim form".into(),
            filing: None,
            file_with: Some("https://claims.example.test/".into()),
            filer: None,
            subject: None,
            firm_name: "Example Practice PC".into(),
            billing_entity: None,
            matter: "Synthetic matter".into(),
            matter_code: "synthetic-matter".into(),
            plan_case_number: "4900000-001".into(),
            member_id: Some("synthetic-member".into()),
            member_name: Some("Synthetic Member".into()),
            member_person_id: None,
            plan_type: None,
            responsible_lawyer: Some("Synthetic Lawyer".into()),
            service_kind: Service::AragRepresentation,
            service: "Representation",
            benefit: "SAMPLE".into(),
            first_service_on: "2026-11-01".parse().unwrap(),
            last_service_on: "2026-11-01".parse().unwrap(),
            lines: Vec::new(),
            attorney_minutes: None,
            rate_cents_per_hour: None,
            fixed_fee_cents: None,
            total_cents: None,
            covered_cents: None,
            member_share_cents: None,
            claimed_cents: None,
            proofs: Vec::new(),
            missing_proof: Vec::new(),
        }
    }

    fn state(minutes: Option<i32>, authorization: Option<Authorization>) -> ClaimState {
        ClaimState::new(Work {
            service: Service::AragRepresentation,
            benefit: "SAMPLE".into(),
            performed_on: "2026-11-01".parse().unwrap(),
            attorney_minutes: minutes,
            time_entry_ids: Vec::new(),
            authorization,
        })
    }

    fn run(
        state: &ClaimState,
        others: &[(Uuid, ClaimState)],
        itemized: (i64, usize),
        court: CourtRecord,
        start: CaseStart,
    ) -> Review {
        assess(Facts {
            id: Uuid::nil(),
            plan: "ARAG",
            plan_case_number: "4900000-001",
            state,
            others,
            itemized,
            court,
            start,
            packet: &packet(),
        })
        .unwrap()
    }

    #[test]
    fn a_flat_fee_is_ready_with_its_verified_amount_and_prefilled_fields() {
        let fixed = state(
            Some(30),
            Some(Authorization::FixedFee {
                reference: "sample-benefit".into(),
                cents: 8_000,
            }),
        );
        let review = run(
            &fixed,
            &[],
            (30, 1),
            CourtRecord::default(),
            CaseStart::default(),
        );
        assert!(review.ready, "{:?}", review.needs_evidence);
        assert_eq!(review.verified_cents, Some(8_000));
        assert!(matches!(review.fee, Fee::FixedFee { cents: 8_000, .. }));
        assert_eq!(review.time.difference_minutes, None);
        let amount = review
            .prefill
            .iter()
            .find(|field| field.field == "claim_amount");
        assert_eq!(amount.unwrap().value.as_deref(), Some("80.00"));
        assert_eq!(review.lawyer_steps, LAWYER_STEPS);
    }

    #[test]
    fn an_hourly_cap_pays_only_covered_minutes_and_flags_unitemized_time() {
        let capped = state(
            Some(300),
            Some(Authorization::CappedHours {
                reference: "sample-cap".into(),
                rate_cents_per_hour: 12_000,
                covered_minutes: 240,
                pending_minutes: 0,
            }),
        );
        let review = run(
            &capped,
            &[],
            (270, 4),
            CourtRecord::default(),
            CaseStart::default(),
        );
        assert_eq!(review.verified_cents, Some(48_000));
        assert!(matches!(
            review.fee,
            Fee::CappedHours {
                minutes_over_cap: 60,
                ..
            }
        ));
        assert_eq!(review.time.difference_minutes, Some(30));
        assert_eq!(review.time.source, "attested");
    }

    #[test]
    fn a_duplicate_claim_for_the_same_work_blocks_readiness() {
        let terms = Some(Authorization::FixedFee {
            reference: "sample-benefit".into(),
            cents: 8_000,
        });
        let current = state(Some(30), terms.clone());
        let mut earlier = state(Some(30), terms);
        earlier.stage = Stage::Submitted;
        earlier.provider_reference = Some("sample-claim".into());
        let review = run(
            &current,
            &[(Uuid::max(), earlier)],
            (30, 1),
            CourtRecord::default(),
            CaseStart::default(),
        );
        assert!(!review.ready);
        assert!(review.prior_claims[0].duplicate);
        assert!(review.needs_evidence[0].contains("duplicate"));

        // The same Time Entry on another day's claim is the same work too.
        let entry = Uuid::max();
        let mut current = current;
        current.work.time_entry_ids = vec![entry];
        let mut shared = current.clone();
        shared.work.performed_on = shared.work.performed_on.succ_opt().unwrap();
        let review = run(
            &current,
            &[(Uuid::max(), shared)],
            (30, 1),
            CourtRecord::default(),
            CaseStart::default(),
        );
        assert!(review.prior_claims[0].duplicate);
    }

    #[test]
    fn a_case_by_complaint_says_there_is_no_citation_and_asks_for_the_court_record() {
        let fixed = state(
            Some(30),
            Some(Authorization::FixedFee {
                reference: "sample-benefit".into(),
                cents: 8_000,
            }),
        );
        let by_complaint = CaseStart {
            citation: None,
            by_complaint: true,
        };
        let missing = run(
            &fixed,
            &[],
            (30, 1),
            CourtRecord::default(),
            by_complaint.clone(),
        );
        assert!(!missing.ready);
        assert!(missing
            .needs_evidence
            .iter()
            .any(|item| item.contains("court-stamped complaint")));
        assert!(missing.provider_checks[0].contains("never enter the court case number"));

        let record = CourtRecord {
            case_number: Some("SYN-CR-0001".into()),
            court: Some("Synthetic Justice Court".into()),
            stamped_filing: Some(Uuid::max()),
            stamped_filing_name: Some("2026.11.01_complaint_stamped.pdf".into()),
        };
        let review = run(&fixed, &[], (30, 1), record, by_complaint);
        assert!(review.ready, "{:?}", review.needs_evidence);
        assert!(matches!(review.citation, Citation::NoneByComplaint { .. }));
        assert!(review
            .evidence_ready
            .contains(&"2026.11.01_complaint_stamped.pdf".to_owned()));
    }

    #[test]
    fn unverified_terms_and_missing_time_are_named() {
        let review = run(
            &state(None, None),
            &[],
            (0, 0),
            CourtRecord::default(),
            CaseStart::default(),
        );
        assert!(!review.ready);
        assert_eq!(review.fee, Fee::Unverified);
        assert_eq!(review.needs_evidence.len(), 2);
    }
}
