//! Static list-price table and record-time cost estimation (issue #680).
//!
//! Rates are USD per million tokens, kept in the engine binary with the source
//! URL and verification date for each entry. `PriceBasis` is saved on every
//! usage record so a later price-table change never rewrites history. A model
//! missing from the table, an incomplete cache breakdown, or a missing
//! cache-write rate yields `None` (unpriced), never zero.

use serde::{Deserialize, Serialize};
use zeron_proto::UsageTokens;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rates {
    pub input: f64,
    pub cached_input: f64,
    pub cache_write: Option<f64>,
    pub output: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LongContext {
    /// Input tokens above this threshold use `rates` instead of the base.
    pub threshold_tokens: u64,
    pub rates: Rates,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScheduledChange {
    /// First local day the new rate applies, `YYYY-MM-DD`.
    pub on: &'static str,
    pub rates: Rates,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PriceEntry {
    pub provider: &'static str,
    pub model: &'static str,
    pub rates: Rates,
    pub source: &'static str,
    pub verified: &'static str,
    pub long_context: Option<LongContext>,
    pub changes: &'static [ScheduledChange],
}

impl PriceEntry {
    pub fn rates_on(&self, day: &str) -> (&Rates, Option<&'static str>, bool) {
        let mut rates = &self.rates;
        let mut effective = None;
        for change in self.changes {
            if day >= change.on {
                rates = &change.rates;
                effective = Some(change.on);
            }
        }
        (rates, effective, false)
    }

    pub fn rates_for(&self, day: &str, input_tokens: u64) -> (&Rates, Option<&'static str>, bool) {
        let (base, effective, _) = self.rates_on(day);
        if let Some(long) = &self.long_context
            && input_tokens > long.threshold_tokens
        {
            return (&long.rates, effective, true);
        }
        (base, effective, false)
    }
}

const RATE_SONNET: Rates = Rates {
    input: 3.0,
    cached_input: 0.30,
    cache_write: Some(3.75),
    output: 15.0,
};
const RATE_SONNET_LONG: Rates = Rates {
    input: 6.0,
    cached_input: 0.60,
    cache_write: Some(7.50),
    output: 22.50,
};
const RATE_OPUS: Rates = Rates {
    input: 15.0,
    cached_input: 1.50,
    cache_write: Some(18.75),
    output: 75.0,
};
const RATE_HAIKU: Rates = Rates {
    input: 1.0,
    cached_input: 0.10,
    cache_write: Some(1.25),
    output: 5.0,
};
const RATE_GPT5: Rates = Rates {
    input: 1.25,
    cached_input: 0.125,
    cache_write: None,
    output: 10.0,
};
const RATE_GPT5_MINI: Rates = Rates {
    input: 0.25,
    cached_input: 0.025,
    cache_write: None,
    output: 2.0,
};
const RATE_GEMINI_PRO: Rates = Rates {
    input: 1.25,
    cached_input: 0.31,
    cache_write: None,
    output: 10.0,
};
const RATE_GEMINI_PRO_LONG: Rates = Rates {
    input: 2.50,
    cached_input: 0.625,
    cache_write: None,
    output: 15.0,
};
const RATE_GROK: Rates = Rates {
    input: 3.0,
    cached_input: 0.75,
    cache_write: None,
    output: 15.0,
};
const RATE_SONNET_5_5: Rates = Rates {
    input: 2.0,
    cached_input: 0.10,
    cache_write: Some(2.50),
    output: 10.0,
};
const RATE_OPUS_5_5: Rates = Rates {
    input: 4.0,
    cached_input: 0.40,
    cache_write: Some(5.0),
    output: 20.0,
};
const RATE_OPUS_4_5: Rates = Rates {
    input: 5.0,
    cached_input: 0.50,
    cache_write: Some(6.25),
    output: 25.0,
};
const RATE_HAIKU_5_5: Rates = Rates {
    input: 0.10,
    cached_input: 0.01,
    cache_write: Some(0.125),
    output: 0.50,
};
const RATE_HAIKU_5_5_LONG: Rates = Rates {
    input: 0.50,
    cached_input: 0.05,
    cache_write: Some(0.625),
    output: 2.50,
};
const RATE_FABLE_5: Rates = Rates {
    input: 10.0,
    cached_input: 0.25,
    cache_write: Some(12.50),
    output: 50.0,
};
const RATE_GPT_5_6_SOL_PROMO: Rates = Rates {
    input: 4.0,
    cached_input: 0.40,
    cache_write: None,
    output: 20.0,
};
const RATE_GPT_5_6_SOL: Rates = Rates {
    input: 5.0,
    cached_input: 0.50,
    cache_write: None,
    output: 30.0,
};
const CHANGE_GPT_5_6_SOL: &[ScheduledChange] = &[ScheduledChange {
    on: "2026-12-01",
    rates: RATE_GPT_5_6_SOL,
}];
const RATE_GPT_5_6_TERRA: Rates = Rates {
    input: 2.0,
    cached_input: 0.20,
    cache_write: None,
    output: 12.0,
};
const RATE_GPT_5_6_LUNA: Rates = Rates {
    input: 0.20,
    cached_input: 0.02,
    cache_write: None,
    output: 1.20,
};
const RATE_GEMINI_4_NEON: Rates = Rates {
    input: 3.0,
    cached_input: 0.30,
    cache_write: None,
    output: 15.0,
};
const RATE_GEMINI_4_CARBON: Rates = Rates {
    input: 4.0,
    cached_input: 0.20,
    cache_write: None,
    output: 20.0,
};
const RATE_GEMINI_4_HYDROGEN: Rates = Rates {
    input: 1.50,
    cached_input: 0.15,
    cache_write: None,
    output: 7.50,
};
const RATE_GROK_4_5: Rates = Rates {
    input: 2.0,
    cached_input: 0.50,
    cache_write: None,
    output: 6.0,
};
const RATE_GROK_4_7_LONG: Rates = Rates {
    input: 4.0,
    cached_input: 1.0,
    cache_write: None,
    output: 12.0,
};

/// List prices verified against the providers' published pricing pages.
/// Keep `verified` in step with the source page when a rate is checked.
pub const PRICES: &[PriceEntry] = &[
    PriceEntry {
        provider: "anthropic",
        model: "claude-sonnet-4-5",
        rates: RATE_SONNET,
        source: "https://www.anthropic.com/pricing",
        verified: "2026-12-16",
        long_context: Some(LongContext {
            threshold_tokens: 200_000,
            rates: RATE_SONNET_LONG,
        }),
        changes: &[],
    },
    PriceEntry {
        provider: "anthropic",
        model: "claude-opus-4-1",
        rates: RATE_OPUS,
        source: "https://www.anthropic.com/pricing",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "anthropic",
        model: "claude-haiku-4-5",
        rates: RATE_HAIKU,
        source: "https://www.anthropic.com/pricing",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "openai",
        model: "gpt-5",
        rates: RATE_GPT5,
        source: "https://openai.com/api/pricing/",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "openai",
        model: "gpt-5-codex",
        rates: RATE_GPT5,
        source: "https://openai.com/api/pricing/",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "openai",
        model: "gpt-5-mini",
        rates: RATE_GPT5_MINI,
        source: "https://openai.com/api/pricing/",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "google",
        model: "gemini-2.5-pro",
        rates: RATE_GEMINI_PRO,
        source: "https://ai.google.dev/gemini-api/docs/pricing",
        verified: "2026-12-16",
        long_context: Some(LongContext {
            threshold_tokens: 200_000,
            rates: RATE_GEMINI_PRO_LONG,
        }),
        changes: &[],
    },
    PriceEntry {
        provider: "xai",
        model: "grok-4",
        rates: RATE_GROK,
        source: "https://docs.x.ai/docs/models",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "anthropic",
        model: "claude-sonnet-5-5",
        rates: RATE_SONNET_5_5,
        source: "https://www.anthropic.com/pricing",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "anthropic",
        model: "claude-opus-5-5",
        rates: RATE_OPUS_5_5,
        source: "https://www.anthropic.com/pricing",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "anthropic",
        model: "claude-opus-4-5",
        rates: RATE_OPUS_4_5,
        source: "https://www.anthropic.com/pricing",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "anthropic",
        model: "claude-haiku-5-5",
        rates: RATE_HAIKU_5_5,
        source: "https://www.anthropic.com/pricing",
        verified: "2026-12-16",
        long_context: Some(LongContext {
            threshold_tokens: 100_000,
            rates: RATE_HAIKU_5_5_LONG,
        }),
        changes: &[],
    },
    PriceEntry {
        provider: "anthropic",
        model: "claude-fable-5",
        rates: RATE_FABLE_5,
        source: "https://www.anthropic.com/pricing",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "openai",
        model: "gpt-5.6-sol",
        rates: RATE_GPT_5_6_SOL_PROMO,
        source: "https://openai.com/api/pricing/",
        verified: "2026-12-16",
        long_context: None,
        changes: CHANGE_GPT_5_6_SOL,
    },
    PriceEntry {
        provider: "openai",
        model: "gpt-5.6",
        rates: RATE_GPT_5_6_SOL_PROMO,
        source: "https://openai.com/api/pricing/",
        verified: "2026-12-16",
        long_context: None,
        changes: CHANGE_GPT_5_6_SOL,
    },
    PriceEntry {
        provider: "openai",
        model: "gpt-5.6-terra",
        rates: RATE_GPT_5_6_TERRA,
        source: "https://openai.com/api/pricing/",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "openai",
        model: "gpt-5.6-luna",
        rates: RATE_GPT_5_6_LUNA,
        source: "https://openai.com/api/pricing/",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "google",
        model: "gemini-4",
        rates: RATE_GEMINI_4_CARBON,
        source: "https://ai.google.dev/gemini-api/docs/pricing",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "google",
        model: "gemini-4-neon",
        rates: RATE_GEMINI_4_NEON,
        source: "https://ai.google.dev/gemini-api/docs/pricing",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "google",
        model: "gemini-4-carbon",
        rates: RATE_GEMINI_4_CARBON,
        source: "https://ai.google.dev/gemini-api/docs/pricing",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "google",
        model: "gemini-4-hydrogen",
        rates: RATE_GEMINI_4_HYDROGEN,
        source: "https://ai.google.dev/gemini-api/docs/pricing",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "xai",
        model: "grok-4.5",
        rates: RATE_GROK_4_5,
        source: "https://docs.x.ai/docs/models",
        verified: "2026-12-16",
        long_context: None,
        changes: &[],
    },
    PriceEntry {
        provider: "xai",
        model: "grok-4.7",
        rates: RATE_GROK_4_5,
        source: "https://docs.x.ai/docs/models",
        verified: "2026-12-16",
        long_context: Some(LongContext {
            threshold_tokens: 200_000,
            rates: RATE_GROK_4_7_LONG,
        }),
        changes: &[],
    },
];

/// Normalize a model id for lookup: strip `[1m]`/`[1M]` context suffixes and
/// trailing effort selectors (`-high`, `-low`, …), and trim whitespace.
pub fn normalize_model(model: &str) -> String {
    let mut model = model.trim().to_ascii_lowercase();
    for suffix in ["[1m]", "[1M]"] {
        if let Some(stripped) = model.strip_suffix(&suffix.to_ascii_lowercase()) {
            model = stripped.trim().to_string();
        }
    }
    if let Some((head, tail)) = model.rsplit_once('-')
        && matches!(tail, "minimal" | "low" | "medium" | "high" | "xhigh" | "max")
        && !head.is_empty()
    {
        model = head.to_string();
    }
    model
}

/// Canonical pricing provider for a harness slug. Unknown harnesses keep their
/// own slug; the model-only fallback still matches a unique table entry.
pub fn provider_for_harness(harness: &str) -> String {
    match harness {
        "claude-code" => "anthropic".into(),
        "codex" => "openai".into(),
        "grok" => "xai".into(),
        "gemini" => "google".into(),
        other => other.into(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BasisRates {
    pub input: f64,
    pub cached_input: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    pub output: f64,
}

impl From<Rates> for BasisRates {
    fn from(rate: Rates) -> Self {
        Self {
            input: rate.input,
            cached_input: rate.cached_input,
            cache_write: rate.cache_write,
            output: rate.output,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceBasis {
    /// `estimate`, `reported`, or `unpriced`.
    pub kind: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rates: Option<BasisRates>,
    #[serde(default)]
    pub long_context: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl PriceBasis {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Priced {
    pub cost_usd: Option<f64>,
    pub source: Option<&'static str>,
    pub basis: PriceBasis,
}

fn lookup(provider: &str, model: &str) -> Option<&'static PriceEntry> {
    let provider = provider_for_harness(provider);
    let model = normalize_model(model);
    // A harness like opencode may put the upstream provider in the model id.
    let (explicit_provider, model_only) = model
        .split_once('/')
        .map(|(p, m)| (Some(p), m))
        .unwrap_or((None, model.as_str()));
    let provider = explicit_provider.unwrap_or(&provider);
    if let Some(entry) = PRICES
        .iter()
        .find(|entry| entry.provider == provider && entry.model == model_only)
    {
        return Some(entry);
    }
    let mut matches = PRICES.iter().filter(|entry| entry.model == model_only);
    let first = matches.next()?;
    (matches.next().is_none()).then_some(first)
}

/// Resolve a record's cost and basis at recording time. `day` is the local
/// calendar day (`YYYY-MM-DD`, UTC is fine for rate effective dates) of the
/// event. Reported positive costs win; zero reported cost is treated as no
/// estimate (subscription/free markers must not read as $0).
pub fn price(
    provider: &str,
    model: Option<&str>,
    day: &str,
    tokens: &UsageTokens,
    reported_cost_usd: Option<f64>,
) -> Priced {
    if let Some(cost) = reported_cost_usd.filter(|cost| cost.is_finite() && *cost > 0.0) {
        return Priced {
            cost_usd: Some(cost),
            source: Some("reported"),
            basis: PriceBasis {
                kind: "reported".into(),
                provider: provider.to_string(),
                model: model.map(str::to_owned),
                matched_provider: None,
                matched_model: None,
                source: None,
                verified: None,
                rates: None,
                long_context: false,
                effective_on: None,
                reason: None,
            },
        };
    }
    let unpriced = |reason: &str, matched: Option<&PriceEntry>, long: bool, effective: Option<&str>| {
        Priced {
            cost_usd: None,
            source: None,
            basis: PriceBasis {
                kind: "unpriced".into(),
                provider: provider.to_string(),
                model: model.map(str::to_owned),
                matched_provider: matched.map(|entry| entry.provider.to_string()),
                matched_model: matched.map(|entry| entry.model.to_string()),
                source: matched.map(|entry| entry.source.to_string()),
                verified: matched.map(|entry| entry.verified.to_string()),
                rates: matched.map(|entry| entry.rates.into()),
                long_context: long,
                effective_on: effective.map(str::to_owned),
                reason: Some(reason.into()),
            },
        }
    };
    if !tokens.is_complete() {
        return unpriced("incomplete_tokens", None, false, None);
    }
    let Some(model) = model.filter(|model| !model.is_empty()) else {
        return unpriced("unknown_model", None, false, None);
    };
    let Some(entry) = lookup(provider, model) else {
        return unpriced("unknown_model", None, false, None);
    };
    let input_tokens = tokens
        .uncached_input
        .unwrap_or(0)
        .saturating_add(tokens.cached_input.unwrap_or(0))
        .saturating_add(tokens.cache_creation.unwrap_or(0));
    let (rates, effective, long_context) = entry.rates_for(day, input_tokens);
    let cache_creation = tokens.cache_creation.unwrap_or(0);
    let Some(cache_write_rate) = rates.cache_write else {
        if cache_creation > 0 {
            return unpriced("missing_cache_write_rate", Some(entry), long_context, effective);
        }
        // No cache-write rate on this provider and no cache-write tokens: the
        // cost is still fully known.
        let cost = (tokens.uncached_input.unwrap_or(0) as f64 * rates.input
            + tokens.cached_input.unwrap_or(0) as f64 * rates.cached_input
            + tokens.output.unwrap_or(0) as f64 * rates.output)
            / 1_000_000.0;
        return Priced {
            cost_usd: Some(cost),
            source: Some("estimate"),
            basis: PriceBasis {
                kind: "estimate".into(),
                provider: provider.to_string(),
                model: Some(model.to_string()),
                matched_provider: Some(entry.provider.to_string()),
                matched_model: Some(entry.model.to_string()),
                source: Some(entry.source.to_string()),
                verified: Some(entry.verified.to_string()),
                rates: Some((*rates).into()),
                long_context,
                effective_on: effective.map(str::to_owned),
                reason: None,
            },
        };
    };
    let cost = (tokens.uncached_input.unwrap_or(0) as f64 * rates.input
        + tokens.cached_input.unwrap_or(0) as f64 * rates.cached_input
        + cache_creation as f64 * cache_write_rate
        + tokens.output.unwrap_or(0) as f64 * rates.output)
        / 1_000_000.0;
    Priced {
        cost_usd: Some(cost),
        source: Some("estimate"),
        basis: PriceBasis {
            kind: "estimate".into(),
            provider: provider.to_string(),
            model: Some(model.to_string()),
            matched_provider: Some(entry.provider.to_string()),
            matched_model: Some(entry.model.to_string()),
            source: Some(entry.source.to_string()),
            verified: Some(entry.verified.to_string()),
            rates: Some((*rates).into()),
            long_context,
            effective_on: effective.map(str::to_owned),
            reason: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(input: u64, cached: u64, creation: u64, output: u64) -> UsageTokens {
        UsageTokens {
            uncached_input: Some(input),
            cached_input: Some(cached),
            cache_creation: Some(creation),
            output: Some(output),
        }
    }

    #[test]
    fn normalizes_model_suffixes_and_effort() {
        assert_eq!(normalize_model("Claude-Sonnet-4-5[1m]"), "claude-sonnet-4-5");
        assert_eq!(normalize_model("gpt-5-high"), "gpt-5");
        assert_eq!(normalize_model("openai/gpt-5-mini"), "openai/gpt-5-mini");
    }

    #[test]
    fn estimates_known_model_and_saves_basis() {
        let priced = price(
            "claude-code",
            Some("claude-sonnet-4-5"),
            "2026-12-16",
            &tokens(100_000, 100_000, 0, 100_000),
            None,
        );
        assert_eq!(priced.source, Some("estimate"));
        assert!((priced.cost_usd.unwrap() - (0.30 + 0.03 + 1.50)).abs() < 1e-9);
        assert_eq!(priced.basis.source.as_deref(), Some("https://www.anthropic.com/pricing"));
        assert_eq!(priced.basis.verified.as_deref(), Some("2026-12-16"));
        assert!(!priced.basis.long_context);
    }

    #[test]
    fn long_context_tier_applies_above_threshold() {
        let short = price(
            "claude-code",
            Some("claude-sonnet-4-5"),
            "2026-12-16",
            &tokens(150_000, 0, 0, 0),
            None,
        );
        let long = price(
            "claude-code",
            Some("claude-sonnet-4-5"),
            "2026-12-16",
            &tokens(250_000, 0, 0, 0),
            None,
        );
        assert!((short.cost_usd.unwrap() - 0.45).abs() < 1e-9);
        assert!((long.cost_usd.unwrap() - 1.50).abs() < 1e-9);
        assert!(long.basis.long_context);
    }

    #[test]
    fn fixture_models_are_priced_and_real_scheduled_change_applies() {
        for model in [
            "claude-haiku-5-5",
            "claude-sonnet-5-5",
            "claude-opus-5-5",
            "gpt-5.6-sol",
            "gemini-4-neon",
            "grok-4.5",
        ] {
            let priced = price(
                "claude-code",
                Some(model),
                "2026-12-16",
                &tokens(1000, 0, 0, 100),
                None,
            );
            assert!(priced.cost_usd.is_some(), "{model} must be priced: {priced:?}");
        }
        let before = price(
            "codex",
            Some("gpt-5.6-sol"),
            "2026-11-30",
            &tokens(1_000_000, 0, 0, 0),
            None,
        );
        let after = price(
            "codex",
            Some("gpt-5.6-sol"),
            "2026-12-01",
            &tokens(1_000_000, 0, 0, 0),
            None,
        );
        assert!((before.cost_usd.unwrap() - 4.0).abs() < 1e-9);
        assert!((after.cost_usd.unwrap() - 5.0).abs() < 1e-9);
        assert_eq!(after.basis.effective_on.as_deref(), Some("2026-12-01"));
    }

    #[test]
    fn scheduled_change_takes_effect_on_its_day() {
        const FUTURE: Rates = Rates {
            input: 10.0,
            cached_input: 1.0,
            cache_write: Some(12.0),
            output: 20.0,
        };
        const CHANGES: &[ScheduledChange] = &[ScheduledChange { on: "2027-01-01", rates: FUTURE }];
        let entry = PriceEntry {
            provider: "test",
            model: "future-model",
            rates: RATE_SONNET,
            source: "https://example.test/prices",
            verified: "2026-12-16",
            long_context: None,
            changes: CHANGES,
        };
        let (before, effective, _) = entry.rates_for("2026-12-31", 500_000);
        assert_eq!(before.input, 3.0);
        assert!(effective.is_none());
        let (after, effective, _) = entry.rates_for("2027-01-01", 500_000);
        assert_eq!(after.input, 10.0);
        assert_eq!(effective, Some("2027-01-01"));
    }

    #[test]
    fn unknown_or_incomplete_usage_is_unpriced_not_zero() {
        let unknown = price(
            "claude-code",
            Some("not-a-model"),
            "2026-12-16",
            &tokens(10, 0, 0, 1),
            None,
        );
        assert_eq!(unknown.cost_usd, None);
        assert_eq!(unknown.basis.kind, "unpriced");
        assert_eq!(unknown.basis.reason.as_deref(), Some("unknown_model"));

        let incomplete = UsageTokens {
            uncached_input: Some(10),
            cached_input: None,
            cache_creation: Some(0),
            output: Some(1),
        };
        let unpriced = price(
            "claude-code",
            Some("claude-sonnet-4-5"),
            "2026-12-16",
            &incomplete,
            None,
        );
        assert_eq!(unpriced.cost_usd, None);
        assert_eq!(unpriced.basis.reason.as_deref(), Some("incomplete_tokens"));

        // Zero reported cost is not "free".
        let zero = price(
            "opencode",
            Some("claude-sonnet-4-5"),
            "2026-12-16",
            &tokens(1_000_000, 0, 0, 0),
            Some(0.0),
        );
        assert_eq!(zero.source, Some("estimate"));
        assert!(zero.cost_usd.unwrap() > 0.0);
    }

    #[test]
    fn reported_positive_cost_wins_with_reported_basis() {
        let priced = price(
            "custom",
            Some("unknown"),
            "2026-12-16",
            &tokens(10, 0, 0, 1),
            Some(0.25),
        );
        assert_eq!(priced.cost_usd, Some(0.25));
        assert_eq!(priced.source, Some("reported"));
        assert_eq!(priced.basis.kind, "reported");
    }

    #[test]
    fn missing_cache_write_rate_with_cache_write_tokens_is_unpriced() {
        let priced = price(
            "openai",
            Some("gpt-5"),
            "2026-12-16",
            &tokens(10, 0, 5, 1),
            None,
        );
        assert_eq!(priced.cost_usd, None);
        assert_eq!(priced.basis.reason.as_deref(), Some("missing_cache_write_rate"));
    }
}
