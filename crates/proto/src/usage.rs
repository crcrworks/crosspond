//! Token usage and API-equivalent cost reports (issue #680).
//!
//! The engine keeps usage in its own append-only local store; these are the
//! wire shapes the UI reads and the report API returns. Subscription plan
//! windows (`PlanUsage`) are a separate concern and never appear here.

use serde::{Deserialize, Serialize};

/// One usage update's four token buckets. Missing fields are unknown (`None`),
/// distinct from a reported zero.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTokens {
    #[serde(default)]
    pub uncached_input: Option<u64>,
    #[serde(default)]
    pub cached_input: Option<u64>,
    #[serde(default)]
    pub cache_creation: Option<u64>,
    #[serde(default)]
    pub output: Option<u64>,
}

impl UsageTokens {
    /// Tokens that represent processing work: everything except cache reads.
    pub fn active_tokens(&self) -> u64 {
        self.uncached_input
            .unwrap_or(0)
            .saturating_add(self.cache_creation.unwrap_or(0))
            .saturating_add(self.output.unwrap_or(0))
    }

    /// All tokens, including cache reads.
    pub fn total_tokens(&self) -> u64 {
        self.active_tokens()
            .saturating_add(self.cached_input.unwrap_or(0))
    }

    pub fn is_complete(&self) -> bool {
        self.uncached_input.is_some()
            && self.cached_input.is_some()
            && self.cache_creation.is_some()
            && self.output.is_some()
    }

    pub fn is_zero(&self) -> bool {
        self.total_tokens() == 0
    }
}

/// Aggregated figures for a set of usage records. `cost_usd` is `None` when no
/// record in the set could be priced (`No cost estimate`), never zero.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotals {
    pub records: u64,
    pub sessions: u64,
    pub turns: u64,
    /// Turns seen with no billable usage (a recorded all-zero update).
    pub turns_without_usage: u64,
    /// Records missing any of the four token buckets.
    pub incomplete_records: u64,
    /// Records with no token price or reported cost.
    pub unpriced_records: u64,
    pub priced_records: u64,
    pub uncached_input_tokens: u64,
    pub cached_input_tokens: u64,
    pub cache_creation_tokens: u64,
    pub output_tokens: u64,
    /// The primary metric: all tokens except cache reads.
    pub active_tokens: u64,
    /// All tokens, including cache reads.
    pub total_tokens: u64,
    /// USD API-equivalent estimate, or `None` when nothing in the set was priced.
    pub cost_usd: Option<f64>,
}

impl UsageTotals {
    pub fn add_record(&mut self, tokens: &UsageTokens, cost_usd: Option<f64>, priced: bool) {
        self.records += 1;
        if !tokens.is_complete() {
            self.incomplete_records += 1;
        }
        if priced {
            self.priced_records += 1;
            self.cost_usd = Some(self.cost_usd.unwrap_or(0.0) + cost_usd.unwrap_or(0.0));
        } else {
            self.unpriced_records += 1;
        }
        self.uncached_input_tokens = self
            .uncached_input_tokens
            .saturating_add(tokens.uncached_input.unwrap_or(0));
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(tokens.cached_input.unwrap_or(0));
        self.cache_creation_tokens = self
            .cache_creation_tokens
            .saturating_add(tokens.cache_creation.unwrap_or(0));
        self.output_tokens = self
            .output_tokens
            .saturating_add(tokens.output.unwrap_or(0));
        self.active_tokens = self
            .active_tokens
            .saturating_add(tokens.active_tokens());
        self.total_tokens = self.total_tokens.saturating_add(tokens.total_tokens());
    }

    pub fn add(&mut self, other: &UsageTotals) {
        self.records += other.records;
        self.sessions += other.sessions;
        self.turns += other.turns;
        self.turns_without_usage += other.turns_without_usage;
        self.incomplete_records += other.incomplete_records;
        self.unpriced_records += other.unpriced_records;
        self.priced_records += other.priced_records;
        self.uncached_input_tokens = self
            .uncached_input_tokens
            .saturating_add(other.uncached_input_tokens);
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(other.cached_input_tokens);
        self.cache_creation_tokens = self
            .cache_creation_tokens
            .saturating_add(other.cache_creation_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.active_tokens = self.active_tokens.saturating_add(other.active_tokens);
        self.total_tokens = self.total_tokens.saturating_add(other.total_tokens);
        if let Some(cost) = other.cost_usd {
            self.cost_usd = Some(self.cost_usd.unwrap_or(0.0) + cost);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageDayRow {
    /// Local calendar day, `YYYY-MM-DD` in the report's timezone.
    pub day: String,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageModelRow {
    pub provider: String,
    pub model: Option<String>,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBotRow {
    pub bot_id: Option<String>,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageDayProviderRow {
    pub day: String,
    pub provider: String,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    pub from_ms: i64,
    pub to_ms: i64,
    pub timezone: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    pub totals: UsageTotals,
    pub days: Vec<UsageDayRow>,
    pub models: Vec<UsageModelRow>,
    pub bots: Vec<UsageBotRow>,
    pub day_providers: Vec<UsageDayProviderRow>,
}
