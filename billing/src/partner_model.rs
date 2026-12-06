//! The GCP billing export's Vertex AI partner-model (Anthropic) charges for one
//! invoice month, read in exact decimals in the export's own currency, and the
//! comparison against what [Workspace Credit] debited for the same month.
//!
//! A variance above the threshold is for the lawyer: a rate change on Google's
//! price page shows up here first, and its remedy is a new dated row in the
//! gateway's rate table, never a retroactive client charge.
//!
//! [Workspace Credit]: ../../docs/glossary/workspace-credit.md

use std::collections::BTreeSet;
use std::str::FromStr;

use anyhow::{Context, Result};
use rust_decimal::Decimal;

use crate::gcp_cost::{cell_str, BillingClient};

/// One partner-model SKU's gross cost for the month, as the export states it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportSku {
    pub currency: String,
    pub sku: String,
    pub cost: Decimal,
}

/// The variance at or under which a month reconciles quietly: one dollar, or
/// one percent of the export's total, whichever is crossed first raises it.
const ALERT_ABSOLUTE: Decimal = Decimal::ONE;

/// Why a month needs the lawyer's review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Alert {
    /// The export's currency is not USD, or the month spans several, so the
    /// USD debits cannot be compared to it.
    Currency(Vec<String>),
    /// The variance exceeds one dollar or one percent of the export.
    Threshold,
}

/// One month's comparison. `charged` is what Workspace Credit debited in
/// USD; `billed` is the export's total; `variance` is `charged - billed`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variance {
    pub currencies: Vec<String>,
    pub charged: Decimal,
    pub billed: Decimal,
    pub variance: Decimal,
    pub alert: Option<Alert>,
}

