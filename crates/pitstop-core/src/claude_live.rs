//! The five-hour and weekly limits Claude Code hands its status line
//! (`rate_limits` in the session it writes to the command, Claude Code 2.1.80
//! and later, for claude.ai subscribers, once a session has had a reply).
//!
//! The usage endpoint turns reads away often, while these figures come with
//! every reply at no cost. When Claude Code's status line runs
//! `piaz-switch statusline` (see [`crate::statusline`]), they are kept here.
//! The app looks for them every few seconds and lays those newer than the
//! numbers it shows for the account in use over them, whether or not a read
//! failed; they also stand in for a login found lapsed, never for a refused
//! one (see the app's `Readings::figures`). They cover only the two overall
//! limits, so per-model limits still come from the endpoint.
//!
//! Whose they are is the hard part: the session doesn't say, and a session
//! that last spoke to Anthropic before a switch still holds the old account's
//! figures. So they are kept only for the account the app last saw in use,
//! and only when their weekly reset is that account's own, as last read; a
//! week that resets at another time is someone else's. Figures older than
//! the ones kept (another session's last reply) never replace them.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::Result;
use crate::host::Host;
use crate::usage::{Window, FIVE_HOURS, WEEK};
use crate::usage_cache::{status, Cache};
use crate::ProviderId;

const FILE: &str = "claude-live-limits.json";

/// How long kept figures may stand in for a read.
pub const FRESH_FOR: i64 = 15 * 60;

/// How far apart two reset times may be and still be the same one.
const SAME_RESET: i64 = 5 * 60;

/// Figures as kept: whose, when, and the limits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reading {
    /// The account's name in the app.
    pub account: String,
    pub saved_at: i64,
    pub limits: Vec<Limit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limit {
    /// `5h` or `week`, as the app labels them.
    pub label: String,
    pub percent: f64,
    pub resets_at: Option<i64>,
}

impl Limit {
    /// Whether this says more than a reading of the same limit at `percent`,
    /// resetting at `resets_at`: a later period does, the same period only
    /// with more used (use only grows within one), an earlier one never.
    pub fn beats(&self, percent: f64, resets_at: Option<i64>) -> bool {
        if same_reset(self.resets_at, resets_at) {
            return self.percent > percent;
        }
        match (self.resets_at, resets_at) {
            (Some(mine), Some(theirs)) => mine > theirs,
            (Some(_), None) => true,
            (None, _) => false,
        }
    }

    pub fn window(&self) -> Window {
        Window {
            label: self.label.clone(),
            percent: self.percent,
            resets_at: self.resets_at,
            length_secs: Some(if self.label == "5h" { FIVE_HOURS } else { WEEK }),
            quiet: false,
            idle: false,
        }
    }
}

fn path(host: &dyn Host) -> PathBuf {
    host.home().join(".pitstop").join(FILE)
}

/// The limits in one status line input; none without them.
fn limits_of(input: &[u8]) -> Vec<Limit> {
    let Ok(input) = serde_json::from_slice::<Value>(input) else {
        return Vec::new();
    };
    let Some(limits) = input.get("rate_limits") else {
        return Vec::new();
    };
    [("five_hour", "5h"), ("seven_day", "week")]
        .into_iter()
        .filter_map(|(key, label)| {
            let limit = limits.get(key)?;
            let percent = limit.get("used_percentage")?.as_f64()?;
            if !percent.is_finite() || !(0.0..=1000.0).contains(&percent) {
                return None;
            }
            Some(Limit {
                label: label.into(),
                percent,
                resets_at: limit.get("resets_at").and_then(Value::as_i64),
            })
        })
        .collect()
}

/// Whether two readings of a limit are of the same period: they may name its
/// reset a little apart.
pub fn same_reset(a: Option<i64>, b: Option<i64>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if (a - b).abs() <= SAME_RESET)
}

