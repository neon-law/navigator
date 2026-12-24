//! Recorded Firm-scoped conflict lookups before Project intake.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{postgres::PgRow, FromRow, Row};
use uuid::Uuid;

use crate::{application_store::ApplicationStore, firm_capability::FirmCapability, persons::Role};

const SOURCES: [&str; 6] = [
    "People",
    "Person mailbox aliases",
    "Entities",
    "Project participation",
    "Project References",
    "Relationship Log",
];

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub names: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub emails: Vec<String>,
}

#[derive(Serialize)]
pub struct Match {
    pub source: String,
    pub record_id: Uuid,
    pub subject_id: Uuid,
    pub name: String,
    pub project_id: Option<Uuid>,
    pub relationship: String,
    pub matched_by: &'static str,
    pub score: u8,
}

#[derive(Serialize)]
pub struct Report {
    pub id: Uuid,
    pub checked_at: DateTime<Utc>,
    pub sources: Vec<&'static str>,
    pub matches: Vec<Match>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub graph_findings: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the caller cannot screen conflicts for this Firm")]
    Forbidden,
    #[error("supply 1–32 names, aliases, or emails, each at most 256 characters")]
    InvalidQuery,
    #[error("the conflict lookup could not complete")]
    Unavailable,
}

struct Candidate {
    source: String,
    record_id: Uuid,
    subject_id: Uuid,
    name: String,
    project_id: Option<Uuid>,
    relationship: String,
    other_names: Vec<String>,
    emails: Vec<String>,
}

impl FromRow<'_, PgRow> for Candidate {
    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            source: row.try_get("source")?,
            record_id: row.try_get("record_id")?,
            subject_id: row.try_get("subject_id")?,
            name: row.try_get("name")?,
            project_id: row.try_get("project_id")?,
            relationship: row.try_get("relationship")?,
            other_names: row.try_get("other_names")?,
            emails: row.try_get("emails")?,
        })
    }
}

fn tokens(name: &str) -> Vec<String> {
    let normalized = deunicode::deunicode(name).to_ascii_lowercase();
    normalized
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn compare(query: &[String], candidate: &[String]) -> Option<(u8, &'static str)> {
    if query.is_empty() {
        return None;
    }
    if candidate == query {
        return Some((95, "normalized name"));
    }
    let without_suffix = |words: &[String]| {
        words.last().is_some_and(|word| {
            matches!(word.as_str(), "llc" | "inc" | "corp" | "ltd" | "llp" | "pc")
        })
    };
    let query_base = &query[..query.len() - usize::from(without_suffix(query))];
    let candidate_base = &candidate[..candidate.len() - usize::from(without_suffix(candidate))];
    if !query_base.is_empty() && query_base == candidate_base {
        return Some((90, "name without entity suffix"));
    }
    candidate
        .windows(query.len())
        .any(|window| window == query)
        .then_some((70, "whole-word name"))
}

fn score(
    candidate: &Candidate,
    names: &[Vec<String>],
    emails: &[String],
) -> Option<(u8, &'static str)> {
    if emails.iter().any(|email| {
        candidate
            .emails
            .iter()
            .any(|known| known.eq_ignore_ascii_case(email.trim()))
    }) {
        return Some((100, "exact email"));
    }
    let known: Vec<_> = std::iter::once(&candidate.name)
        .chain(&candidate.other_names)
        .map(|name| tokens(name))
        .collect();
    names
        .iter()
        .flat_map(|name| {
            known
                .iter()
                .filter_map(|candidate| compare(name, candidate))
        })
        .max_by_key(|(score, _)| *score)
}

/// Search the Firm's canonical records and append the evidence before returning the result.
///
/// # Errors
/// Refuses a bad query, a caller outside the Firm, or a failed source read or write.
pub async fn record(
    db: &ApplicationStore,
    role: Role,
    actor_id: Uuid,
    firm_id: Uuid,
    query: Query,
) -> Result<Report, Error> {
    record_lookup(db, role, actor_id, firm_id, query, None).await
}

pub(crate) struct Prospect<'a> {
    pub person_id: Uuid,
    pub entity_id: Uuid,
    pub correspondence: &'a str,
}