/// Compare `charged_micros` of USD debits with the export's partner-model
/// SKUs for the same month. Everything is a decimal; the currency comes from
/// the export rows.
#[must_use]
pub fn reconcile(charged_micros: i64, export: &[ExportSku]) -> Variance {
    let charged = Decimal::new(charged_micros, 6);
    let billed: Decimal = export.iter().map(|row| row.cost).sum();
    let variance = charged - billed;
    let currencies: Vec<String> = export
        .iter()
        .map(|row| row.currency.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let alert = if currencies.len() > 1 || currencies.iter().any(|currency| currency != "USD") {
        Some(Alert::Currency(currencies.clone()))
    } else if variance.abs() > ALERT_ABSOLUTE || variance.abs() * Decimal::ONE_HUNDRED > billed {
        Some(Alert::Threshold)
    } else {
        None
    };
    Variance {
        currencies,
        charged,
        billed,
        variance,
        alert,
    }
}

/// The partner-model SQL for one invoice month (`YYYYMM`). The cost is summed
/// as `NUMERIC` and returned as a string so no float touches it; it is gross
/// of credits, as the rate table prices list cost.
#[must_use]
pub fn format_partner_model_sql(table: &str, invoice_month: &str) -> String {
    format!(
        "SELECT currency, sku.description AS sku, \
         CAST(SUM(CAST(cost AS NUMERIC)) AS STRING) AS cost \
         FROM `{table}` \
         WHERE invoice.month = '{invoice_month}' \
           AND service.description = 'Vertex AI' \
           AND LOWER(sku.description) LIKE '%claude%' \
         GROUP BY currency, sku ORDER BY currency, sku"
    )
}

/// Parse the `[currency, sku, cost]` rows of [`format_partner_model_sql`].
///
/// # Errors
///
/// A row without a currency or with a cost that is not an exact decimal.
pub fn parse_partner_model_rows(resp: &serde_json::Value) -> Result<Vec<ExportSku>> {
    let Some(rows) = resp.get("rows").and_then(serde_json::Value::as_array) else {
        return Ok(Vec::new());
    };
    rows.iter()
        .map(|row| {
            let cells = row
                .get("f")
                .and_then(serde_json::Value::as_array)
                .context("billing row missing `f` cell array")?;
            let currency = cell_str(cells, 0).context("billing row missing currency")?;
            let cost = cell_str(cells, 2).context("billing row missing cost")?;
            Ok(ExportSku {
                currency: currency.to_owned(),
                sku: cell_str(cells, 1).unwrap_or("(unknown)").to_owned(),
                cost: Decimal::from_str(cost)
                    .with_context(|| format!("billing cost is not a decimal: {cost}"))?,
            })
        })
        .collect()
}

impl BillingClient {
    /// The month's Vertex AI partner-model (Anthropic) SKUs from one export
    /// `table`, for `invoice_month` as `YYYYMM`.
    ///
    /// # Errors
    ///
    /// The query fails or returns a row [`parse_partner_model_rows`] refuses.
    pub async fn partner_model_month(
        &self,
        table: &str,
        invoice_month: &str,
    ) -> Result<Vec<ExportSku>> {
        let json = self
            .run_query(&format_partner_model_sql(table, invoice_month))
            .await?;
        parse_partner_model_rows(&json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rows(cells: &[(&str, &str, &str)]) -> serde_json::Value {
        json!({ "jobComplete": true, "rows": cells.iter().map(|(currency, sku, cost)| {
            json!({ "f": [ {"v": currency}, {"v": sku}, {"v": cost} ] })
        }).collect::<Vec<_>>() })
    }

    fn export(cells: &[(&str, &str, &str)]) -> Vec<ExportSku> {
        parse_partner_model_rows(&rows(cells)).unwrap()
    }

    #[test]
    fn matching_totals_reconcile_and_two_percent_raises_the_alert() {
        let fixture = export(&[
            ("USD", "Claude Sonnet 5.5 Input Tokens", "60.000000"),
            ("USD", "Claude Sonnet 5.5 Output Tokens", "40.000000"),
        ]);
        let matched = reconcile(100_000_000, &fixture);
        assert_eq!(matched.variance, Decimal::ZERO);
        assert_eq!(matched.alert, None);
        let drifted = reconcile(102_000_000, &fixture);
        assert_eq!(drifted.variance, Decimal::new(2, 0));
        assert_eq!(drifted.alert, Some(Alert::Threshold));
        let small = export(&[("USD", "Claude Sonnet 5.5 Input Tokens", "10.00")]);
        assert_eq!(reconcile(10_200_000, &small).alert, Some(Alert::Threshold));
        assert_eq!(reconcile(10_050_000, &small).alert, None);
    }

    #[test]
    fn amounts_compare_as_exact_decimals() {
        let fixture = export(&[
            ("USD", "Claude Sonnet 5.5 Input Tokens", "0.1"),
            ("USD", "Claude Sonnet 5.5 Output Tokens", "0.2"),
        ]);
        let variance = reconcile(300_000, &fixture);
        assert_eq!(variance.billed, Decimal::new(3, 1));
        assert_eq!(variance.variance, Decimal::ZERO);
        assert!(parse_partner_model_rows(&rows(&[("USD", "sku", "1e400")])).is_err());
    }

    #[test]
    fn the_export_currency_is_read_not_assumed() {
        let euros = export(&[("EUR", "Claude Sonnet 5.5 Input Tokens", "100.00")]);
        let variance = reconcile(100_000_000, &euros);
        assert_eq!(variance.currencies, vec!["EUR".to_owned()]);
        assert_eq!(
            variance.alert,
            Some(Alert::Currency(vec!["EUR".to_owned()]))
        );
        let mixed = export(&[("EUR", "a", "1"), ("USD", "b", "1")]);
        assert!(matches!(
            reconcile(0, &mixed).alert,
            Some(Alert::Currency(_))
        ));
        assert!(parse_partner_model_rows(
            &json!({"rows": [{"f": [{"v": null}, {"v": "s"}, {"v": "1"}]}]})
        )
        .is_err());
        assert_eq!(parse_partner_model_rows(&json!({})).unwrap(), Vec::new());
    }

    #[tokio::test]
    async fn the_month_query_reads_partner_model_skus_as_strings() {
        use std::sync::Arc;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/bigquery/v2/projects/test-proj/queries"))
            .respond_with(ResponseTemplate::new(200).set_body_json(rows(&[(
                "USD",
                "Claude Sonnet 5.5 Input Tokens",
                "1.234567891",
            )])))
            .expect(1)
            .mount(&server)
            .await;
        let client = BillingClient::new(
            "test-proj",
            Arc::new(crate::StaticToken("fake-token".into())),
        )
        .with_base_url(server.uri());
        let skus = client
            .partner_model_month("p.ds.t", "202611")
            .await
            .unwrap();
        assert_eq!(skus[0].cost, Decimal::from_str("1.234567891").unwrap());
        let request = &server.received_requests().await.unwrap()[0];
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        let sql = body["query"].as_str().unwrap();
        assert!(sql.contains("invoice.month = '202611'"), "{sql}");
        assert!(sql.contains("AS NUMERIC"), "{sql}");
    }
}