/// The Claude Code account the app last saw in use, when `limits` are surely
/// its own: its last reading has a week still running that resets when
/// theirs does.
fn owner(cache: &Cache, limits: &[Limit], now: i64) -> Option<String> {
    let account = cache
        .tool(ProviderId::ClaudeCode.as_str())?
        .accounts
        .iter()
        .find(|a| a.in_use && a.status == status::OK)?;
    let week = account.windows.iter().find(|w| w.label == "week")?;
    let live_week = limits.iter().find(|l| l.label == "week")?;
    let running = week.resets_at.is_some_and(|at| at > now);
    (running && same_reset(week.resets_at, live_week.resets_at)).then(|| account.name.clone())
}

/// `new` over `old` for one limit: see [`Limit::beats`].
fn newer(old: &Limit, new: &Limit) -> Limit {
    let keep_old = !new.beats(old.percent, old.resets_at)
        && (same_reset(old.resets_at, new.resets_at) || old.resets_at.is_some());
    if keep_old { old } else { new }.clone()
}

/// Keep the limits in a status line `input` for the account in use, when
/// they are surely its own (see the module's note); `cache` is what the app
/// last read. Says whether anything was kept.
pub fn record(host: &dyn Host, input: &[u8], cache: Option<&Cache>, now: i64) -> Result<bool> {
    let limits = limits_of(input);
    if limits.is_empty() {
        return Ok(false);
    }
    let Some(account) = cache.and_then(|c| owner(c, &limits, now)) else {
        return Ok(false);
    };
    let kept = read(host).filter(|r| r.account == account && now - r.saved_at <= FRESH_FOR);
    let limits: Vec<Limit> = match &kept {
        Some(old) => limits
            .iter()
            .map(
                |new| match old.limits.iter().find(|o| o.label == new.label) {
                    Some(o) => newer(o, new),
                    None => new.clone(),
                },
            )
            .collect(),
        None => limits,
    };
    if kept.as_ref().is_some_and(|old| old.limits == limits) {
        // Nothing new: the time kept stays that of the figures.
        return Ok(false);
    }
    let reading = Reading {
        account,
        saved_at: now,
        limits,
    };
    let bytes = serde_json::to_vec(&reading).unwrap_or_default();
    host.write_atomic(&path(host), &bytes)?;
    Ok(true)
}

fn read(host: &dyn Host) -> Option<Reading> {
    serde_json::from_slice(&host.read(&path(host)).ok()??).ok()
}

