//! When an automation fires next: a cron expression in a person's timezone, a
//! single datetime, or — for an event's automation — nothing at all (its
//! intake does the waking).
//!
//! The cron dialect is the five-field one a person writes by hand
//! (`minute hour day-of-month month day-of-week`), with the syntax every
//! implementation agrees on: `*`, a number, a list (`1,15`), a range (`9-17`)
//! and a step (`*/5`, `0-30/10`, `1/2` meaning "from 1, every 2"). Month and
//! weekday names are accepted (`JAN`, `MON`). Day-of-month and day-of-week are
//! OR-ed when both are restricted, which is what `cron(5)` says.
//!
//! Deliberately not here: `@daily`-style shorthands (the person says the
//! words, or the tool writes the fields), seconds, and `L`/`W`/`#`. An
//! expression this parser can't read is refused by name when the automation is
//! created, never guessed at.
//!
//! The timezone is an IANA name (`Asia/Tokyo`). A zone the database doesn't
//! know is refused rather than silently treated as UTC: an automation that
//! fires at the wrong hour is worse than one that could not be created.

use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;

/// How many days forward [`next_after`] looks before giving up. An expression
/// that matches nothing in four years (`0 0 30 2 *`) is refused rather than
/// armed.
const SEARCH_DAYS: i64 = 366 * 4;

/// A parsed cron expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minutes: Vec<u32>,
    hours: Vec<u32>,
    days_of_month: Vec<u32>,
    months: Vec<u32>,
    days_of_week: Vec<u32>,
    /// Whether the day fields were written as `*` (unrestricted). Both
    /// restricted means OR, as `cron(5)` says.
    dom_any: bool,
    dow_any: bool,
    pub source: String,
}

impl CronSchedule {
    /// Parse five fields. The error says which field and what was wrong with
    /// it, because the person (or the bot) has to be able to fix it.
    pub fn parse(expression: &str) -> Result<Self, String> {
        let fields: Vec<&str> = expression.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(format!(
                "a cron expression has five fields (minute hour day-of-month month day-of-week), \
                 and this one has {}: {expression}",
                fields.len()
            ));
        }
        let minutes = field(fields[0], 0, 59, None, "minute")?;
        let hours = field(fields[1], 0, 23, None, "hour")?;
        let days_of_month = field(fields[2], 1, 31, None, "day-of-month")?;
        let months = field(
            fields[3],
            1,
            12,
            Some(&[
                ("JAN", 1),
                ("FEB", 2),
                ("MAR", 3),
                ("APR", 4),
                ("MAY", 5),
                ("JUN", 6),
                ("JUL", 7),
                ("AUG", 8),
                ("SEP", 9),
                ("OCT", 10),
                ("NOV", 11),
                ("DEC", 12),
            ]),
            "month",
        )?;
        // Both 0 and 7 are Sunday, as `cron(5)` has it.
        let days_of_week = field(
            fields[4],
            0,
            7,
            Some(&[
                ("SUN", 0),
                ("MON", 1),
                ("TUE", 2),
                ("WED", 3),
                ("THU", 4),
                ("FRI", 5),
                ("SAT", 6),
            ]),
            "day-of-week",
        )?;
        Ok(Self {
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week: days_of_week.into_iter().map(|d| d % 7).collect(),
            dom_any: fields[2].trim() == "*",
            dow_any: fields[4].trim() == "*",
            source: expression.trim().to_string(),
        })
    }

    fn day_matches(&self, date: NaiveDate) -> bool {
        let dom = self.days_of_month.contains(&date.day());
        // `num_days_from_sunday` gives Sunday = 0, as the field does.
        let dow = self
            .days_of_week
            .contains(&date.weekday().num_days_from_sunday());
        if self.dom_any && self.dow_any {
            return true;
        }
        if self.dom_any {
            return dow;
        }
        if self.dow_any {
            return dom;
        }
        dom || dow
    }

    /// The first slot strictly after `after`, in `zone`.
    ///
    /// Strictly after, so the slot a run fires for is never the slot it just
    /// fired for: an engine that restarts a second later looks for the next
    /// one, and the row's `next_due_at` is what says whether it is late.
    pub fn next_after(&self, after: DateTime<Utc>, zone: Tz) -> Option<DateTime<Utc>> {
        let local = after.with_timezone(&zone);
        let mut date = local.date_naive();
        for _ in 0..SEARCH_DAYS {
            if self.months.contains(&date.month()) && self.day_matches(date) {
                for hour in &self.hours {
                    for minute in &self.minutes {
                        let naive = date.and_hms_opt(*hour, *minute, 0)?;
                        // A wall-clock time that does not exist (the hour a
                        // zone skips moving forward) has no local datetime:
                        // `from_local_datetime` says so, and the slot is
                        // skipped — it is not a slot that happens.
                        let Some(at) = zone.from_local_datetime(&naive).earliest() else {
                            continue;
                        };
                        if at.with_timezone(&Utc) > after {
                            return Some(at.with_timezone(&Utc));
                        }
                    }
                }
            }
            date = date.checked_add_signed(Duration::days(1))?;
        }
        None
    }
}

