//! A bot's standing wirings, from the bot's own conversation: `automation`,
//! `automations`, `automation_runs`.
//!
//! An automation is "when X occurs, wake me with this prompt" (issue #31, ADR
//! 0017), and creation is conversational first: the person says "remind me
//! tomorrow at 8" and the bot writes the row — one entity, three trigger kinds
//! (`once`, `recurring`, `event`), because durability, missed-slot recovery and
//! delivery are the same for all three.
//!
//! Nothing here is the engine's: the tool asks (`CreateAutomation` and friends),
//! the engine validates the trigger, writes the row and fires it. A run is
//! recorded on the Bot Dashboard by default; an automation that asks to
//! `surface` in its chat also gets its card there (issue #425's Phase 3). The
//! id is never sent for `create` — the engine takes the bot from the calling
//! conversation, exactly as `create_thread` does, so a run cannot make another
//! bot's wirings.
//!
//! The prompt discipline is the point of the words in these replies: an
//! automation's prompt is written **as a goal for one's future self**, not as a
//! recipe of tool calls, because the run that reads it has none of this
//! conversation.

use chrono::{DateTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::methods;

use super::Tools;

pub(super) const AUTOMATION: &str = "automation";
pub(super) const AUTOMATIONS: &str = "automations";
pub(super) const AUTOMATION_RUNS: &str = "automation_runs";

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct AutomationArgs {
    /// `create`, `pause`, `resume`, `delete`.
    action: String,
    /// The row an action acts on, or (for `create`) nothing.
    automation: Option<String>,
    name: Option<String>,
    prompt: Option<String>,
    /// `once` | `recurring` | `event`.
    kind: Option<String>,
    /// `once`: when, either as `at` (RFC 3339) or as local words
    /// (`tomorrow at 8:00`, `2026-12-01 08:00`).
    at: Option<String>,
    /// The zone local words are read in (`Asia/Tokyo`). Defaults to UTC, which
    /// the reply says.
    timezone: Option<String>,
    /// `recurring`: a five-field cron expression (`0 7 * * *`).
    cron: Option<String>,
    /// `event`: the intake's name (`mail`, `ci`).
    source: Option<String>,
    /// `event`: `[{ field, is?, contains? }]`.
    filters: Option<Vec<Value>>,
    /// `skip` | `catch_up`.
    when_missed: Option<String>,
    /// `dashboard` (default, read on the Bot Dashboard) | `chat` (read in the
    /// chat that made it). `thread` is what the engine called this before
    /// issue #425's Phase 3; a bot that still sends it keeps the behaviour it
    /// asked for (`child` → background, `main` → the chat).
    surface: Option<String>,
    keep_running: Option<bool>,
    /// How many runs `automation_runs` returns.
    limit: Option<usize>,
}

impl Tools {
    pub(super) async fn automation(&self, args: AutomationArgs) -> anyhow::Result<Value> {
        let action = args.action.trim().to_ascii_lowercase();
        match action.as_str() {
            "create" | "make" | "add" => self.create_automation(args).await,
            "list" => self.list_automations().await,
            "pause" | "resume" => self.set_automation_paused(args).await,
            "delete" | "remove" | "cancel" => self.delete_automation(args).await,
            other => anyhow::bail!(
                "unknown action `{other}`: use `create`, `list`, `pause`, `resume` or `delete`"
            ),
        }
    }

    async fn create_automation(&self, args: AutomationArgs) -> anyhow::Result<Value> {
        let name = args.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
        let prompt = args.prompt.as_deref().map(str::trim).filter(|p| !p.is_empty());
        anyhow::ensure!(
            name.is_some(),
            "an automation needs a `name`: what the person will see it called (`morning report`)"
        );
        anyhow::ensure!(
            prompt.is_some(),
            "an automation needs a `prompt`: the goal for your future self when it fires (what to \
             do, and how you will know it is done) — not a list of tool calls"
        );
        let kind = args.kind.as_deref().unwrap_or(if args.cron.is_some() {
            "recurring"
        } else if args.source.is_some() || args.filters.is_some() {
            "event"
        } else {
            "once"
        });
        let timezone = args.timezone.clone();
        let trigger = match kind {
            "once" => {
                let at = args
                    .at
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("a one-shot automation needs `at`"))?;
                let at = parse_moment(at, timezone.as_deref())?;
                json!({ "kind": "once", "at": at.to_rfc3339(), "timezone": timezone })
            }
            "recurring" => {
                let cron = args
                    .cron
                    .as_deref()
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "a recurring automation needs `cron`: five fields, minute first \
                             (`0 7 * * *` is every day at 07:00)"
                        )
                    })?;
                // (No zone named: UTC, which the reply and the row both say —
                // the engine never guesses what timezone a machine is in.)
                let timezone = timezone.unwrap_or_else(|| "UTC".to_string());
                json!({ "kind": "recurring", "cron": cron, "timezone": timezone })
            }
            "event" => json!({
                "kind": "event",
                "source": args.source,
                "filters": args.filters.unwrap_or_default(),
            }),
            other => anyhow::bail!("unknown kind `{other}`: use `once`, `recurring` or `event`"),
        };
        let mut params = json!({
            "name": name,
            "prompt": prompt,
            "trigger": trigger,
            "whenMissed": args.when_missed.clone().unwrap_or_else(|| default_when_missed(kind).to_string()),
            "surface": args.surface.clone().unwrap_or_else(|| "dashboard".to_string()),
            "keepRunning": args.keep_running.unwrap_or(false),
        });
        // (No `botId`, no `chatId`: the engine pins both to the bot whose
        // conversation this run is, and refuses a chat that is not one.)
        let row = self
            .zeron
            .call(methods::CREATE_AUTOMATION, std::mem::take(&mut params))
            .await?;
        Ok(json!({
            "automation": row,
            "note": "Made. It fires on its own from now on: the run is recorded on the Bot Dashboard (surface `dashboard`, the default) rather than posted into a conversation; `surface: chat` surfaces it in the chat that made it instead. Its prompt is what your future self will read, so keep it a goal, not a script.",
        }))
    }

    pub(super) async fn list_automations(&self) -> anyhow::Result<Value> {
        let reply = self.zeron.call(methods::LIST_AUTOMATIONS, json!({})).await?;
        let rows = reply["automations"].as_array().cloned().unwrap_or_default();
        Ok(json!({
            "automations": rows,
            "note": if rows.is_empty() {
                // A bot that sees the read tools but not `automation` is
                // looking at a list its harness froze when the session
                // started (Antigravity never re-lists MCP tools on resume,
                // issue #99). The tool exists, so the honest answer is that
                // the session is stale — not that creation is unimplemented.
                "No automations yet. Use `automation` with action `create`. If this session's tool list has `automations` but no `automation`, the harness froze that list when the session started: the creating tool exists, so say the session's tools are out of date rather than that automation creation is unavailable."
            } else {
                "Each row says what fires when (`triggerText`), its state (`status`: active, paused, held while the person is away, or blocked), the slot it waits for (`nextDueAt`) and what its last run came to."
            },
        }))
    }

    async fn set_automation_paused(&self, args: AutomationArgs) -> anyhow::Result<Value> {
        let id = self.automation_id(&args)?;
        let paused = args.action.trim().eq_ignore_ascii_case("pause");
        let row = self
            .zeron
            .call(
                methods::SET_AUTOMATION_PAUSED,
                json!({ "automationId": id, "paused": paused }),
            )
            .await?;
        Ok(json!({
            "automation": row,
            "note": if paused {
                "Paused: it keeps its history and fires nothing until you resume it."
            } else {
                "Running again: the next slot is the one after now."
            },
        }))
    }

    async fn delete_automation(&self, args: AutomationArgs) -> anyhow::Result<Value> {
        let id = self.automation_id(&args)?;
        let reply = self
            .zeron
            .call(methods::DELETE_AUTOMATION, json!({ "automationId": id }))
            .await?;
        Ok(json!({ "deleted": reply["deleted"], "note": "Deleted. It fires nothing more." }))
    }

    pub(super) async fn automation_runs(&self, args: AutomationArgs) -> anyhow::Result<Value> {
        let id = self.automation_id(&args)?;
        let limit = args.limit.unwrap_or(10).clamp(1, 50);
        let reply = self
            .zeron
            .call(
                methods::LIST_AUTOMATION_RUNS,
                json!({ "automationId": id, "limit": limit }),
            )
            .await?;
        Ok(json!({
            "runs": reply["runs"],
            "note": "One execution each, newest first: the reason it fired (as facts), its status and its outcome.",
        }))
    }

    /// The row an action names — by id, by a unique id prefix, or by name.
    fn automation_id(&self, args: &AutomationArgs) -> anyhow::Result<String> {
        let named = args
            .automation
            .as_deref()
            .or(args.name.as_deref())
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!("name the automation: its id, a unique id prefix, or its name")
            })?;
        Ok(named.to_string())
    }
}

