//! The document index and the passages semantic search reads.
//!
//! Database triggers on `asset` and `communication` keep one `document_index`
//! row per live document and per Communication, and drop the summary and
//! vectors of text that changed or went away. This module reads those rows
//! under the caller's lens, asks for a refresh, and stores what the refresh
//! job derived. See `docs/glossary/document-index.md`.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgRow;
use sqlx::Row;
use uuid::Uuid;

use crate::firm_assumptions as keys;
use crate::postgres::PostgresDb;

/// The rules that summarize with no model. A change to them gets a new name,
/// so rows written under the old one read as stale.
const RULE_SUMMARIZER: &str = "extract-v1";
/// The prompt a model summarizes under.
const SUMMARY_PROMPT: &str = "document-summary-v1";
/// Rows whose summary only names another record: a transcript, or the saved
/// source of a Communication. The record they name carries the text.
pub const POINTER_SUMMARIZER: &str = "pointer-v1";
/// How text is cut into passages and handed to the embedding model.
const EMBEDDING_VERSION: &str = "passages-v1";

/// An embedding model and the size of the vectors it returns here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Embedding {
    pub model: String,
    pub dimensions: i32,
}

/// The models a Firm lets read its documents, and where. A Firm that names
/// no location or no model sends no text to one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Models {
    pub location: String,
    pub summary: Option<String>,
    pub embedding: Option<Embedding>,
}

impl Models {
    /// What a summary written now records as its author.
    #[must_use]
    pub fn summarizer_version(&self) -> String {
        self.summary.as_ref().map_or_else(
            || RULE_SUMMARIZER.to_owned(),
            |model| format!("{model}/{SUMMARY_PROMPT}"),
        )
    }
}

/// The models chosen by the Firm that owns the Project.
///
/// # Errors
/// On a database failure.
pub async fn models(pg: &PostgresDb, project_id: Uuid) -> Result<Models, sqlx::Error> {
    let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT DISTINCT ON (a.key) a.key, a.value
         FROM firm_assumption a JOIN project p ON p.firm_id = a.firm_id
         WHERE p.id = $1 AND a.key LIKE 'documents.%'
         ORDER BY a.key, a.version DESC",
    )
    .bind(project_id)
    .fetch_all(pg.pool())
    .await?;
    let values: BTreeMap<String, serde_json::Value> = rows.into_iter().collect();
    let text = |key: &str| {
        values
            .get(key)
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let Some(location) = text(keys::DOCUMENT_MODEL_LOCATION) else {
        return Ok(Models::default());
    };
    let dimensions = values
        .get(keys::DOCUMENT_EMBEDDING_DIMENSIONS)
        .and_then(serde_json::Value::as_i64)
        .and_then(|dimensions| i32::try_from(dimensions).ok());
    Ok(Models {
        location,
        summary: text(keys::DOCUMENT_SUMMARY_MODEL),
        embedding: text(keys::DOCUMENT_EMBEDDING_MODEL)
            .zip(dimensions)
            .map(|(model, dimensions)| Embedding { model, dimensions }),
    })
}

/// One row of the index, as its reader may see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub asset_id: Option<Uuid>,
    pub communication_id: Option<Uuid>,
    pub version: i32,
    pub sha256: String,
    pub kind: String,
    pub slug: Option<String>,
    pub visibility: String,
    pub document_date: Option<NaiveDate>,
    pub source_roles: Vec<String>,
    pub page_count: Option<i32>,
    pub has_text: bool,
    pub summary: Option<String>,
    pub key_fields: serde_json::Value,
    pub summarized_at: Option<DateTime<Utc>>,
    pub summarizer_version: Option<String>,
    pub stale: bool,
    /// Why the last refresh wrote nothing. The Firm's side only.
    pub refresh_error: Option<String>,
}