/// The figures kept, while recent enough to stand in for a read.
pub fn load(host: &dyn Host, now: i64) -> Option<Reading> {
    read(host).filter(|r| now - r.saved_at <= FRESH_FOR && r.saved_at - now <= 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeHost;
    use crate::usage_cache::{AccountCache, ToolCache, WindowCache};

    const NOW: i64 = 1_800_000_000;
    const WEEK_ENDS: i64 = NOW + 3 * 86_400;

    fn input(five: f64, week: f64, week_ends: i64) -> Vec<u8> {
        format!(
            r#"{{"model":{{"display_name":"Opus"}},"rate_limits":{{
            "five_hour":{{"used_percentage":{five},"resets_at":{}}},
            "seven_day":{{"used_percentage":{week},"resets_at":{week_ends}}}}}}}"#,
            NOW + 3600
        )
        .into_bytes()
    }

    fn account(name: &str, in_use: bool, week_ends: i64) -> AccountCache {
        AccountCache {
            name: name.into(),
            in_use,
            plan: None,
            status: status::OK.into(),
            windows: vec![WindowCache {
                label: "week".into(),
                percent: 10.0,
                resets_at: Some(week_ends),
                length_secs: Some(WEEK),
                idle: false,
            }],
            read_at: None,
            turned_away: None,
        }
    }

    fn cache(accounts: Vec<AccountCache>) -> Cache {
        Cache {
            read_at: Some(NOW - 600),
            tools: vec![ToolCache {
                provider: "claude-code".into(),
                accounts,
            }],
        }
    }

    fn percents(reading: &Reading) -> Vec<(&str, f64)> {
        reading
            .limits
            .iter()
            .map(|l| (l.label.as_str(), l.percent))
            .collect()
    }

    #[test]
    fn the_limits_are_kept_for_the_account_in_use_whose_week_they_match() {
        let host = FakeHost::new();
        let cache = cache(vec![
            account("work", false, WEEK_ENDS + 86_400),
            // The endpoint's time may be a little off Claude Code's.
            account("home", true, WEEK_ENDS + 30),
        ]);
        assert!(record(&host, &input(12.5, 41.0, WEEK_ENDS), Some(&cache), NOW).unwrap());
        let kept = load(&host, NOW + 60).unwrap();
        assert_eq!(kept.account, "home");
        assert_eq!(percents(&kept), [("5h", 12.5), ("week", 41.0)]);
        let five = kept.limits[0].window();
        assert_eq!(
            (five.resets_at, five.length_secs),
            (Some(NOW + 3600), Some(FIVE_HOURS))
        );
        assert!(load(&host, NOW + FRESH_FOR + 1).is_none());
    }

    #[test]
    fn figures_of_another_week_or_with_nothing_to_check_against_are_not_kept() {
        let host = FakeHost::new();
        // A session still on the account switched away from: its week
        // resets a day later than the one in use.
        let switched = cache(vec![account("home", true, WEEK_ENDS)]);
        let other = input(80.0, 90.0, WEEK_ENDS + 86_400);
        assert!(!record(&host, &other, Some(&switched), NOW).unwrap());
        // No reading to check against, or a week of its own already over.
        assert!(!record(&host, &input(1.0, 2.0, WEEK_ENDS), None, NOW).unwrap());
        let over = cache(vec![account("home", true, NOW - 60)]);
        assert!(!record(&host, &input(1.0, 2.0, NOW - 60), Some(&over), NOW).unwrap());
        let mut refused = account("home", true, WEEK_ENDS);
        refused.status = status::REFUSED.into();
        assert!(!record(
            &host,
            &input(1.0, 2.0, WEEK_ENDS),
            Some(&cache(vec![refused])),
            NOW
        )
        .unwrap());
        assert!(load(&host, NOW).is_none());
    }

    #[test]
    fn an_input_without_limits_keeps_nothing() {
        let host = FakeHost::new();
        let cache = cache(vec![account("home", true, WEEK_ENDS)]);
        assert!(!record(&host, br#"{"model":{}}"#, Some(&cache), NOW).unwrap());
        assert!(!record(&host, b"not json", Some(&cache), NOW).unwrap());
        assert!(load(&host, NOW).is_none());
    }

    #[test]
    fn an_older_session_never_takes_back_what_a_newer_one_reported() {
        let host = FakeHost::new();
        let cache = cache(vec![account("home", true, WEEK_ENDS)]);
        record(&host, &input(30.0, 50.0, WEEK_ENDS), Some(&cache), NOW).unwrap();
        // Another session's last reply was a while ago: lower figures.
        assert!(!record(&host, &input(20.0, 45.0, WEEK_ENDS), Some(&cache), NOW + 30).unwrap());
        let kept = load(&host, NOW + 30).unwrap();
        assert_eq!(percents(&kept), [("5h", 30.0), ("week", 50.0)]);
        assert_eq!(kept.saved_at, NOW);
        // Higher figures are news.
        record(&host, &input(35.0, 50.0, WEEK_ENDS), Some(&cache), NOW + 60).unwrap();
        assert_eq!(
            percents(&load(&host, NOW + 60).unwrap()),
            [("5h", 35.0), ("week", 50.0)]
        );
    }

    #[test]
    fn a_new_five_hours_starts_afresh() {
        let host = FakeHost::new();
        let cache = cache(vec![account("home", true, WEEK_ENDS)]);
        record(&host, &input(90.0, 50.0, WEEK_ENDS), Some(&cache), NOW).unwrap();
        let next = format!(
            r#"{{"rate_limits":{{"five_hour":{{"used_percentage":3,"resets_at":{}}},
            "seven_day":{{"used_percentage":51,"resets_at":{WEEK_ENDS}}}}}}}"#,
            NOW + 5 * 3600
        );
        record(&host, next.as_bytes(), Some(&cache), NOW + 120).unwrap();
        assert_eq!(
            percents(&load(&host, NOW + 120).unwrap()),
            [("5h", 3.0), ("week", 51.0)]
        );
    }
}
