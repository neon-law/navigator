//! PostgreSQL reference data for the places whose law or courts a matter sits under.
//!
//! A state, a country, and `Global` stand alone: they are *governing* rows, the only ones an Entity is organized
//! under or a Credential is issued by. Every other row narrows one of them (county or district, court, courthouse)
//! through `parent_id`, and a Project points at the narrowest one its venue supports.

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use crate::addresses::AddressPoint;
use crate::application_store::ApplicationStore;
use crate::postgres::catalog;

/// A US state or DC — the `jurisdiction_type` IOLTA pools by, so
/// `store::iolta_accounts` names it rather than spelling the token again.
pub const JURISDICTION_TYPE_STATE: &str = "state";
/// A federal sovereign. Named beside its siblings so the closed set the
/// schema ASSERTs reads as one list in Rust too.
pub const JURISDICTION_TYPE_COUNTRY: &str = "country";
/// No single body of law: the one `Global` row a template that works
/// anywhere declares as `jurisdiction: GLOBAL`.
pub const JURISDICTION_TYPE_GLOBAL: &str = "global";
/// A county of a state.
pub const JURISDICTION_TYPE_COUNTY: &str = "county";
/// A federal judicial district.
pub const JURISDICTION_TYPE_DISTRICT: &str = "district";
/// One court, wherever it sits.
pub const JURISDICTION_TYPE_COURT: &str = "court";
/// One building a court sits in, the narrowest venue. Only this type carries an address and a point.
pub const JURISDICTION_TYPE_COURTHOUSE: &str = "courthouse";

/// Whether a row of type `kind` may sit directly under one of type `parent`.
fn nests(kind: &str, parent: Option<&str>) -> bool {
    match kind {
        JURISDICTION_TYPE_COUNTY => parent == Some(JURISDICTION_TYPE_STATE),
        JURISDICTION_TYPE_DISTRICT => parent == Some(JURISDICTION_TYPE_COUNTRY),
        JURISDICTION_TYPE_COURT => matches!(
            parent,
            Some(JURISDICTION_TYPE_STATE | JURISDICTION_TYPE_COUNTY | JURISDICTION_TYPE_DISTRICT)
        ),
        JURISDICTION_TYPE_COURTHOUSE => parent == Some(JURISDICTION_TYPE_COURT),
        _ => parent.is_none(),
    }
}

/// One jurisdiction.
///
/// The application-facing shape: plain Rust types, no engine handles.
/// [`JurisdictionRow`] is the seam that turns it into (and back out of)
/// what the SDK reads and writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Jurisdiction {
    pub id: Uuid,
    /// Display name (`Nevada`, `United States`).
    pub name: String,
    /// Short canonical code (`NV`, `CA`, `US`). Unique.
    pub code: String,
    /// One of the `JURISDICTION_TYPE_*` constants. The schema checks the
    /// closed set, so a row cannot carry anything else — the intake
    /// `country` picker filters on this field, and a typo'd value would
    /// otherwise silently vanish from it.
    pub jurisdiction_type: String,
    /// The next wider row; `None` exactly when this one governs.
    pub parent_id: Option<Uuid>,
    /// A courthouse's postal lines; empty for every wider row.
    pub address_lines: Vec<String>,
    /// Where a courthouse stands; `None` for every wider row.
    #[serde(skip)]
    pub point: Option<AddressPoint>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Jurisdiction {
    /// Whether this row names a body of law — a state, a country, or `Global` — rather than a place inside one.
    #[must_use]
    pub fn governs(&self) -> bool {
        self.parent_id.is_none()
    }
}

