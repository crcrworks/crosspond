//! Read-time one-pass aggregation for the Usage API (issue #680).
//!
//! Totals, daily rows (in the viewer's timezone), per-model, per-bot and
//! day×provider rows are all derived from the filtered records in one pass.
//! The primary metric (`activeTokens`) excludes cache reads; cache reads stay
//! in `cachedInputTokens` and `totalTokens`. Missing cost stays `None`.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use zeron_proto::{
    UsageBotRow, UsageDayProviderRow, UsageDayRow, UsageModelRow, UsageReport, UsageTotals,
};

use super::store::StoredUsage;
use super::UsageQuery;

enum Zone {
    Iana(Tz),
    Fixed(FixedOffset),
}

impl Zone {
    fn parse(query: &UsageQuery) -> Result<Self, String> {
        if let Some(minutes) = query.utc_offset_minutes {
            let offset = FixedOffset::east_opt(minutes.saturating_mul(60))
                .ok_or_else(|| format!("invalid utc offset: {minutes} minutes"))?;
            return Ok(Self::Fixed(offset));
        }
        let name = if query.timezone.trim().is_empty() {
            "UTC"
        } else {
            query.timezone.trim()
        };
        name.parse::<Tz>()
            .map(Self::Iana)
            .map_err(|_| format!("unknown timezone: {name} (use an IANA name like Asia/Tokyo)"))
    }

    fn day_of(&self, at_ms: i64) -> String {
        let at = Utc
            .timestamp_millis_opt(at_ms)
            .single()
            .unwrap_or_else(Utc::now);
        match self {
            Self::Iana(tz) => at.with_timezone(tz).format("%Y-%m-%d").to_string(),
            Self::Fixed(offset) => at.with_timezone(offset).format("%Y-%m-%d").to_string(),
        }
    }

    fn date_of(&self, at_ms: i64) -> NaiveDate {
        let at = Utc
            .timestamp_millis_opt(at_ms)
            .single()
            .unwrap_or_else(Utc::now);
        match self {
            Self::Iana(tz) => at.with_timezone(tz).date_naive(),
            Self::Fixed(offset) => at.with_timezone(offset).date_naive(),
        }
    }
}

#[derive(Default)]
struct Acc {
    totals: UsageTotals,
    sessions: HashSet<String>,
    turns: HashSet<String>,
    turn_active: HashMap<String, u64>,
}

impl Acc {
    fn push(&mut self, row: &StoredUsage) {
        let priced = row.cost_usd.is_some();
        self.totals
            .add_record(&row.tokens, row.cost_usd, priced);
        if let Some(session) = row.session_id.as_ref().filter(|id| !id.is_empty()) {
            self.sessions.insert(session.clone());
        }
        if let Some(turn) = row.turn_id.as_ref().filter(|id| !id.is_empty()) {
            self.turns.insert(turn.clone());
            *self.turn_active.entry(turn.clone()).or_default() += row.tokens.active_tokens();
        }
    }

    fn finish(mut self) -> UsageTotals {
        self.totals.sessions = self.sessions.len() as u64;
        self.totals.turns = self.turns.len() as u64;
        self.totals.turns_without_usage = self
            .turn_active
            .values()
            .filter(|active| **active == 0)
            .count() as u64;
        self.totals
    }
}