/// One five-field cron field, as a sorted list of the values it matches.
fn field(
    text: &str,
    min: u32,
    max: u32,
    names: Option<&[(&str, u32)]>,
    what: &str,
) -> Result<Vec<u32>, String> {
    let mut out: Vec<u32> = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(format!("the {what} field has an empty list item: {text}"));
        }
        // `base/step`, where base is `*`, a number, a range or a name.
        let (base, step) = match part.split_once('/') {
            Some((base, step)) => {
                let step: u32 = step
                    .parse()
                    .map_err(|_| format!("the {what} field's step isn't a number: {part}"))?;
                if step == 0 {
                    return Err(format!("the {what} field's step is zero: {part}"));
                }
                (base, Some(step))
            }
            None => (part, None),
        };
        let (from, to) = if base == "*" {
            (min, max)
        } else if let Some((from, to)) = base.split_once('-') {
            (value(from, min, max, names, what)?, value(to, min, max, names, what)?)
        } else {
            let one = value(base, min, max, names, what)?;
            // A lone number with a step means "from here to the end, every
            // step" (`1/2` in the minute field is 1,3,5,…).
            (one, if step.is_some() { max } else { one })
        };
        if from > to {
            return Err(format!("the {what} field's range runs backwards: {part}"));
        }
        let step = step.unwrap_or(1);
        let mut at = from;
        while at <= to {
            out.push(at);
            // (Wrapping rather than overflowing on a range that ends at the
            // field's own maximum.)
            match at.checked_add(step) {
                Some(next) if next > at => at = next,
                _ => break,
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    if out.is_empty() {
        return Err(format!("the {what} field matches nothing: {text}"));
    }
    Ok(out)
}

fn value(
    text: &str,
    min: u32,
    max: u32,
    names: Option<&[(&str, u32)]>,
    what: &str,
) -> Result<u32, String> {
    let text = text.trim();
    let named = names
        .and_then(|names| {
            names
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(text))
                .map(|(_, value)| *value)
        });
    let value = match named {
        Some(value) => value,
        None => text
            .parse::<u32>()
            .map_err(|_| format!("the {what} field isn't a number: {text}"))?,
    };
    if value < min || value > max {
        return Err(format!(
            "the {what} field is out of range ({min}-{max}): {text}"
        ));
    }
    Ok(value)
}

/// The zone an automation's trigger says, or a refusal that names it.
pub fn zone(name: &str) -> Result<Tz, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("a recurring automation needs a timezone (an IANA name like Asia/Tokyo)".into());
    }
    name.parse::<Tz>()
        .map_err(|_| format!("unknown timezone: {name} (use an IANA name like Asia/Tokyo)"))
}