fn entry(row: &PgRow) -> Result<Entry, sqlx::Error> {
    Ok(Entry {
        asset_id: row.try_get("asset_id")?,
        communication_id: row.try_get("communication_id")?,
        version: row.try_get("version")?,
        sha256: row.try_get("sha256")?,
        kind: row.try_get("kind")?,
        slug: row.try_get("slug")?,
        visibility: row.try_get("visibility")?,
        document_date: row.try_get("document_date")?,
        source_roles: row.try_get("source_roles")?,
        page_count: row.try_get("page_count")?,
        has_text: row.try_get("has_text")?,
        summary: row.try_get("summary")?,
        key_fields: row.try_get("key_fields")?,
        summarized_at: row.try_get("summarized_at")?,
        summarizer_version: row.try_get("summarizer_version")?,
        stale: row.try_get("stale")?,
        refresh_error: row.try_get("refresh_error")?,
    })
}

/// Which rows a read returns.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Filter {
    pub kind: Option<String>,
    pub since: Option<NaiveDate>,
    pub until: Option<NaiveDate>,
}

/// The Project's index, oldest document first.
///
/// `client` reads as the client does: only rows shared with the client, and
/// nothing derived from a transcript the client cannot open.
///
/// # Errors
/// On a database failure.
pub async fn list(
    pg: &PostgresDb,
    project_id: Uuid,
    client: bool,
    filter: &Filter,
) -> Result<Vec<Entry>, sqlx::Error> {
    let current = models(pg, project_id).await?.summarizer_version();
    let rows = sqlx::query(
        "SELECT * FROM (
            SELECT d.asset_id, d.communication_id, d.version, d.sha256, d.kind, d.slug, d.visibility,
                d.document_date, d.source_roles, d.page_count,
                d.has_text AND s.shown AS has_text,
                CASE WHEN s.shown THEN d.summary END AS summary,
                CASE WHEN s.shown THEN d.key_fields ELSE '{}'::jsonb END AS key_fields,
                d.summarized_at, d.summarizer_version,
                d.stale OR d.summarizer_version NOT IN ($3, $4) AS stale,
                CASE WHEN NOT $2 THEN d.refresh_error END AS refresh_error
            FROM document_index d
            LEFT JOIN asset t ON t.id = d.text_asset_id
            CROSS JOIN LATERAL (SELECT NOT $2 OR t.id IS NULL OR t.visibility = 'client' AS shown) s
            WHERE d.project_id = $1 AND (NOT $2 OR d.visibility = 'client')
         ) e
         WHERE ($5::text IS NULL OR e.kind = $5)
           AND ($6::date IS NULL OR e.document_date >= $6)
           AND ($7::date IS NULL OR e.document_date <= $7)
         ORDER BY e.document_date NULLS LAST, e.slug, e.asset_id, e.communication_id",
    )
    .bind(project_id)
    .bind(client)
    .bind(current)
    .bind(POINTER_SUMMARIZER)
    .bind(&filter.kind)
    .bind(filter.since)
    .bind(filter.until)
    .fetch_all(pg.pool())
    .await?;
    rows.iter().map(entry).collect()
}

/// Ask the job to read stale documents again, or every document with `all`.
/// A row is stale when its text changed, or when the Firm has since chosen
/// another model. Returns what the job will read; `dry_run` changes nothing.
///
/// # Errors
/// On a database failure.
pub async fn request_refresh(
    pg: &PostgresDb,
    project_id: Uuid,
    all: bool,
    dry_run: bool,
) -> Result<Vec<Entry>, sqlx::Error> {
    let models = models(pg, project_id).await?;
    let mut tx = pg.pool().begin().await?;
    let rows = sqlx::query(
        "UPDATE document_index d
         SET stale = TRUE, refresh_requested_at = clock_timestamp(), refresh_error = NULL, updated_at = now()
         WHERE d.project_id = $1 AND (
             $2 OR d.stale OR d.summarizer_version NOT IN ($3, $4)
             OR EXISTS (
                 SELECT FROM document_passage p WHERE p.document_index_id = d.id
                 AND (p.embedding_model, p.embedding_version, p.embedding_dimensions)
                     IS DISTINCT FROM ($5::text, $6::text, $7::int)
             )
         )
         RETURNING d.*",
    )
    .bind(project_id)
    .bind(all)
    .bind(models.summarizer_version())
    .bind(POINTER_SUMMARIZER)
    .bind(models.embedding.as_ref().map(|embedding| &embedding.model))
    .bind(models.embedding.as_ref().map(|_| EMBEDDING_VERSION))
    .bind(models.embedding.as_ref().map(|embedding| embedding.dimensions))
    .fetch_all(&mut *tx)
    .await?;
    if dry_run {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }
    rows.iter().map(entry).collect()
}

