//! Token usage and cost recording (issue #680).
//!
//! Four pieces, each separately checked:
//! - [`pricing`]: the bundled static price table (source URL, verification
//!   date, long-context tier and scheduled changes) and record-time basis;
//! - [`store`]: the engine-local append-only SQLite store, checkpoint delta
//!   conversion for cumulative providers, baselines and dedupe digestion;
//! - [`report`]: one-pass aggregation by day (viewer timezone), bot, model and
//!   day×provider, with the cache-read-excluded primary metric;
//! - this module's [`UsageQuery`] / [`UsageStore`] surface the RPC serves.
//!
//! `PlanUsage` (subscription windows) stays on its own account surface and is
//! never folded into these records; cost here is always a USD API-equivalent
//! estimate or absent (`No cost estimate`), never subscription spend.

pub mod pricing;
pub mod report;
pub mod store;

pub use pricing::{normalize_model, provider_for_harness, PRICES};
pub use report::local_day_start_ms;
pub use store::{RecordOutcome, StoredUsage, UsageStore, UsageUpdate};

/// Filter for [`UsageStore::report`]. `from_ms` is inclusive, `to_ms`
/// exclusive. Either an IANA `timezone` or a fixed `utc_offset_minutes`
/// decides the calendar day boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageQuery {
    pub from_ms: i64,
    pub to_ms: i64,
    pub timezone: String,
    pub utc_offset_minutes: Option<i32>,
    pub bot_id: Option<String>,
}

pub use zeron_proto::UsageReport;