/// Search for a known inbox prospect without treating its own standalone
/// Person row as a prior relationship. Any participation, reference, or
/// Relationship Log entry for that Person still appears.
///
/// # Errors
/// Refuses a bad query, a caller outside the Firm, or a failed source read or write.
pub(crate) async fn record_lookup(
    db: &ApplicationStore,
    role: Role,
    actor_id: Uuid,
    firm_id: Uuid,
    query: Query,
    prospect: Option<Prospect<'_>>,
) -> Result<Report, Error> {
    let count = query.names.len() + query.aliases.len() + query.emails.len();
    if !(1..=32).contains(&count)
        || query
            .names
            .iter()
            .chain(&query.aliases)
            .any(|name| name.chars().count() > 256 || tokens(name).is_empty())
        || query
            .emails
            .iter()
            .any(|email| email.chars().count() > 256 || !email.trim().contains('@'))
    {
        return Err(Error::InvalidQuery);
    }
    let allowed = FirmCapability::ScreenConflicts
        .resolve(db, role, Some(actor_id), firm_id)
        .await
        .map_err(|_| Error::Unavailable)?;
    if !role.is_lawyer_tier() || !allowed.is_allowed() {
        return Err(Error::Forbidden);
    }
    let names: Vec<_> = query
        .names
        .iter()
        .chain(&query.aliases)
        .map(|name| tokens(name))
        .collect();
    let mut sources = SOURCES.to_vec();
    let mut graph_findings = Vec::new();
    if let Some(prospect) = &prospect {
        graph_findings =
            crate::conflicts::check_new_matter(db, firm_id, prospect.person_id, prospect.entity_id)
                .await
                .map_err(|_| Error::Unavailable)?
                .summary_lines();
        sources.push("Conflict-Check Graph");
    }
    let correspondence = prospect
        .as_ref()
        .map(|prospect| tokens(prospect.correspondence));
    let pg = db.postgres().await.map_err(|_| Error::Unavailable)?;
    let mut transaction = pg.pool().begin().await.map_err(|_| Error::Unavailable)?;
    let candidates = sqlx::query_as::<_, Candidate>(include_str!("conflict_check_candidates.sql"))
        .bind(firm_id)
        .bind(prospect.map(|prospect| prospect.person_id))
        .fetch_all(&mut *transaction)
        .await
        .map_err(|_| Error::Unavailable)?;
    let mut matches: Vec<_> = candidates
        .into_iter()
        .filter_map(|candidate| {
            let (score, matched_by) = score(&candidate, &names, &query.emails)
                .or_else(|| match_correspondence(&candidate, correspondence.as_deref()?))?;
            Some(Match {
                source: candidate.source,
                record_id: candidate.record_id,
                subject_id: candidate.subject_id,
                name: candidate.name,
                project_id: candidate.project_id,
                relationship: candidate.relationship,
                matched_by,
                score,
            })
        })
        .collect();
    matches.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.record_id.cmp(&b.record_id))
    });
    let report = Report {
        id: Uuid::now_v7(),
        checked_at: Utc::now(),
        matches,
        sources,
        graph_findings,
    };
    sqlx::query(
        "INSERT INTO conflict_check (id, firm_id, actor_person_id, checked_at, query, report)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(report.id)
    .bind(firm_id)
    .bind(actor_id)
    .bind(report.checked_at)
    .bind(sqlx::types::Json(query))
    .bind(sqlx::types::Json(&report))
    .execute(&mut *transaction)
    .await
    .map_err(|_| Error::Unavailable)?;
    transaction.commit().await.map_err(|_| Error::Unavailable)?;
    Ok(report)
}