/// One requested read. `requested_at` names the request, so work done for a
/// row that has since changed again is thrown away.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: Uuid,
    pub requested_at: DateTime<Utc>,
}

/// The oldest requests, across every Project.
///
/// # Errors
/// On a database failure.
pub async fn requested(pg: &PostgresDb, limit: i64) -> Result<Vec<Request>, sqlx::Error> {
    let rows: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, refresh_requested_at FROM document_index
         WHERE stale AND refresh_requested_at IS NOT NULL
         ORDER BY refresh_requested_at LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pg.pool())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, requested_at)| Request { id, requested_at })
        .collect())
}

/// Where a document's text is read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The row only points at another record; this names it.
    Pointer(String),
    /// A Communication's own words.
    Message {
        subject: Option<String>,
        body: String,
    },
    File(File),
}

/// A filed document, and its live transcript when it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub asset_id: Uuid,
    pub storage_key: String,
    pub byte_size: i64,
    pub content_type: String,
    pub filename: String,
    /// The document arrived as an email attachment.
    pub from_mail: bool,
    /// The transcript's asset id and storage key.
    pub transcript: Option<(Uuid, String)>,
}

/// One row the job is about to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub project_id: Uuid,
    pub kind: String,
    pub slug: Option<String>,
    pub sha256: String,
    pub version: i32,
    pub source: Source,
}

/// The row behind `request`, or `None` when it changed or went away.
///
/// # Errors
/// On a database failure.
pub async fn subject(pg: &PostgresDb, request: &Request) -> Result<Option<Subject>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT d.project_id, d.kind, d.slug, d.sha256, d.version, d.asset_id,
                a.storage_key, a.byte_size, a.content_type, a.filename, a.source_message_id IS NOT NULL AS from_mail,
                c.subject, c.body,
                origin.slug AS origin, message.occurred_at AS message_at,
                t.id AS transcript_id, t.storage_key AS transcript_key
         FROM document_index d
         LEFT JOIN asset a ON a.id = d.asset_id
         LEFT JOIN communication c ON c.id = d.communication_id
         LEFT JOIN document_index origin ON a.kind = 'transcript' AND origin.project_id = d.project_id
              AND origin.asset_id::text = a.derived_from->>'document_id'
         LEFT JOIN LATERAL (
             SELECT m.occurred_at FROM communication m
             WHERE m.asset_id = d.asset_id AND m.retired_at IS NULL LIMIT 1
         ) message ON TRUE
         LEFT JOIN LATERAL (
             SELECT x.id, x.storage_key FROM asset x JOIN document_index live ON live.asset_id = x.id
             WHERE x.project_id = d.project_id AND x.kind = 'transcript'
               AND x.derived_from->>'document_id' = d.asset_id::text
             ORDER BY x.id DESC LIMIT 1
         ) t ON TRUE
         WHERE d.id = $1 AND d.refresh_requested_at = $2",
    )
    .bind(request.id)
    .bind(request.requested_at)
    .fetch_optional(pg.pool())
    .await?;
    let Some(row) = row else { return Ok(None) };
    let origin: Option<String> = row.try_get("origin")?;
    let message_at: Option<DateTime<Utc>> = row.try_get("message_at")?;
    let source = match (row.try_get("asset_id")?, origin, message_at) {
        (None, ..) => Source::Message {
            subject: row.try_get("subject")?,
            body: row.try_get("body")?,
        },
        (Some(_), Some(origin), _) => Source::Pointer(format!("Transcript of {origin}.")),
        (Some(_), None, Some(at)) => Source::Pointer(format!(
            "Saved source of the {} message.",
            at.format("%Y-%m-%d")
        )),
        (Some(asset_id), None, None) => Source::File(File {
            asset_id,
            storage_key: row.try_get("storage_key")?,
            byte_size: row.try_get("byte_size")?,
            content_type: row.try_get("content_type")?,
            filename: row
                .try_get::<Option<String>, _>("filename")?
                .unwrap_or_default(),
            from_mail: row.try_get("from_mail")?,
            transcript: row
                .try_get::<Option<Uuid>, _>("transcript_id")?
                .zip(row.try_get("transcript_key")?),
        }),
    };
    Ok(Some(Subject {
        project_id: row.try_get("project_id")?,
        kind: row.try_get("kind")?,
        slug: row.try_get("slug")?,
        sha256: row.try_get("sha256")?,
        version: row.try_get("version")?,
        source,
    }))
}