pub fn build(query: &UsageQuery, rows: Vec<StoredUsage>) -> Result<UsageReport, String> {
    if query.to_ms <= query.from_ms {
        return Err("the usage range must end after it starts".into());
    }
    let zone = Zone::parse(query)?;
    let mut totals = Acc::default();
    let mut days: BTreeMap<String, Acc> = BTreeMap::new();
    // Fill each local calendar day the range touches, so a daily table or
    // chart has a row for quiet days too.
    let first = zone.date_of(query.from_ms);
    let last = zone.date_of(query.to_ms.saturating_sub(1));
    let mut date = first;
    while date <= last {
        days.insert(date.format("%Y-%m-%d").to_string(), Acc::default());
        date += Duration::days(1);
    }
    let mut models: HashMap<(String, Option<String>), Acc> = HashMap::new();
    let mut bots: HashMap<Option<String>, Acc> = HashMap::new();
    let mut day_providers: BTreeMap<(String, String), Acc> = BTreeMap::new();

    for row in &rows {
        let day = zone.day_of(row.occurred_at_ms);
        totals.push(row);
        days.entry(day.clone()).or_default().push(row);
        models
            .entry((row.harness.clone(), row.model.clone()))
            .or_default()
            .push(row);
        bots.entry(row.bot_id.clone()).or_default().push(row);
        day_providers
            .entry((day, row.harness.clone()))
            .or_default()
            .push(row);
    }

    let mut model_rows: Vec<UsageModelRow> = models
        .into_iter()
        .map(|((provider, model), acc)| UsageModelRow {
            provider,
            model,
            totals: acc.finish(),
        })
        .collect();
    model_rows.sort_by(|a, b| {
        b.totals
            .active_tokens
            .cmp(&a.totals.active_tokens)
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.model.cmp(&b.model))
    });

    let mut bot_rows: Vec<UsageBotRow> = bots
        .into_iter()
        .map(|(bot_id, acc)| UsageBotRow {
            bot_id,
            totals: acc.finish(),
        })
        .collect();
    bot_rows.sort_by(|a, b| {
        b.totals
            .active_tokens
            .cmp(&a.totals.active_tokens)
            .then_with(|| a.bot_id.cmp(&b.bot_id))
    });

    let day_rows: Vec<UsageDayRow> = days
        .into_iter()
        .map(|(day, acc)| UsageDayRow {
            day,
            totals: acc.finish(),
        })
        .collect();
    let day_provider_rows: Vec<UsageDayProviderRow> = day_providers
        .into_iter()
        .map(|((day, provider), acc)| UsageDayProviderRow {
            day,
            provider,
            totals: acc.finish(),
        })
        .collect();

    Ok(UsageReport {
        from_ms: query.from_ms,
        to_ms: query.to_ms,
        timezone: match &zone {
            Zone::Iana(tz) => tz.name().to_string(),
            Zone::Fixed(offset) => offset.to_string(),
        },
        bot_id: query.bot_id.clone(),
        totals: totals.finish(),
        days: day_rows,
        models: model_rows,
        bots: bot_rows,
        day_providers: day_provider_rows,
    })
}

/// Convenience for RPC callers: epoch ms for local midnight of `date` in a
/// timezone, or UTC when the zone cannot be parsed.
#[allow(dead_code)]
pub fn local_day_start_ms(date: NaiveDate, timezone: &str) -> i64 {
    let timezone = timezone.parse::<Tz>().unwrap_or(chrono_tz::UTC);
    timezone
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
        .earliest()
        .map(|at| at.with_timezone(&Utc).timestamp_millis())
        .unwrap_or_else(|| {
            Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
                .timestamp_millis()
        })
}