/// The slot a trigger's row should carry: the next one after `after`, or the
/// moment itself for a one-shot that has not fired.
///
/// `Err` is a trigger that cannot be armed (an unreadable expression, an
/// unknown zone, a moment no expression reaches): it is refused when the
/// automation is created and, for a row that somehow carries one, blocked
/// rather than fired at a guessed time.
pub fn next_due(
    trigger: &zeron_proto::Trigger,
    after: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, String> {
    match trigger {
        zeron_proto::Trigger::Recurring { cron, timezone } => {
            let schedule = CronSchedule::parse(cron)?;
            let zone = zone(timezone)?;
            schedule
                .next_after(after, zone)
                .map(Some)
                .ok_or_else(|| format!("`{cron}` never fires after {after}"))
        }
        zeron_proto::Trigger::Once { at, .. } => Ok(Some(*at)),
        // An event's automation arms nothing: its intake wakes it.
        zeron_proto::Trigger::Event { .. } => Ok(None),
    }
}

/// When the slot's run is late: past its time by more than the on-time grace.
pub fn is_late(due: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now.signed_duration_since(due)
        .num_minutes()
        .max(0)
        > zeron_proto::MISSED_GRACE_MINUTES
}

/// The validation an automation is created with: a trigger that cannot be
/// armed is refused here, with the reason, and never stored.
pub fn validate(trigger: &zeron_proto::Trigger, now: DateTime<Utc>) -> Result<(), String> {
    match trigger {
        zeron_proto::Trigger::Recurring { cron, timezone } => {
            let schedule = CronSchedule::parse(cron)?;
            let zone = zone(timezone)?;
            if schedule.next_after(now, zone).is_none() {
                return Err(format!("`{cron}` never fires"));
            }
        }
        zeron_proto::Trigger::Once { at, timezone } => {
            if let Some(name) = timezone {
                zone(name)?;
            }
            if *at <= now - Duration::minutes(zeron_proto::MISSED_GRACE_MINUTES) {
                return Err(format!(
                    "that moment has passed ({}) — give a time in the future",
                    at.to_rfc3339()
                ));
            }
        }
        zeron_proto::Trigger::Event { .. } => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokyo() -> Tz {
        "Asia/Tokyo".parse().unwrap()
    }

    fn utc() -> Tz {
        "UTC".parse().unwrap()
    }

    #[test]
    fn a_daily_expression_fires_at_its_hour_in_the_zone() {
        let schedule = CronSchedule::parse("0 7 * * *").unwrap();
        // 2026-11-30 00:00 JST = 2026-11-29 15:00Z.
        let after = DateTime::parse_from_rfc3339("2026-11-29T15:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let next = schedule.next_after(after, tokyo()).unwrap();
        assert_eq!(
            next.to_rfc3339(),
            "2026-11-29T22:00:00+00:00", // 07:00 JST
        );
        // Strictly after: the slot it just fired for is not the next one.
        let again = schedule.next_after(next, tokyo()).unwrap();
        assert_eq!(again.to_rfc3339(), "2026-11-30T22:00:00+00:00");
    }

    #[test]
    fn steps_lists_and_ranges_read_as_cron_says() {
        let every_five = CronSchedule::parse("*/5 * * * *").unwrap();
        assert_eq!(every_five.minutes.len(), 12);
        let list = CronSchedule::parse("0 9,17 * * *").unwrap();
        assert_eq!(list.hours, vec![9, 17]);
        let range = CronSchedule::parse("0 9-11 * * *").unwrap();
        assert_eq!(range.hours, vec![9, 10, 11]);
        let stepped_range = CronSchedule::parse("0-30/10 * * * *").unwrap();
        assert_eq!(stepped_range.minutes, vec![0, 10, 20, 30]);
        // A lone number with a step runs to the field's end.
        let from = CronSchedule::parse("10/20 * * * *").unwrap();
        assert_eq!(from.minutes, vec![10, 30, 50]);
        let named = CronSchedule::parse("0 7 * JAN MON").unwrap();
        assert_eq!(named.months, vec![1]);
        assert_eq!(named.days_of_week, vec![1]);
        // Sunday is both 0 and 7.
        assert_eq!(
            CronSchedule::parse("0 7 * * 7").unwrap().days_of_week,
            vec![0]
        );
    }

    #[test]
    fn an_expression_it_cannot_read_is_refused_with_the_field() {
        assert!(CronSchedule::parse("0 7 * *").unwrap_err().contains("five fields"));
        assert!(CronSchedule::parse("60 7 * * *").unwrap_err().contains("minute"));
        assert!(CronSchedule::parse("0 24 * * *").unwrap_err().contains("hour"));
        assert!(CronSchedule::parse("0 7 * * */0").unwrap_err().contains("zero"));
        assert!(CronSchedule::parse("0 7 * FOO *").unwrap_err().contains("month"));
        assert!(CronSchedule::parse("@daily").is_err());
    }

    #[test]
    fn both_day_fields_restricted_means_either() {
        let schedule = CronSchedule::parse("0 7 1 * MON").unwrap();
        // 2026-11-29 is a Sunday, and the 30th is a Monday: the weekday
        // matches first.
        let base = DateTime::parse_from_rfc3339("2026-11-29T08:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let first = schedule.next_after(base, utc()).unwrap();
        assert_eq!(first.date_naive().to_string(), "2026-11-30");
        // Then the 1st of the month, which is a Tuesday: the day-of-month.
        let second = schedule.next_after(first, utc()).unwrap();
        assert_eq!(second.date_naive().to_string(), "2026-12-01");
    }

    #[test]
    fn an_unknown_zone_is_refused_rather_than_treated_as_utc() {
        assert!(zone("Asia/Tokyo").is_ok());
        assert!(zone("Mars/Olympus").unwrap_err().contains("unknown timezone"));
        assert!(zone("").unwrap_err().contains("needs a timezone"));
    }

    #[test]
    fn the_grace_is_fifteen_minutes_and_a_one_shot_must_be_ahead() {
        let now = Utc::now();
        assert!(!is_late(now - Duration::minutes(14), now));
        assert!(is_late(now - Duration::minutes(16), now));
        let past = zeron_proto::Trigger::Once {
            at: now - Duration::hours(1),
            timezone: None,
        };
        assert!(matches!(validate(&past, now), Err(error) if error.contains("passed")));
        let soon = zeron_proto::Trigger::Once {
            at: now + Duration::hours(1),
            timezone: Some("Asia/Tokyo".into()),
        };
        assert!(validate(&soon, now).is_ok());
        let bad_zone = zeron_proto::Trigger::Once {
            at: now + Duration::hours(1),
            timezone: Some("Nowhere/Here".into()),
        };
        assert!(matches!(validate(&bad_zone, now), Err(e) if e.contains("unknown timezone")));
    }

    #[test]
    fn a_trigger_that_never_matches_is_refused() {
        // 30 February: no such day, so nothing to arm.
        let never = zeron_proto::Trigger::Recurring {
            cron: "0 0 30 2 *".into(),
            timezone: "UTC".into(),
        };
        assert!(matches!(validate(&never, Utc::now()), Err(e) if e.contains("never")));
    }
}
