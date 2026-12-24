//! Bound raw source rows before decoding and encoded buffers before allocation growth.
use anyhow::{ensure, Result};
use store::postgres::archive_rows::ArchiveRows;

pub(crate) struct ExportBounds {
    pub generation_bytes: usize,
    pub object_bytes: usize,
    pub rows_per_table: usize,
}
impl ExportBounds {
    pub(super) async fn check_source(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        schema: &str,
        table: &str,
        rows: ArchiveRows,
    ) -> Result<()> {
        // Sequence relations need a projected record because they have no composite row type.
        let query = format!(
            "SELECT * FROM ONLY {}.{}{}",
            super::quote_ident(schema),
            super::quote_ident(table),
            rows.predicate()
        );
        self.check_query(tx, &query).await
    }

    pub(super) async fn check_query(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        query: &str,
    ) -> Result<()> {
        let (rows, bytes): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT count(*)::bigint, coalesce(sum(octet_length(to_jsonb(t)::text)),0)::bigint FROM ({query}) AS t"
        )))
            .fetch_one(&mut **tx)
            .await?;
        ensure!(
            usize::try_from(rows)? <= self.rows_per_table
                && usize::try_from(bytes)? <= self.object_bytes,
            "raw archive source bound exceeded"
        );
        Ok(())
    }
}
pub(super) struct Buffer {
    bytes: Vec<u8>,
    limit: usize,
}
impl Buffer {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }
    pub(super) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}
impl std::io::Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self
            .bytes
            .len()
            .checked_add(bytes.len())
            .is_none_or(|size| size > self.limit)
        {
            return Err(std::io::Error::other("encoded archive byte bound exceeded"));
        }
        self.bytes.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.bytes.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bounded_legacy_capture_keeps_schema_and_standalone_turns_without_chat_rows() {
        use arrow::array::{Array as _, AsArray as _};
        use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
        use std::collections::HashMap;
        use uuid::Uuid;

        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let person = Uuid::now_v7();
            sqlx::query("INSERT INTO person(id,name,email,role) VALUES($1,'Synthetic Operator',$2,'owner')")
                .bind(person)
                .bind(format!("{person}@example.test"))
                .execute(pg.pool())
                .await
                .unwrap();
            let chat = store::assistant_chat::create(&pg, person).await.unwrap();
            sqlx::query("UPDATE assistant_chat SET title = 'Synthetic excluded title' WHERE id = $1")
                .bind(chat.id)
                .execute(pg.pool())
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO assistant_turn(id,person_id,assistant_chat_id,position,kind,content) VALUES
                (gen_random_uuid(), $1, $2, 1, 'prompt', repeat('x', 131072)),
                (gen_random_uuid(), $1, NULL, NULL, 'prompt', 'Synthetic standalone turn')",
            )
            .bind(person)
            .bind(chat.id)
            .execute(pg.pool())
            .await
            .unwrap();

            let bounds = ExportBounds {
                generation_bytes: 128 * 1024,
                object_bytes: 64 * 1024,
                rows_per_table: 1,
            };
            let captured = super::super::extract_with_bounds(
                pg.pool(),
                &["assistant_chat", "assistant_turn"],
                &super::super::NoPause,
                &HashMap::new(),
                Some(&bounds),
            )
            .await
            .unwrap();
            assert_eq!(captured.tables[0].1, 0);
            let chat_file = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(
                &captured.tables[0].2,
            ))
            .unwrap();
            assert!(chat_file.schema().index_of("title").is_ok());
            assert_eq!(chat_file.metadata().num_row_groups(), 0);
            assert_eq!(captured.tables[1].1, 1);
            let turns = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(
                &captured.tables[1].2,
            ))
            .unwrap()
            .build()
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
            let content = turns.column_by_name("content").unwrap().as_string::<i32>();
            assert_eq!(content.value(0), "Synthetic standalone turn");
            assert!(turns.column_by_name("assistant_chat_id").unwrap().is_null(0));
        })
        .await;
    }

    #[tokio::test]
    async fn bounded_sequence_capture_preserves_state_and_enforces_raw_limit() {
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let mut tx = pg.pool().begin().await.unwrap();
            sqlx::query("CREATE SEQUENCE public.bounded_probe_sequence START 17")
                .execute(&mut *tx)
                .await
                .unwrap();
            let bounds = ExportBounds {
                generation_bytes: 128 * 1024,
                object_bytes: 64 * 1024,
                rows_per_table: 1,
            };
            let (rows, parquet) = super::super::export_table_bounded(
                &mut tx,
                "public",
                "bounded_probe_sequence",
                None,
                Some(&bounds),
                ArchiveRows::All,
            )
            .await
            .unwrap();
            assert_eq!(rows, 1);
            assert!(!parquet.is_empty());
            let state: (i64, bool) =
                sqlx::query_as("SELECT last_value, is_called FROM public.bounded_probe_sequence")
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            assert_eq!(state, (17, false));
            let too_small = ExportBounds {
                object_bytes: 1,
                ..bounds
            };
            assert!(too_small
                .check_source(
                    &mut tx,
                    "public",
                    "bounded_probe_sequence",
                    ArchiveRows::All
                )
                .await
                .is_err());
            tx.rollback().await.unwrap();
        })
        .await;
    }

    #[test]
    fn a_write_past_the_byte_bound_is_refused() {
        use std::io::Write as _;
        let mut buffer = Buffer::new(2);
        buffer.write_all(b"ab").unwrap();
        assert!(buffer.write_all(b"c").is_err());
        assert_eq!(buffer.into_bytes(), b"ab");
    }

    /// A derived projection is refused by the same bounds as a stored relation.
    #[tokio::test]
    async fn a_projection_past_its_row_bound_is_refused_before_it_is_read() {
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let mut tx = pg.pool().begin().await.unwrap();
            let bounds = ExportBounds {
                generation_bytes: 128 * 1024,
                object_bytes: 64 * 1024,
                rows_per_table: 2,
            };
            let fields = [("label", "text")];
            let mut export = async |rows: i32, bounds: Option<&ExportBounds>| {
                let query =
                    format!("SELECT 'synthetic' || n AS label FROM generate_series(1, {rows}) n");
                super::super::export_derived_bounded(&mut tx, &query, &fields, "label", bounds)
                    .await
            };
            assert_eq!(export(2, Some(&bounds)).await.unwrap().0, 2);
            assert_eq!(export(3, None).await.unwrap().0, 3);
            let error = export(3, Some(&bounds)).await.unwrap_err().to_string();
            assert_eq!(error, "raw archive source bound exceeded");
        })
        .await;
    }
}
