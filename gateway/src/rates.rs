//! The dated rate table every Vertex completion is priced from.
//!
//! Rates are integer USD micros per million tokens, so a sub-cent list price
//! such as $0.11 per `MTok` is exact. Each row cites Google's partner-model
//! price page (<https://cloud.google.com/model-garden/partner-models/pricing>,
//! Anthropic's Claude models section) as read on its effective date. A price
//! change is a new dated row; an older row keeps pricing the completions
//! written before it.
//!
//! A row names one model on one Vertex location. An unlisted model or
//! location resolves to nothing, and a provider built on it refuses to
//! construct: no completion runs at a guessed price.

use chrono::{DateTime, NaiveDate, Utc};

use crate::CompletionResult;

/// Claude Sonnet 5.5 on the Vertex partner-model catalog.
pub const SONNET_5_5: &str = "claude-sonnet-5-5";

/// One price per token class, in integer USD micros per million tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MicroRates {
    pub input: u64,
    pub output: u64,
    /// A cache write that lives five minutes.
    pub cache_write_5m: u64,
    /// A cache write that lives one hour.
    pub cache_write_1h: u64,
    pub cache_read: u64,
}

/// A long-context tier: once a request's input reaches `threshold` tokens,
/// every token of that request is priced at `rates`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LongContext {
    pub threshold: u64,
    pub rates: MicroRates,
}

/// One row of the rate table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateRow {
    pub model: &'static str,
    /// The Vertex location as it appears in the resource path: `global`,
    /// or a multi-region such as `us`.
    pub location: &'static str,
    /// The first day this row prices.
    pub effective: NaiveDate,
    pub rates: MicroRates,
    /// `None` for a model priced the same at every context length.
    pub long_context: Option<LongContext>,
}

const fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    match NaiveDate::from_ymd_opt(year, month, day) {
        Some(date) => date,
        None => panic!("a calendar date"),
    }
}

/// The checked-in table, read from Google's price page on each row's
/// effective date.
pub const RATE_TABLE: &[RateRow] = &[
    // Global endpoint, read 2026-12-05. The Legal Sandbox serves here.
    RateRow {
        model: SONNET_5_5,
        location: "global",
        effective: day(2026, 12, 5),
        rates: MicroRates {
            input: 2_000_000,
            output: 10_000_000,
            cache_write_5m: 2_500_000,
            cache_write_1h: 4_000_000,
            cache_read: 100_000,
        },
        long_context: None,
    },
    // US multi-region endpoint, read 2026-12-05. The Matter Workspace
    // serves here so client confidences stay in the US.
    RateRow {
        model: SONNET_5_5,
        location: "us",
        effective: day(2026, 12, 5),
        rates: MicroRates {
            input: 2_200_000,
            output: 11_000_000,
            cache_write_5m: 2_750_000,
            cache_write_1h: 4_400_000,
            cache_read: 110_000,
        },
        long_context: None,
    },
];

/// Why no rate applies.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("no rate is listed for model {model} at location {location} on {at}")]
pub struct UnlistedRate {
    pub model: String,
    pub location: String,
    pub at: NaiveDate,
}

/// The row of `table` that prices `model` at `location` at instant `at`: the
/// latest row whose effective date is on or before `at`'s UTC date.
///
/// # Errors
///
/// [`UnlistedRate`] when no row matches.
pub fn resolve_in(
    table: &[RateRow],
    model: &str,
    location: &str,
    at: DateTime<Utc>,
) -> Result<RateRow, UnlistedRate> {
    let date = at.date_naive();
    table
        .iter()
        .filter(|row| row.model == model && row.location == location && row.effective <= date)
        .max_by_key(|row| row.effective)
        .copied()
        .ok_or_else(|| UnlistedRate {
            model: model.to_string(),
            location: location.to_string(),
            at: date,
        })
}

/// [`resolve_in`] over [`RATE_TABLE`].
///
/// # Errors
///
/// [`UnlistedRate`] when no row matches.
pub fn resolve(model: &str, location: &str, at: DateTime<Utc>) -> Result<RateRow, UnlistedRate> {
    resolve_in(RATE_TABLE, model, location, at)
}

impl RateRow {
    /// The rates that apply to a request that read `input_side` tokens
    /// (fresh input, cache writes, and cache reads together).
    #[must_use]
    pub fn rates_for(&self, input_side: u64) -> MicroRates {
        match self.long_context {
            Some(tier) if input_side >= tier.threshold => tier.rates,
            _ => self.rates,
        }
    }

    /// The highest per-token rates this row can charge, for a worst-case
    /// estimate made before the request's size is known.
    #[must_use]
    pub fn ceiling(&self) -> MicroRates {
        let Some(tier) = self.long_context else {
            return self.rates;
        };
        let (a, b) = (self.rates, tier.rates);
        MicroRates {
            input: a.input.max(b.input),
            output: a.output.max(b.output),
            cache_write_5m: a.cache_write_5m.max(b.cache_write_5m),
            cache_write_1h: a.cache_write_1h.max(b.cache_write_1h),
            cache_read: a.cache_read.max(b.cache_read),
        }
    }