/// Errors reading or writing a jurisdiction.
#[derive(Debug, thiserror::Error)]
pub enum JurisdictionError {
    /// A database operation failed.
    /// The write collided with `jurisdiction_code` — another row already
    /// holds this code.
    #[error("that jurisdiction code is already in use")]
    CodeTaken,
    /// PostgreSQL's unique `name` refused the write — another row already
    /// holds this name.
    #[error("that jurisdiction name is already in use")]
    NameTaken,
    /// The row does not fit under its parent: a courthouse sits in a court, a county in a state.
    #[error("a jurisdiction of that type does not sit under that parent")]
    WrongParent,
    /// A write reported success but returned no row, or returned one
    /// this module could not read back — see
    /// [`JurisdictionRow::into_jurisdiction`].
    #[error("writing a jurisdiction returned no usable row")]
    WriteReturnedNothing,
    /// The PostgreSQL catalog authority could not serve the call.
    #[error(transparent)]
    Postgres(#[from] catalog::CatalogError),
}

impl From<sqlx::Error> for JurisdictionError {
    fn from(error: sqlx::Error) -> Self {
        Self::Postgres(error.into())
    }
}

/// Every read selects the same columns [`from_pg`] decodes.
macro_rules! select {
    ($rest:literal) => {
        concat!(
            "SELECT id, name, code, jurisdiction_type, parent_id, address_lines, longitude, latitude, \
             inserted_at, updated_at FROM jurisdiction ",
            $rest
        )
    };
}
const PG_BY_ID: &str = select!("WHERE id = $1");
const PG_BY_CODE: &str = select!("WHERE code = $1");
const PG_BY_NAME: &str = select!("WHERE name = $1");
const PG_GOVERNING: &str = select!("WHERE parent_id IS NULL ORDER BY name ASC");
const PG_NESTED: &str = select!("WHERE parent_id IS NOT NULL ORDER BY code ASC");
const PG_WITHIN: &str = select!(
    "WHERE id IN (WITH RECURSIVE inside AS (SELECT id FROM jurisdiction WHERE code = $1 \
     UNION SELECT j.id FROM jurisdiction j JOIN inside ON j.parent_id = inside.id) SELECT id FROM inside) \
     AND code <> $1 ORDER BY code ASC"
);
const PG_LINEAGE: &str =
    "WITH RECURSIVE line AS (SELECT j.*, 0 AS depth FROM jurisdiction j WHERE j.id = $1 \
     UNION ALL SELECT j.*, line.depth + 1 FROM jurisdiction j JOIN line ON j.id = line.parent_id) \
     SELECT * FROM line ORDER BY depth";
const PG_BY_TYPE: &str = select!("WHERE jurisdiction_type = $1 ORDER BY name ASC");
const PG_INSERT: &str = "INSERT INTO jurisdiction \
     (id, name, code, jurisdiction_type, parent_id, address_lines, longitude, latitude) \
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING *";

fn from_pg(row: &sqlx::postgres::PgRow) -> Result<Jurisdiction, sqlx::Error> {
    use sqlx::Row;
    let longitude: Option<f64> = row.try_get("longitude")?;
    let latitude: Option<f64> = row.try_get("latitude")?;
    Ok(Jurisdiction {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        code: row.try_get("code")?,
        jurisdiction_type: row.try_get("jurisdiction_type")?,
        parent_id: row.try_get("parent_id")?,
        address_lines: row.try_get("address_lines")?,
        point: longitude
            .zip(latitude)
            .and_then(|(longitude, latitude)| AddressPoint::new(longitude, latitude)),
        inserted_at: row.try_get("inserted_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// The fields a new jurisdiction row carries.
#[derive(Debug, Clone)]
pub struct NewJurisdiction {
    pub name: String,
    pub code: String,
    /// One of the `JURISDICTION_TYPE_*` constants; anything else is
    /// refused by the schema.
    pub jurisdiction_type: String,
    /// The next wider row, required for every type that does not govern.
    pub parent_id: Option<Uuid>,
    /// A courthouse's postal lines and point.
    pub place: Option<(Vec<String>, AddressPoint)>,
}

impl NewJurisdiction {
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        code: impl Into<String>,
        jurisdiction_type: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            code: code.into(),
            jurisdiction_type: jurisdiction_type.into(),
            parent_id: None,
            place: None,
        }
    }

    /// The same row narrowed under `parent`.
    #[must_use]
    pub fn under(mut self, parent: Uuid) -> Self {
        self.parent_id = Some(parent);
        self
    }

    /// The same row as a building at `lines`, standing on `point`.
    #[must_use]
    pub fn at(mut self, lines: Vec<String>, point: AddressPoint) -> Self {
        self.place = Some((lines, point));
        self
    }
}

/// Resolve a jurisdiction by id.
///
/// # Errors
///
/// [`JurisdictionError::Db`] if the lookup fails.
pub async fn find_by_id(
    _db: &ApplicationStore,
    id: Uuid,
) -> Result<Option<Jurisdiction>, JurisdictionError> {
    let pg = catalog::authority().await?;
    Ok(catalog::one(&pg, PG_BY_ID, id, from_pg).await?)
}

/// Resolve a jurisdiction by its canonical `code` (`NV`, `US`). Exact
/// match — codes are canonical spellings, never user-typed.
///
/// # Errors
///
/// [`JurisdictionError::Db`] if the lookup fails.
pub async fn find_by_code(
    _db: &ApplicationStore,
    code: &str,
) -> Result<Option<Jurisdiction>, JurisdictionError> {
    let pg = catalog::authority().await?;
    Ok(catalog::one(&pg, PG_BY_CODE, code.trim().to_string(), from_pg).await?)
}

/// Resolve a jurisdiction by display name (`Nevada`). Exact match — the
/// names are the seed's canonical spellings, and the seed and importer
/// resolve rows by the name their source data carries.
///
/// # Errors
///
/// [`JurisdictionError::Db`] if the lookup fails.
pub async fn find_by_name(
    _db: &ApplicationStore,
    name: &str,
) -> Result<Option<Jurisdiction>, JurisdictionError> {
    let pg = catalog::authority().await?;
    Ok(catalog::one(&pg, PG_BY_NAME, name.trim().to_string(), from_pg).await?)
}

/// Every governing jurisdiction (state, country, `Global`), ordered by name — what an Entity, Credential, or
/// reference picker offers. [`list_within`] reads the narrower rows.
///
/// # Errors
///
/// [`JurisdictionError::Db`] if the lookup fails.
pub async fn list_governing(
    _db: &ApplicationStore,
) -> Result<Vec<Jurisdiction>, JurisdictionError> {
    let pg = catalog::authority().await?;
    Ok(catalog::all(&pg, PG_GOVERNING, None::<String>, from_pg).await?)
}

/// Every row that sits inside a wider one, ordered by code so each follows its parent.
///
/// # Errors
///
/// [`JurisdictionError::Postgres`] if the lookup fails.
pub async fn list_nested(_db: &ApplicationStore) -> Result<Vec<Jurisdiction>, JurisdictionError> {
    let pg = catalog::authority().await?;
    Ok(catalog::all(&pg, PG_NESTED, None::<String>, from_pg).await?)
}

/// Every row inside the one holding `code`, at any depth, ordered by code so each follows its parent. Empty for an
/// unknown code and for a courthouse.
///
/// # Errors
///
/// [`JurisdictionError::Postgres`] if the lookup fails.
pub async fn list_within(
    _db: &ApplicationStore,
    code: &str,
) -> Result<Vec<Jurisdiction>, JurisdictionError> {
    let pg = catalog::authority().await?;
    Ok(catalog::all(&pg, PG_WITHIN, Some(code.trim().to_string()), from_pg).await?)
}

/// The row `id` names and each wider one, narrowest first, ending at the governing row. Empty for an unknown id.
///
/// # Errors
///
/// [`JurisdictionError::Postgres`] if the lookup fails.
pub async fn lineage(
    _db: &ApplicationStore,
    id: Uuid,
) -> Result<Vec<Jurisdiction>, JurisdictionError> {
    let pg = catalog::authority().await?;
    Ok(catalog::all(&pg, PG_LINEAGE, Some(id), from_pg).await?)
}

/// The state, country, or `Global` row whose law `id` sits under: itself when it governs, else its outermost parent.
///
/// # Errors
///
/// [`JurisdictionError::Postgres`] if the lookup fails.
pub async fn governing(
    db: &ApplicationStore,
    id: Uuid,
) -> Result<Option<Jurisdiction>, JurisdictionError> {
    Ok(lineage(db, id).await?.pop())
}

/// Every jurisdiction of one `jurisdiction_type`, ordered by name — the
/// `country` picker (an N-400's country of birth) filters here so it
/// never offers a US state.
///
/// # Errors
///
/// [`JurisdictionError::Db`] if the lookup fails.
pub async fn list_by_type(
    _db: &ApplicationStore,
    jurisdiction_type: &str,
) -> Result<Vec<Jurisdiction>, JurisdictionError> {
    let pg = catalog::authority().await?;
    let kind = Some(jurisdiction_type.to_string());
    Ok(catalog::all(&pg, PG_BY_TYPE, kind, from_pg).await?)
}

/// Write a new jurisdiction row.
///
/// # Errors
///
/// [`JurisdictionError::CodeTaken`] when another row already holds this
/// code, and [`JurisdictionError::Db`] for anything else — including the
/// schema refusing a `jurisdiction_type` outside the closed set.
/// [`JurisdictionError::WrongParent`] when the type does not sit under the
/// parent it names, or names one that has no row.
pub async fn create(
    db: &ApplicationStore,
    input: &NewJurisdiction,
) -> Result<Jurisdiction, JurisdictionError> {
    let parent = match input.parent_id {
        Some(parent) => Some(
            find_by_id(db, parent)
                .await?
                .ok_or(JurisdictionError::WrongParent)?,
        ),
        None => None,
    };
    if !nests(
        &input.jurisdiction_type,
        parent.as_ref().map(|row| row.jurisdiction_type.as_str()),
    ) {
        return Err(JurisdictionError::WrongParent);
    }
    let (lines, point) = input.place.clone().unzip();
    let (longitude, latitude) = point.map(AddressPoint::degrees).unzip();
    let id = Uuid::now_v7();
    let pg = catalog::authority().await?;
    let row = catalog::row(
        sqlx::query(PG_INSERT)
            .bind(id)
            .bind(input.name.trim().to_string())
            .bind(input.code.trim().to_string())
            .bind(input.jurisdiction_type.clone())
            .bind(input.parent_id)
            .bind(lines.unwrap_or_default())
            .bind(longitude)
            .bind(latitude),
        &pg,
    )
    .await
    .map_err(catalog::CatalogError::from);
    match row {
        Ok(row) => Ok(from_pg(&row)?),
        Err(error) if error.violates("jurisdiction_name_key") => Err(JurisdictionError::NameTaken),
        Err(error) => Err(error.into()),
    }
}

/// Find the jurisdiction holding `input.code`, creating it if absent.
/// Race-safe without a lock: a concurrent creator that wins the
/// unique index (`code` in SurrealDB, `name` in PostgreSQL) turns this
/// call's insert into [`JurisdictionError::CodeTaken`] or
/// [`JurisdictionError::NameTaken`], which is re-read as the winner's row. The seed runs this on every boot, so idempotence is the
/// contract.
///
/// # Errors
///
/// [`JurisdictionError::Db`] if a lookup or the insert fails.
pub async fn find_or_create(
    db: &ApplicationStore,
    input: &NewJurisdiction,
) -> Result<Jurisdiction, JurisdictionError> {
    if let Some(existing) = find_by_code(db, &input.code).await? {
        return Ok(existing);
    }
    match create(db, input).await {
        Ok(created) => Ok(created),
        Err(error @ (JurisdictionError::CodeTaken | JurisdictionError::NameTaken)) => {
            find_by_code(db, &input.code).await?.ok_or(error)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        create, governing, lineage, list_by_type, list_governing, list_nested, list_within, nests,
        JurisdictionError, NewJurisdiction,
    };
    use crate::addresses::AddressPoint;

    #[tokio::test]
    async fn a_type_filter_narrows_the_whole_directory() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            for (name, code, kind) in [("Betaland", "BL", "country"), ("Alphaland", "AP", "state")]
            {
                create(&db, &NewJurisdiction::new(name, code, kind))
                    .await
                    .unwrap();
            }
            let names = |rows: Vec<super::Jurisdiction>| {
                rows.into_iter().map(|row| row.name).collect::<Vec<_>>()
            };
            assert_eq!(
                names(list_governing(&db).await.unwrap()),
                ["Alphaland", "Betaland"]
            );
            assert_eq!(
                names(list_by_type(&db, "country").await.unwrap()),
                ["Betaland"]
            );
        })
        .await;
    }

    #[test]
    fn each_level_sits_only_under_the_next_wider_one() {
        for (kind, parent, fits) in [
            ("state", None, true),
            ("state", Some("country"), false),
            ("county", Some("state"), true),
            ("county", None, false),
            ("district", Some("country"), true),
            ("district", Some("state"), false),
            ("court", Some("state"), true),
            ("court", Some("county"), true),
            ("court", Some("district"), true),
            ("court", Some("courthouse"), false),
            ("courthouse", Some("court"), true),
            ("courthouse", Some("county"), false),
        ] {
            assert_eq!(nests(kind, parent), fits, "{kind} under {parent:?}");
        }
    }

    #[tokio::test]
    async fn a_courthouse_reads_its_line_up_to_the_state_that_governs_it() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let state = create(&db, &NewJurisdiction::new("Alphaland", "AP", "state"))
                .await
                .unwrap();
            let county = NewJurisdiction::new("Example County, Alphaland", "AP-EXAMPLE", "county");
            let county = create(&db, &county.under(state.id)).await.unwrap();
            let court = NewJurisdiction::new("Example County Court", "AP-EXAMPLE-COURT", "court");
            let court = create(&db, &court.under(county.id)).await.unwrap();
            let point = AddressPoint::new(-115.0, 36.0).unwrap();
            let lines = vec![
                "12 Main St".to_string(),
                "Example City, AP 00001".to_string(),
            ];
            let house =
                NewJurisdiction::new("Example Courthouse", "AP-EXAMPLE-COURT-MAIN", "courthouse");
            let house = create(&db, &house.under(court.id).at(lines.clone(), point))
                .await
                .unwrap();
            assert_eq!(
                (house.address_lines.clone(), house.point),
                (lines, Some(point))
            );

            let codes = |rows: Vec<super::Jurisdiction>| {
                rows.into_iter().map(|row| row.code).collect::<Vec<_>>()
            };
            assert_eq!(
                codes(lineage(&db, house.id).await.unwrap()),
                [
                    "AP-EXAMPLE-COURT-MAIN",
                    "AP-EXAMPLE-COURT",
                    "AP-EXAMPLE",
                    "AP"
                ]
            );
            assert_eq!(governing(&db, house.id).await.unwrap().unwrap(), state);
            assert_eq!(governing(&db, state.id).await.unwrap().unwrap(), state);
            assert!(governing(&db, uuid::Uuid::now_v7())
                .await
                .unwrap()
                .is_none());
            assert_eq!(codes(list_governing(&db).await.unwrap()), ["AP"]);
            assert_eq!(
                codes(list_within(&db, "AP").await.unwrap()),
                ["AP-EXAMPLE", "AP-EXAMPLE-COURT", "AP-EXAMPLE-COURT-MAIN"]
            );
            assert!(list_within(&db, "ZZ").await.unwrap().is_empty());
            let nested = list_nested(&db).await.unwrap();
            assert!(!nested.is_empty() && nested.iter().all(|row| !row.governs()));

            let orphan = NewJurisdiction::new("Lost County", "AP-LOST", "county");
            for refused in [
                orphan.clone(),
                orphan.clone().under(house.id),
                orphan.under(uuid::Uuid::now_v7()),
            ] {
                assert!(matches!(
                    create(&db, &refused).await,
                    Err(JurisdictionError::WrongParent)
                ));
            }
            // The schema itself refuses a courthouse with no address.
            let blank = NewJurisdiction::new("Blank Courthouse", "AP-BLANK", "courthouse");
            assert!(create(&db, &blank.under(court.id)).await.is_err());
        })
        .await;
    }
}