/// One passage to store. Offsets count characters within the page.
#[derive(Debug, Clone, PartialEq)]
pub struct Passage {
    pub page: Option<i32>,
    pub start: i32,
    pub end: i32,
    pub text: String,
    /// Present when the Firm has chosen an embedding model.
    pub embedding: Option<Vec<f32>>,
}

/// What the job read from one document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub page_count: Option<i32>,
    pub has_text: bool,
    /// The transcript the text came from, when it was not the document itself.
    pub text_asset_id: Option<Uuid>,
    pub summary: String,
    pub key_fields: serde_json::Value,
    pub summarizer_version: String,
    pub passages: Vec<Passage>,
}

/// Store a reading. `false` when the document or its transcript changed while
/// it was being read; nothing is written then, and the newer request stands.
///
/// # Errors
/// On a database failure, including an embedding whose length is not the
/// Firm's chosen dimensions.
pub async fn complete(
    pg: &PostgresDb,
    request: &Request,
    reading: &Reading,
    embedding: Option<&Embedding>,
) -> Result<bool, sqlx::Error> {
    let mut tx = pg.pool().begin().await?;
    let updated = sqlx::query(
        "UPDATE document_index SET page_count = $3, has_text = $4, text_asset_id = $5, summary = $6,
             key_fields = $7, summarizer_version = $8, summarized_at = clock_timestamp(), stale = FALSE,
             refresh_requested_at = NULL, refresh_error = NULL, updated_at = now()
         WHERE id = $1 AND refresh_requested_at = $2
           AND ($5::uuid IS NULL OR EXISTS (SELECT FROM document_index t WHERE t.asset_id = $5))",
    )
    .bind(request.id)
    .bind(request.requested_at)
    .bind(reading.page_count)
    .bind(reading.has_text)
    .bind(reading.text_asset_id)
    .bind(&reading.summary)
    .bind(&reading.key_fields)
    .bind(&reading.summarizer_version)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query("DELETE FROM document_passage WHERE document_index_id = $1")
        .bind(request.id)
        .execute(&mut *tx)
        .await?;
    for (ordinal, passage) in (0_i32..).zip(&reading.passages) {
        let used = passage.embedding.as_ref().and(embedding);
        sqlx::query(
            "INSERT INTO document_passage (document_index_id, ordinal, page, start_offset, end_offset, body,
                 embedding, embedding_model, embedding_version, embedding_dimensions)
             VALUES ($1, $2, $3, $4, $5, $6, $7::text::vector, $8, $9, $10)",
        )
        .bind(request.id)
        .bind(ordinal)
        .bind(passage.page)
        .bind(passage.start)
        .bind(passage.end)
        .bind(&passage.text)
        .bind(used.and(passage.embedding.as_deref()).map(literal))
        .bind(used.map(|embedding| &embedding.model))
        .bind(used.map(|_| EMBEDDING_VERSION))
        .bind(used.map(|embedding| embedding.dimensions))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// Record that a request could not be read. The row stays stale and waits
/// for a lawyer to ask again.
///
/// # Errors
/// On a database failure.
pub async fn fail(pg: &PostgresDb, request: &Request, reason: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE document_index SET refresh_error = $3, refresh_requested_at = NULL, updated_at = now()
         WHERE id = $1 AND refresh_requested_at = $2",
    )
    .bind(request.id)
    .bind(request.requested_at)
    .bind(reason)
    .execute(pg.pool())
    .await?;
    Ok(())
}