/// A one-shot's moment: RFC 3339, or words a person would say in `timezone`.
fn parse_moment(text: &str, timezone: Option<&str>) -> anyhow::Result<DateTime<Utc>> {
    let text = text.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Ok(at.with_timezone(&Utc));
    }
    let zone_name = timezone.unwrap_or("UTC");
    let zone: Tz = zone_name.parse().map_err(|_| {
        anyhow::anyhow!("unknown timezone `{zone_name}`: use an IANA name like Asia/Tokyo")
    })?;
    let now = Utc::now().with_timezone(&zone);
    let lower = text.to_ascii_lowercase();
    // The words a person actually uses for a reminder.
    let day = if lower.starts_with("tomorrow") {
        now.date_naive() + chrono::Duration::days(1)
    } else if lower.starts_with("today") || lower.starts_with("tonight") {
        now.date_naive()
    } else {
        // `2026-12-01 08:00`, `12/1 8:00`, `2026-12-01T08:00`.
        let (date, rest) = split_date(text).ok_or_else(|| {
            anyhow::anyhow!(
                "couldn't read `{text}` as a moment: give `at` as RFC 3339 \
                 (`2026-12-01T08:00:00+09:00`) or as a date and time (`2026-12-01 08:00`, \
                 `tomorrow at 8:00`) with `timezone` set"
            )
        })?;
        let day = parse_date(date, now.date_naive().year())?;
        return at_time(day, rest, zone);
    };
    let rest = lower
        .strip_prefix("tomorrow")
        .or_else(|| lower.strip_prefix("today"))
        .or_else(|| lower.strip_prefix("tonight"))
        .unwrap_or(&lower)
        .trim()
        .trim_start_matches("at")
        .trim();
    at_time(day, rest, zone)
}