#[allow(dead_code)]
fn _unused(_: DateTime<Utc>) -> i32 {
    Utc::now().year()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::store::{RecordOutcome, UsageStore, UsageUpdate};
    use zeron_proto::UsageTokens;

    fn record(
        store: &UsageStore,
        bot: &str,
        chat: &str,
        harness: &str,
        model: &str,
        at_ms: i64,
        tokens: UsageTokens,
    ) {
        let update = UsageUpdate {
            bot_id: Some(bot.into()),
            chat_id: chat.into(),
            session_id: Some(format!("s-{chat}")),
            turn_id: Some(format!("t-{at_ms}")),
            harness: harness.into(),
            model: Some(model.into()),
            occurred_at_ms: at_ms,
            tokens,
            reported_cost_usd: None,
            cumulative: false,
            counter_id: None,
        };
        assert!(matches!(
            store.record_sync(&update).unwrap(),
            RecordOutcome::Inserted(_)
        ));
    }

    #[test]
    fn groups_by_day_timezone_bot_model_and_provider_with_cache_read_excluded() {
        let dir = tempfile::tempdir().unwrap();
        let store = UsageStore::new(dir.path());
        // 2026-06-15 23:30 UTC is 2026-06-16 08:30 in Asia/Tokyo.
        let late_utc = Utc
            .with_ymd_and_hms(2026, 6, 15, 23, 30, 0)
            .unwrap()
            .timestamp_millis();
        let earlier = Utc
            .with_ymd_and_hms(2026, 6, 15, 10, 0, 0)
            .unwrap()
            .timestamp_millis();
        record(
            &store,
            "umi",
            "chat-1",
            "claude-code",
            "claude-sonnet-4-5",
            earlier,
            UsageTokens {
                uncached_input: Some(1_000),
                cached_input: Some(40_000),
                cache_creation: Some(500),
                output: Some(200),
            },
        );
        record(
            &store,
            "sora",
            "chat-2",
            "codex",
            "gpt-5",
            late_utc,
            UsageTokens {
                uncached_input: Some(300),
                cached_input: Some(2_000),
                cache_creation: Some(0),
                output: Some(100),
            },
        );

        let query = UsageQuery {
            from_ms: Utc
                .with_ymd_and_hms(2026, 6, 15, 0, 0, 0)
                .unwrap()
                .timestamp_millis(),
            to_ms: Utc
                .with_ymd_and_hms(2026, 6, 17, 0, 0, 0)
                .unwrap()
                .timestamp_millis(),
            timezone: "Asia/Tokyo".into(),
            utc_offset_minutes: None,
            bot_id: None,
        };
        let report = store.report(&query).unwrap();
        assert_eq!(report.totals.records, 2);
        assert_eq!(report.totals.active_tokens, 1_000 + 500 + 200 + 300 + 0 + 100);
        assert_eq!(report.totals.total_tokens, 41_700 + 2_400);
        assert_eq!(report.totals.cached_input_tokens, 42_000);
        assert!(report.totals.cost_usd.unwrap() > 0.0);

        // The late UTC record lands on Jun 16 in Tokyo, yesterday in UTC.
        let jun16 = report.days.iter().find(|d| d.day == "2026-06-16").unwrap();
        assert_eq!(jun16.totals.records, 1);
        assert_eq!(jun16.totals.active_tokens, 400);
        let jun15 = report.days.iter().find(|d| d.day == "2026-06-15").unwrap();
        assert_eq!(jun15.totals.records, 1);

        assert_eq!(report.bots.len(), 2);
        assert_eq!(report.models.len(), 2);
        assert_eq!(report.day_providers.len(), 2);
        assert!(report.day_providers.iter().any(|row| row.day == "2026-06-16" && row.provider == "codex"));

        // Bot filter narrows every breakdown.
        let filtered = store
            .report(&UsageQuery {
                bot_id: Some("umi".into()),
                ..query
            })
            .unwrap();
        assert_eq!(filtered.totals.records, 1);
        assert_eq!(filtered.bots.len(), 1);
        assert_eq!(filtered.totals.active_tokens, 1_700);
    }

    #[test]
    fn fixed_utc_offset_shifts_day_boundaries_like_iana() {
        let dir = tempfile::tempdir().unwrap();
        let store = UsageStore::new(dir.path());
        let at = Utc
            .with_ymd_and_hms(2026, 6, 15, 23, 30, 0)
            .unwrap()
            .timestamp_millis();
        record(
            &store,
            "umi",
            "chat",
            "codex",
            "gpt-5",
            at,
            UsageTokens {
                uncached_input: Some(10),
                cached_input: Some(0),
                cache_creation: Some(0),
                output: Some(1),
            },
        );
        let report = store
            .report(&UsageQuery {
                from_ms: at - 86_400_000,
                to_ms: at + 86_400_000,
                timezone: "UTC".into(),
                utc_offset_minutes: Some(540),
                bot_id: None,
            })
            .unwrap();
        assert_eq!(
            report
                .days
                .iter()
                .find(|day| day.day == "2026-06-16")
                .unwrap()
                .totals
                .records,
            1
        );
    }

    #[test]
    fn unpriced_records_leave_cost_none_and_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let store = UsageStore::new(dir.path());
        record(
            &store,
            "umi",
            "chat",
            "claude-code",
            "unknown-model",
            Utc.with_ymd_and_hms(2026, 6, 15, 10, 0, 0).unwrap().timestamp_millis(),
            UsageTokens {
                uncached_input: Some(100),
                cached_input: Some(0),
                cache_creation: Some(0),
                output: Some(10),
            },
        );
        let report = store
            .report(&UsageQuery {
                from_ms: Utc.with_ymd_and_hms(2026, 6, 15, 0, 0, 0).unwrap().timestamp_millis(),
                to_ms: Utc.with_ymd_and_hms(2026, 6, 16, 0, 0, 0).unwrap().timestamp_millis(),
                timezone: "UTC".into(),
                utc_offset_minutes: None,
                bot_id: None,
            })
            .unwrap();
        assert_eq!(report.totals.cost_usd, None);
        assert_eq!(report.totals.unpriced_records, 1);
        assert_eq!(report.totals.priced_records, 0);
    }

    #[test]
    fn rejects_unknown_timezone_and_empty_range() {
        let dir = tempfile::tempdir().unwrap();
        let store = UsageStore::new(dir.path());
        let base = UsageQuery {
            from_ms: 1,
            to_ms: 2,
            timezone: "Mars/Olympus".into(),
            utc_offset_minutes: None,
            bot_id: None,
        };
        assert!(store.report(&base).unwrap_err().contains("unknown timezone"));
        assert!(
            store
                .report(&UsageQuery {
                    timezone: "UTC".into(),
                    from_ms: 5,
                    to_ms: 5,
                    ..base
                })
                .unwrap_err()
                .contains("must end after")
        );
    }
}