/// The text form pgvector reads.
fn literal(vector: &[f32]) -> String {
    let values: Vec<String> = vector.iter().map(ToString::to_string).collect();
    format!("[{}]", values.join(","))
}

/// One passage that answers a search.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub slug: Option<String>,
    pub asset_id: Option<Uuid>,
    pub communication_id: Option<Uuid>,
    pub kind: String,
    pub document_date: Option<NaiveDate>,
    pub version: i32,
    pub page: Option<i32>,
    pub start_offset: i32,
    pub end_offset: i32,
    pub excerpt: String,
    pub score: f64,
}

/// The passages closest to a question, best first.
///
/// Two rankings are fused: distance from `question`, and full-text relevance
/// to `words` when they are given. A passage scores `1 / (60 + rank)` in each
/// ranking that holds it, and the two scores add. The distance scan is exact:
/// it reads one Project's passages (docs/document-index.md has the measured
/// comparison with HNSW).
///
/// # Errors
/// On a database failure.
pub async fn search(
    pg: &PostgresDb,
    project_id: Uuid,
    client: bool,
    embedding: &Embedding,
    question: &[f32],
    words: Option<&str>,
    limit: i64,
) -> Result<Vec<Hit>, sqlx::Error> {
    let rows = sqlx::query(
        "WITH readable AS (
             SELECT p.id, p.body,
                 CASE WHEN p.embedding_dimensions = $5 THEN p.embedding <=> $6::text::vector END AS distance
             FROM document_passage p
             JOIN document_index d ON d.id = p.document_index_id
             LEFT JOIN asset t ON t.id = d.text_asset_id
             WHERE d.project_id = $1
               AND (NOT $2 OR (d.visibility = 'client' AND (t.id IS NULL OR t.visibility = 'client')))
               AND p.embedding_model = $3 AND p.embedding_version = $4 AND p.embedding_dimensions = $5
         ), by_meaning AS (
             SELECT id, row_number() OVER (ORDER BY distance, id) AS place
             FROM readable ORDER BY distance, id LIMIT 50
         ), by_words AS (
             SELECT id, row_number() OVER (ORDER BY relevance DESC, id) AS place FROM (
                 SELECT r.id, ts_rank_cd(to_tsvector('english', r.body), q) AS relevance
                 FROM readable r, websearch_to_tsquery('english', $7) q
                 WHERE to_tsvector('english', r.body) @@ q
                 ORDER BY relevance DESC, r.id LIMIT 50
             ) ranked
         )
         SELECT d.slug, d.asset_id, d.communication_id, d.kind, d.document_date, d.version, p.page, p.start_offset,
             p.end_offset,
             CASE WHEN w.id IS NULL THEN left(p.body, 280)
                  ELSE ts_headline('english', p.body, websearch_to_tsquery('english', $7),
                                   'MaxWords=45, MinWords=25, StartSel=\"\", StopSel=\"\"') END AS excerpt,
             (COALESCE(1.0 / (60 + m.place), 0) + COALESCE(1.0 / (60 + w.place), 0))::float8 AS score
         FROM by_meaning m FULL JOIN by_words w ON w.id = m.id
         JOIN document_passage p ON p.id = COALESCE(m.id, w.id)
         JOIN document_index d ON d.id = p.document_index_id
         ORDER BY score DESC, p.id LIMIT $8",
    )
    .bind(project_id)
    .bind(client)
    .bind(&embedding.model)
    .bind(EMBEDDING_VERSION)
    .bind(embedding.dimensions)
    .bind(literal(question))
    .bind(words)
    .bind(limit)
    .fetch_all(pg.pool())
    .await?;
    rows.iter()
        .map(|row| {
            Ok(Hit {
                slug: row.try_get("slug")?,
                asset_id: row.try_get("asset_id")?,
                communication_id: row.try_get("communication_id")?,
                kind: row.try_get("kind")?,
                document_date: row.try_get("document_date")?,
                version: row.try_get("version")?,
                page: row.try_get("page")?,
                start_offset: row.try_get("start_offset")?,
                end_offset: row.try_get("end_offset")?,
                excerpt: row.try_get("excerpt")?,
                score: row.try_get("score")?,
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "document_index_tests.rs"]
mod tests;