fn match_correspondence(candidate: &Candidate, words: &[String]) -> Option<(u8, &'static str)> {
    let name = tokens(&candidate.name);
    (name.len() > 1 && compare(&name, words).is_some())
        .then_some((70, "whole name in correspondence"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One Firm's check is walked through each kind of evidence.
    async fn records_alias_evidence_and_excludes_the_other_firm() {
        let (options, _) = crate::postgres::fixtures::test_postgres();
        let fixture = crate::test_support::PostgresFixture::create(options)
            .await
            .unwrap();
        let pg = fixture.postgres();
        let db = ApplicationStore::from(pg.clone());
        let firms: Vec<Uuid> = sqlx::query_scalar(
            "INSERT INTO firm (name, slug, status) VALUES
             ('Indigo Firm', 'indigo-firm', 'active'), ('Ochre Firm', 'ochre-firm', 'active')
             RETURNING id",
        )
        .fetch_all(pg.pool())
        .await
        .unwrap();
        let actor: Uuid = sqlx::query_scalar(
            "INSERT INTO person (name, email, role)
             VALUES ('Reviewer', 'reviewer@example.test', 'lawyer') RETURNING id",
        )
        .fetch_one(pg.pool())
        .await
        .unwrap();
        sqlx::query("INSERT INTO person_firm_role (firm_id, person_id, membership) VALUES ($1, $2, 'lawyer')")
            .bind(firms[0]).bind(actor).execute(pg.pool()).await.unwrap();
        let people: Vec<Uuid> = sqlx::query_scalar(
            "INSERT INTO person (name, email, originating_firm_id) VALUES
             ('Indigo Astronomer', 'indigo@example.test', $1),
             ('Ochre Astronomer', 'ochre@example.test', $2) RETURNING id",
        )
        .bind(firms[0])
        .bind(firms[1])
        .fetch_all(pg.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO person_mailbox (id, person_id) VALUES ('telescope@example.test', $1)",
        )
        .bind(people[0])
        .execute(pg.pool())
        .await
        .unwrap();

        crate::postgres::PostgresDb::with_application_db(pg.clone(), async {
            let query = Query {
                names: vec!["Astronomer".into()],
                aliases: Vec::new(),
                emails: vec!["TELESCOPE@example.test".into()],
            };
            assert!(matches!(
                record(&db, Role::Lawyer, actor, firms[1], query.clone()).await,
                Err(Error::Forbidden)
            ));
            let report = record(&db, Role::Lawyer, actor, firms[0], query)
                .await
                .unwrap();
            assert_eq!(report.matches.len(), 1);
            assert_eq!(report.matches[0].subject_id, people[0]);
            assert_eq!(report.matches[0].matched_by, "exact email");
            let saved: (Uuid, Uuid, serde_json::Value) = sqlx::query_as(
                "SELECT firm_id, actor_person_id, report FROM conflict_check WHERE id = $1",
            )
            .bind(report.id)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            assert_eq!((saved.0, saved.1), (firms[0], actor));
            assert_eq!(saved.2["matches"][0]["matched_by"], "exact email");
            let empty = record(
                &db,
                Role::Lawyer,
                actor,
                firms[0],
                Query {
                    names: vec!["Ochre".into()],
                    aliases: Vec::new(),
                    emails: Vec::new(),
                },
            )
            .await
            .unwrap();
            assert!(empty.matches.is_empty());

            sqlx::query(
                "INSERT INTO person (name, email, originating_firm_id)
                 VALUES ('Amber Astronomer', 'amber@example.test', $1)",
            )
            .bind(firms[0])
            .execute(pg.pool())
            .await
            .unwrap();
            let by_name = |emails: Vec<String>| Query {
                names: vec!["Astronomer".into()],
                aliases: Vec::new(),
                emails,
            };
            assert!(matches!(
                record(
                    &db,
                    Role::Lawyer,
                    actor,
                    firms[0],
                    by_name(vec!["no-address".into()])
                )
                .await,
                Err(Error::InvalidQuery)
            ));
            let tied = record(&db, Role::Lawyer, actor, firms[0], by_name(Vec::new()))
                .await
                .unwrap();
            let names: Vec<_> = tied
                .matches
                .iter()
                .map(|found| found.name.as_str())
                .collect();
            assert_eq!(names, ["Amber Astronomer", "Indigo Astronomer"]);
            assert!(tied.matches.iter().all(|found| found.score == 70));

            sqlx::query(
                "INSERT INTO person (name, email, originating_firm_id)
                 VALUES ('Amber Astronomer', 'amber-two@example.test', $1)",
            )
            .bind(firms[0])
            .execute(pg.pool())
            .await
            .unwrap();
            let same_name = record(&db, Role::Lawyer, actor, firms[0], by_name(Vec::new()))
                .await
                .unwrap();
            assert_eq!(same_name.matches.len(), 3);
            assert_eq!(same_name.matches[0].name, same_name.matches[1].name);
            assert!(same_name.matches[0].record_id < same_name.matches[1].record_id);
        })
        .await
        .unwrap();
        fixture.close().await.unwrap();
    }

    #[test]
    fn correspondence_matches_only_a_whole_multiword_name_and_an_empty_query_matches_nothing() {
        let candidate = |name: &str| Candidate {
            source: "Person".into(),
            record_id: Uuid::nil(),
            subject_id: Uuid::nil(),
            name: name.into(),
            project_id: None,
            relationship: String::new(),
            other_names: Vec::new(),
            emails: Vec::new(),
        };
        let words = tokens("Regarding Sample Contact and the bakery lease");
        assert_eq!(
            match_correspondence(&candidate("Sample Contact"), &words),
            Some((70, "whole name in correspondence"))
        );
        assert_eq!(match_correspondence(&candidate("Contact"), &words), None);
        assert_eq!(
            match_correspondence(&candidate("Sample Vendor"), &words),
            None
        );
        assert_eq!(compare(&[], &words), None);
    }

    #[test]
    fn matches_normalized_whole_names_and_either_part_of_a_hyphenated_surname() {
        let name = tokens("Peridot Áster-Vale");
        assert_eq!(
            compare(&tokens("aster"), &name),
            Some((70, "whole-word name"))
        );
        assert_eq!(
            compare(&tokens("vale"), &name),
            Some((70, "whole-word name"))
        );
        assert_eq!(
            compare(&tokens("peridot aster vale"), &name),
            Some((95, "normalized name"))
        );
        assert_eq!(compare(&tokens("val"), &name), None);
        assert_eq!(
            compare(&tokens("Moskva"), &tokens("Москва")),
            Some((95, "normalized name"))
        );
        assert_eq!(
            compare(&tokens("Comet Workshop Inc"), &tokens("Comet Workshop LLC")),
            Some((90, "name without entity suffix"))
        );
    }
}
