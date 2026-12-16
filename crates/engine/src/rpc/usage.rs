//! `GetUsageReport` (issue #680): the engine-local usage report for a period,
//! timezone and optional bot. Returns token totals, per-day rows (local
//! calendar days), per-model, per-bot and day×provider rows. Cost is the
//! USD API-equivalent estimate or absent (`No cost estimate`); subscription
//! plan windows never enter this report.

use chrono::{Duration, FixedOffset, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::Value;
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;
use crate::usage::UsageQuery;

enum Zone {
    Iana(Tz),
    Fixed(FixedOffset),
}

impl Zone {
    fn parse(timezone: &str, offset_minutes: Option<i32>) -> Result<Self, String> {
        if let Some(minutes) = offset_minutes {
            let offset = FixedOffset::east_opt(minutes.saturating_mul(60))
                .ok_or_else(|| format!("invalid utcOffsetMinutes: {minutes}"))?;
            return Ok(Self::Fixed(offset));
        }
        let name = if timezone.trim().is_empty() {
            "UTC"
        } else {
            timezone.trim()
        };
        name.parse::<Tz>()
            .map(Self::Iana)
            .map_err(|_| format!("unknown timezone: {name} (use an IANA name like Asia/Tokyo)"))
    }

    fn local_date(&self, at_ms: i64) -> NaiveDate {
        let at = Utc.timestamp_millis_opt(at_ms).single().unwrap_or_else(Utc::now);
        match self {
            Self::Iana(tz) => at.with_timezone(tz).date_naive(),
            Self::Fixed(offset) => at.with_timezone(offset).date_naive(),
        }
    }

    fn start_of_day_ms(&self, date: NaiveDate) -> i64 {
        let naive = date.and_hms_opt(0, 0, 0).expect("midnight exists");
        match self {
            Self::Iana(tz) => tz
                .from_local_datetime(&naive)
                .earliest()
                .map(|at| at.with_timezone(&Utc).timestamp_millis())
                .unwrap_or_else(|| Utc.from_utc_datetime(&naive).timestamp_millis()),
            Self::Fixed(offset) => offset
                .from_local_datetime(&naive)
                .single()
                .map(|at| at.with_timezone(&Utc).timestamp_millis())
                .unwrap_or_else(|| Utc.from_utc_datetime(&naive).timestamp_millis()),
        }
    }
}

fn parse_date(value: &Value, field: &str) -> Result<NaiveDate, RpcError> {
    let text = value
        .as_str()
        .ok_or_else(|| RpcError::BadParams(format!("{field} must be a YYYY-MM-DD date")))?;
    NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d")
        .map_err(|_| RpcError::BadParams(format!("{field} must be a YYYY-MM-DD date")))
}

fn failed(error: String) -> RpcError {
    RpcError::Failed(error)
}

impl EngineRpc {
    pub(super) fn get_usage_report(&self, params: Value) -> Result<RpcReply, RpcError> {
        let timezone = params
            .get("timezone")
            .and_then(Value::as_str)
            .unwrap_or("UTC")
            .to_string();
        let offset_minutes = params
            .get("utcOffsetMinutes")
            .and_then(Value::as_i64)
            .and_then(|minutes| i32::try_from(minutes).ok());
        let zone = Zone::parse(&timezone, offset_minutes).map_err(RpcError::BadParams)?;
        let now_ms = Utc::now().timestamp_millis();
        let (from_ms, to_ms) = if let (Some(from), Some(to)) =
            (params.get("from"), params.get("to"))
        {
            let from = parse_date(from, "from")?;
            let to = parse_date(to, "to")?;
            if to < from {
                return Err(RpcError::BadParams("to is before from".into()));
            }
            (
                zone.start_of_day_ms(from),
                zone.start_of_day_ms(to + Duration::days(1)),
            )
        } else if let (Some(from), Some(to)) = (
            params.get("fromMs").and_then(Value::as_i64),
            params.get("toMs").and_then(Value::as_i64),
        ) {
            (from, to)
        } else {
            let days = params
                .get("days")
                .and_then(Value::as_u64)
                .unwrap_or(30)
                .clamp(1, 367) as i64;
            let today = zone.local_date(now_ms);
            let first = today - Duration::days(days - 1);
            (
                zone.start_of_day_ms(first),
                zone.start_of_day_ms(today + Duration::days(1)),
            )
        };
        if to_ms <= from_ms {
            return Err(RpcError::BadParams(
                "the usage range must end after it starts".into(),
            ));
        }
        if to_ms - from_ms > 367 * 24 * 60 * 60 * 1000 {
            return Err(RpcError::BadParams(
                "the usage range may be at most 367 days".into(),
            ));
        }
        let bot_id = params
            .get("botId")
            .or_else(|| params.get("bot"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|bot| !bot.is_empty())
            .map(str::to_owned);
        let query = UsageQuery {
            from_ms,
            to_ms,
            timezone,
            utc_offset_minutes: offset_minutes,
            bot_id,
        };
        let report = self.usage.report(&query).map_err(failed)?;
        RpcReply::value(&report)
    }
}