use chrono::Datelike;

/// `(date, time)` out of `2026-12-01 08:00` or `12/1 8:00`.
fn split_date(text: &str) -> Option<(&str, &str)> {
    let text = text.trim();
    if let Some((date, rest)) = text.split_once('T') {
        return Some((date, rest));
    }
    // (A time alone, `8:00`, is today's.)
    if !text.contains('-') && !text.contains('/') {
        return None;
    }
    let at = text.find(' ')?;
    Some((&text[..at], text[at + 1..].trim()))
}

fn parse_date(text: &str, year: i32) -> anyhow::Result<chrono::NaiveDate> {
    let text = text.trim();
    let parts: Vec<&str> = text.split(['-', '/']).collect();
    let (y, m, d) = match parts.as_slice() {
        [y, m, d] => (
            y.parse::<i32>().unwrap_or(year),
            m.parse::<u32>()?,
            d.parse::<u32>()?,
        ),
        [m, d] => (year, m.parse::<u32>()?, d.parse::<u32>()?),
        _ => anyhow::bail!("couldn't read `{text}` as a date: use `2026-12-01` or `12/01`"),
    };
    chrono::NaiveDate::from_ymd_opt(y, m, d)
        .ok_or_else(|| anyhow::anyhow!("`{text}` is not a date"))
}

/// `day` at the time `text` says (`8:00`, `08:00`, `20:30`).
fn at_time(day: chrono::NaiveDate, text: &str, zone: Tz) -> anyhow::Result<DateTime<Utc>> {
    let text = text.trim().trim_start_matches("at").trim();
    let (hour, minute) = match text.split_once(':') {
        Some((h, m)) => (h.trim().parse::<u32>()?, m.trim().parse::<u32>()?),
        None => (text.parse::<u32>()?, 0),
    };
    let naive = day
        .and_hms_opt(hour, minute, 0)
        .ok_or_else(|| anyhow::anyhow!("`{hour}:{minute}` is not a time of day"))?;
    zone.from_local_datetime(&naive)
        .earliest()
        .map(|at| at.with_timezone(&Utc))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "{naive} does not exist in {} (a clock change skips it): pick another time",
                zone.name()
            )
        })
}

/// A one-shot is a reminder, so it catches up; a periodic report usually does
/// not (issue #31: "One-shot reminders default to catch_up; periodic reports
/// often skip").
fn default_when_missed(kind: &str) -> &'static str {
    if kind == "once" {
        "catchUp"
    } else {
        "skip"
    }
}