    /// The most a completion can cost before its size is known: `input_bytes`
    /// of request, each counted as a token billed at the dearest input-side
    /// rate (a token is never shorter than a byte), plus `max_output` tokens
    /// at the dearest output rate. Rounded up once, like [`Self::cost_micros`].
    #[must_use]
    pub fn worst_case_micros(&self, input_bytes: u64, max_output: u64) -> u64 {
        let top = self.ceiling();
        let input = top.input.max(top.cache_write_5m).max(top.cache_write_1h);
        let total = u128::from(input_bytes) * u128::from(input)
            + u128::from(max_output) * u128::from(top.output);
        u64::try_from(total.div_ceil(1_000_000)).unwrap_or(u64::MAX)
    }

    /// One completion's cost in USD micros: every token count times its
    /// rate, summed, divided by a million, and rounded up once.
    #[must_use]
    pub fn cost_micros(&self, usage: &CompletionResult) -> u64 {
        let input_side = usage
            .input_tokens
            .saturating_add(usage.cache_write_5m_tokens)
            .saturating_add(usage.cache_write_1h_tokens)
            .saturating_add(usage.cache_read_tokens);
        let rates = self.rates_for(input_side);
        let product = |tokens: u64, rate: u64| u128::from(tokens) * u128::from(rate);
        let total = product(usage.input_tokens, rates.input)
            + product(usage.output_tokens, rates.output)
            + product(usage.cache_write_5m_tokens, rates.cache_write_5m)
            + product(usage.cache_write_1h_tokens, rates.cache_write_1h)
            + product(usage.cache_read_tokens, rates.cache_read);
        u64::try_from(total.div_ceil(1_000_000)).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(year: i32, month: u32, day: u32) -> DateTime<Utc> {
        NaiveDate::from_ymd_opt(year, month, day)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc()
    }

    fn usage(input: u64, output: u64, write_5m: u64, read: u64) -> CompletionResult {
        CompletionResult {
            input_tokens: input,
            output_tokens: output,
            cache_write_5m_tokens: write_5m,
            cache_read_tokens: read,
            ..CompletionResult::default()
        }
    }

    #[test]
    fn sonnet_on_us_prices_every_token_class_to_the_micro() {
        let row = resolve(SONNET_5_5, "us", at(2026, 12, 5)).unwrap();
        // 1,000 × 2.20 + 2,000 × 0.11 + 500 × 2.75 + 300 × 11.00 per MTok:
        // 2,200 + 220 + 1,375 + 3,300 = 7,095 micros, exactly.
        assert_eq!(row.cost_micros(&usage(1_000, 300, 500, 2_000)), 7_095);
        // A fraction of a micro rounds up once: one cache-read token is
        // 0.11 micros.
        assert_eq!(row.cost_micros(&usage(0, 0, 0, 1)), 1);
        assert_eq!(row.cost_micros(&usage(0, 0, 0, 0)), 0);
    }

    #[test]
    fn a_tiered_row_prices_every_token_long_once_input_reaches_the_threshold() {
        let base = MicroRates {
            input: 100_000,
            output: 500_000,
            cache_write_5m: 125_000,
            cache_write_1h: 200_000,
            cache_read: 10_000,
        };
        let long = MicroRates {
            input: 500_000,
            output: 2_500_000,
            cache_write_5m: 625_000,
            cache_write_1h: 1_000_000,
            cache_read: 50_000,
        };
        let row = RateRow {
            model: "synthetic-tiered",
            location: "us",
            effective: day(2026, 1, 1),
            rates: base,
            long_context: Some(LongContext {
                threshold: 100_000,
                rates: long,
            }),
        };
        // Below the threshold: 99,999 × 0.10 + 1,000 × 0.50 = 9,999.9 + 500.
        assert_eq!(row.cost_micros(&usage(99_999, 1_000, 0, 0)), 10_500);
        // At the threshold, counting cache reads toward input, every token
        // moves to the long rate, output included:
        // 90,000 × 0.50 + 10,000 × 0.05 + 1,000 × 2.50.
        assert_eq!(row.cost_micros(&usage(90_000, 1_000, 0, 10_000)), 48_000);
        assert_eq!(row.ceiling(), long);
    }

    #[test]
    fn the_worst_case_covers_any_completion_of_that_size() {
        let row = resolve(SONNET_5_5, "us", at(2026, 12, 5)).unwrap();
        // 10,000 bytes at the 1-hour cache-write rate (4.40) and 4,096
        // output tokens at 11.00 per MTok: 44,000 + 45,056.
        assert_eq!(row.worst_case_micros(10_000, 4_096), 89_056);
        let actual = row.cost_micros(&usage(9_000, 4_096, 1_000, 0));
        assert!(actual <= row.worst_case_micros(10_000, 4_096));
    }

    #[test]
    fn an_unlisted_model_location_or_date_resolves_to_nothing() {
        assert!(resolve("claude-unlisted", "us", at(2026, 12, 5)).is_err());
        assert!(resolve(SONNET_5_5, "eu", at(2026, 12, 5)).is_err());
        assert!(resolve(SONNET_5_5, "us", at(2026, 12, 4)).is_err());
    }

    #[test]
    fn the_latest_effective_row_wins() {
        let mut later = RATE_TABLE[1];
        later.effective = day(2027, 3, 1);
        later.rates.input = 1;
        let table = [RATE_TABLE[1], later];
        assert_eq!(
            resolve_in(&table, SONNET_5_5, "us", at(2027, 2, 28))
                .unwrap()
                .rates
                .input,
            2_200_000
        );
        assert_eq!(
            resolve_in(&table, SONNET_5_5, "us", at(2027, 3, 1))
                .unwrap()
                .rates
                .input,
            1
        );
    }
}
