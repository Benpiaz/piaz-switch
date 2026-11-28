//! What the usage reads say about quota, as events: a snapshot of every
//! readable account every few hours, the most of each limit used before it
//! resets, and when a limit reaches 100%.
//!
//! Only what the app already read is used: no request is made for
//! statistics. An account is a number ("slot") that only means something on
//! this computer; its name stays here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// How often every readable account's quota is sent.
pub const SNAPSHOT_EVERY: i64 = 3 * 3600;
/// A reset moved by less than this is the same period read again.
const SAME_PERIOD: i64 = 10 * 60;
/// A limit not seen for this long is forgotten without an event.
const FORGET_AFTER: i64 = 8 * 86_400;
/// The most slots there are; accounts past it are left out.
pub const MAX_SLOT: u32 = 99;

/// One account as the last read saw it.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    /// The tool, as `claude-code`.
    pub provider: String,
    /// Its name in Piaz Switch: kept on this computer, never sent.
    pub account: String,
    pub plan: Option<String>,
    pub in_use: bool,
    pub windows: Vec<SeenWindow>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeenWindow {
    /// `5h`, `week`, `week Opus`, `month`, or a pool's name.
    pub label: String,
    pub percent: f64,
    pub resets_at: Option<i64>,
    pub length_secs: Option<i64>,
    pub idle: bool,
    pub quiet: bool,
}

/// What is remembered of one limit's current period.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Period {
    pub resets_at: i64,
    #[serde(default)]
    pub length: Option<i64>,
    pub peak: f64,
    pub first_seen: i64,
    pub last_seen: i64,
    /// Its 100% was already sent.
    #[serde(default)]
    pub hit: bool,
    /// It was already at 100% when first seen.
    #[serde(default)]
    pub full_at_first: bool,
}

/// What the tracker keeps between reads and restarts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct QuotaState {
    /// `provider|account` → slot.
    pub slots: BTreeMap<String, u32>,
    pub next_slot: u32,
    /// `provider|account|label` → its period.
    pub periods: BTreeMap<String, Period>,
    pub snapshot_at: Option<i64>,
}

/// A percentage to the nearest 5; 100 only once it is reached.
pub fn pct5(percent: f64) -> i64 {
    if percent >= 99.5 {
        100
    } else {
        (((percent / 5.0).round() * 5.0) as i64).clamp(0, 95)
    }
}

/// A plan as the contract names it.
pub fn plan_slug(plan: &str) -> &'static str {
    let plan = plan.trim().to_ascii_lowercase().replace(['_', ' '], "-");
    match plan.as_str() {
        "free" => "free",
        "pro" => "pro",
        "plus" => "plus",
        "max-5x" | "max5x" => "max-5x",
        "max-20x" | "max20x" => "max-20x",
        "team" => "team",
        "business" => "business",
        "enterprise" => "enterprise",
        "edu" => "edu",
        "ultra" => "ultra",
        _ => "other",
    }
}

/// A name lowered into the contract's `slug`, or none.
fn slug(text: &str) -> Option<String> {
    let s = text.trim().to_ascii_lowercase().replace(' ', "-");
    super::contract::format_fits("slug", &s).then_some(s)
}

/// A limit's label as the contract names it, and its model for a weekly
/// limit of one model.
pub fn window_of(provider: &str, label: &str) -> (&'static str, Option<String>) {
    match label {
        "5h" => ("5h", None),
        "week" => ("week", None),
        "month" => ("month", None),
        _ => match label.strip_prefix("week ") {
            Some(model) => (
                "week-model",
                Some(slug(model).unwrap_or_else(|| "other".into())),
            ),
            None if provider == "antigravity" => ("pool", None),
            None => ("other", None),
        },
    }
}

fn plan_value(plan: Option<&str>) -> Value {
    plan.map(|p| Value::String(plan_slug(p).into()))
        .unwrap_or(Value::Null)
}

impl QuotaState {
    /// The slot of `provider|account`, given out the first time it is seen.
    pub fn slot(&mut self, provider: &str, account: &str) -> Option<u32> {
        let key = format!("{provider}|{account}");
        if let Some(&slot) = self.slots.get(&key) {
            return Some(slot);
        }
        let slot = self.next_slot.max(1);
        if slot > MAX_SLOT {
            return None;
        }
        self.slots.insert(key, slot);
        self.next_slot = slot + 1;
        Some(slot)
    }

    /// An account renamed keeps its slot and its periods.
    pub fn rename(&mut self, provider: &str, old: &str, new: &str) {
        if let Some(slot) = self.slots.remove(&format!("{provider}|{old}")) {
            self.slots.insert(format!("{provider}|{new}"), slot);
        }
        let prefix = format!("{provider}|{old}|");
        let moved: Vec<String> = self
            .periods
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .cloned()
            .collect();
        for key in moved {
            if let Some(period) = self.periods.remove(&key) {
                let label = &key[prefix.len()..];
                self.periods
                    .insert(format!("{provider}|{new}|{label}"), period);
            }
        }
    }

    /// What the last read says, as events: `(name, fields)`.
    pub fn observe(&mut self, seen: &[Seen], now: i64) -> Vec<(&'static str, Map<String, Value>)> {
        let mut out = Vec::new();
        let snapshot_due = self.snapshot_at.is_none_or(|at| now - at >= SNAPSHOT_EVERY);
        let mut snapped = false;
        for account in seen {
            let Some(slot) = self.slot(&account.provider, &account.account) else {
                continue;
            };
            let plan = plan_value(account.plan.as_deref());
            let mut snapshot: BTreeMap<&str, i64> = BTreeMap::new();
            for w in &account.windows {
                if w.idle || w.quiet {
                    continue;
                }
                let (window, model) = window_of(&account.provider, &w.label);
                let percent = pct5(w.percent);
                let field = match window {
                    "5h" => Some("fiveHour"),
                    "week" => Some("week"),
                    "week-model" => Some("weekModel"),
                    "month" => Some("month"),
                    _ => None,
                };
                if let Some(field) = field {
                    let best = snapshot.entry(field).or_insert(percent);
                    *best = (*best).max(percent);
                }
                let Some(resets_at) = w.resets_at else {
                    continue;
                };
                let key = format!("{}|{}|{}", account.provider, account.account, w.label);
                let ended = self.periods.get(&key).filter(|p| {
                    resets_at > p.resets_at + SAME_PERIOD
                        || (now >= p.resets_at && resets_at > p.resets_at)
                });
                if let Some(old) = ended.cloned() {
                    out.push((
                        "quota.window.reset",
                        fields(json!({
                            "provider": account.provider,
                            "slot": slot,
                            "plan": plan,
                            "window": window,
                            "model": model,
                            "peak": pct5(old.peak),
                            "observed": watched_whole(&old),
                        })),
                    ));
                    self.periods.remove(&key);
                }
                let period = self.periods.entry(key).or_insert_with(|| Period {
                    resets_at,
                    length: w.length_secs,
                    peak: w.percent,
                    first_seen: now,
                    last_seen: now,
                    hit: false,
                    full_at_first: w.percent >= 99.5,
                });
                period.peak = period.peak.max(w.percent);
                period.last_seen = now;
                period.resets_at = period.resets_at.max(resets_at);
                if period.length.is_none() {
                    period.length = w.length_secs;
                }
                if w.percent >= 99.5 && !period.hit {
                    period.hit = true;
                    out.push((
                        "quota.limit.hit",
                        fields(json!({
                            "provider": account.provider,
                            "slot": slot,
                            "plan": plan,
                            "window": window,
                            "model": model,
                            "elapsedShare": elapsed_share(period, now),
                            "inUse": account.in_use,
                        })),
                    ));
                }
            }
            if snapshot_due && !snapshot.is_empty() {
                let mut event = fields(json!({
                    "provider": account.provider,
                    "slot": slot,
                    "plan": plan,
                    "inUse": account.in_use,
                }));
                for name in ["fiveHour", "week", "weekModel", "month"] {
                    event.insert(
                        name.into(),
                        snapshot.get(name).map_or(Value::Null, |p| json!(p)),
                    );
                }
                out.push(("quota.snapshot", event));
                snapped = true;
            }
        }
        if snapped {
            self.snapshot_at = Some(now);
        }
        self.periods.retain(|_, p| now - p.last_seen < FORGET_AFTER);
        out
    }
}

fn fields(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Whether the app watched a period from near its start to near its end, so
/// its peak is the real one.
fn watched_whole(p: &Period) -> bool {
    let Some(length) = p.length.filter(|l| *l > 0) else {
        return false;
    };
    let start = p.resets_at - length;
    let slack = length / 10;
    p.first_seen <= start + slack && p.last_seen >= p.resets_at - slack
}

/// How far into its period a limit reached 100%, to the nearest 10%; none
/// when it was full before the app first saw it.
fn elapsed_share(p: &Period, now: i64) -> Value {
    let Some(length) = p.length.filter(|l| *l > 0) else {
        return Value::Null;
    };
    if p.full_at_first {
        return Value::Null;
    }
    let start = p.resets_at - length;
    let share = ((now - start) as f64 / length as f64 * 10.0).round() as i64 * 10;
    json!(share.clamp(0, 100))
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i64 = 3600;
    const T0: i64 = 1_800_000_000;

    fn window(label: &str, percent: f64, resets_at: i64, length: i64) -> SeenWindow {
        SeenWindow {
            label: label.into(),
            percent,
            resets_at: Some(resets_at),
            length_secs: Some(length),
            idle: false,
            quiet: false,
        }
    }

    fn account(name: &str, windows: Vec<SeenWindow>) -> Seen {
        Seen {
            provider: "claude-code".into(),
            account: name.into(),
            plan: Some("Max 20x".into()),
            in_use: true,
            windows,
        }
    }

    fn names(events: &[(&'static str, Map<String, Value>)]) -> Vec<&'static str> {
        events.iter().map(|(n, _)| *n).collect()
    }

    #[test]
    fn percentages_go_to_the_nearest_five_and_100_only_once_reached() {
        assert_eq!(pct5(0.0), 0);
        assert_eq!(pct5(47.0), 45);
        assert_eq!(pct5(48.0), 50);
        assert_eq!(pct5(98.0), 95);
        assert_eq!(pct5(99.6), 100);
        assert_eq!(pct5(130.0), 100);
    }

    #[test]
    fn plans_and_limits_are_named_as_the_contract_names_them() {
        assert_eq!(plan_slug("Max 20x"), "max-20x");
        assert_eq!(plan_slug("Pro"), "pro");
        assert_eq!(plan_slug("Ben's own plan"), "other");
        assert_eq!(
            window_of("claude-code", "week Opus"),
            ("week-model", Some("opus".into()))
        );
        assert_eq!(
            window_of("claude-code", "week Claude Design"),
            ("week-model", Some("claude-design".into()))
        );
        assert_eq!(
            window_of("claude-code", "week ben@x.com"),
            ("week-model", Some("other".into()))
        );
        assert_eq!(window_of("antigravity", "Gemini Pro"), ("pool", None));
        assert_eq!(window_of("cursor", "month"), ("month", None));
    }

    #[test]
    fn the_first_read_sends_a_snapshot_and_the_next_one_waits_three_hours() {
        let mut state = QuotaState::default();
        let read = [account(
            "work",
            vec![
                window("5h", 47.0, T0 + 2 * H, 5 * H),
                window("week", 61.0, T0 + 3 * 86_400, 7 * 86_400),
            ],
        )];
        let events = state.observe(&read, T0);
        assert_eq!(names(&events), ["quota.snapshot"]);
        let snap = &events[0].1;
        assert_eq!(snap["slot"], 1);
        assert_eq!(snap["plan"], "max-20x");
        assert_eq!(snap["fiveHour"], 45);
        assert_eq!(snap["week"], 60);
        assert_eq!(snap["weekModel"], Value::Null);
        assert!(!snap.contains_key("account"));
        assert!(state.observe(&read, T0 + H).is_empty());
        assert_eq!(names(&state.observe(&read, T0 + 3 * H)), ["quota.snapshot"]);
    }

    #[test]
    fn accounts_keep_their_slot_and_a_rename_keeps_it_too() {
        let mut state = QuotaState::default();
        assert_eq!(state.slot("claude-code", "a"), Some(1));
        assert_eq!(state.slot("codex", "a"), Some(2));
        assert_eq!(state.slot("claude-code", "a"), Some(1));
        state.rename("claude-code", "a", "b");
        assert_eq!(state.slot("claude-code", "b"), Some(1));
        assert_eq!(state.slot("claude-code", "c"), Some(3));
    }

    #[test]
    fn a_reset_sends_the_peak_of_the_period_and_whether_it_was_watched_whole() {
        let mut state = QuotaState::default();
        let start = T0;
        let end = start + 5 * H;
        state.observe(
            &[account("work", vec![window("5h", 2.0, end, 5 * H)])],
            start + 60,
        );
        state.observe(
            &[account("work", vec![window("5h", 83.0, end, 5 * H)])],
            start + 2 * H,
        );
        state.observe(
            &[account("work", vec![window("5h", 71.0, end, 5 * H)])],
            end - 10 * 60,
        );
        // The next period: its reset is five hours later.
        let events = state.observe(
            &[account("work", vec![window("5h", 0.0, end + 5 * H, 5 * H)])],
            end + 120,
        );
        let reset = events
            .iter()
            .find(|(n, _)| *n == "quota.window.reset")
            .unwrap();
        assert_eq!(reset.1["peak"], 85);
        assert_eq!(reset.1["observed"], true);
        assert_eq!(reset.1["window"], "5h");
    }

    #[test]
    fn a_period_seen_only_in_part_is_not_watched_whole() {
        let mut state = QuotaState::default();
        let end = T0 + 5 * H;
        state.observe(
            &[account("work", vec![window("5h", 40.0, end, 5 * H)])],
            T0 + 3 * H,
        );
        let events = state.observe(
            &[account("work", vec![window("5h", 5.0, end + 5 * H, 5 * H)])],
            end + 4 * H,
        );
        let reset = events
            .iter()
            .find(|(n, _)| *n == "quota.window.reset")
            .unwrap();
        assert_eq!(reset.1["observed"], false);
    }

    #[test]
    fn a_reset_read_a_few_seconds_apart_is_the_same_period() {
        let mut state = QuotaState::default();
        let end = T0 + 5 * H;
        state.observe(&[account("work", vec![window("5h", 10.0, end, 5 * H)])], T0);
        let events = state.observe(
            &[account("work", vec![window("5h", 12.0, end + 30, 5 * H)])],
            T0 + 600,
        );
        assert!(names(&events).iter().all(|n| *n != "quota.window.reset"));
    }

    #[test]
    fn reaching_100_is_sent_once_with_how_far_into_the_period() {
        let mut state = QuotaState::default();
        let end = T0 + 5 * H;
        state.observe(
            &[account("work", vec![window("5h", 50.0, end, 5 * H)])],
            T0 + H,
        );
        let events = state.observe(
            &[account("work", vec![window("5h", 100.0, end, 5 * H)])],
            T0 + 3 * H + 30 * 60,
        );
        let hit = events
            .iter()
            .find(|(n, _)| *n == "quota.limit.hit")
            .unwrap();
        assert_eq!(hit.1["elapsedShare"], 70);
        assert_eq!(hit.1["inUse"], true);
        let again = state.observe(
            &[account("work", vec![window("5h", 100.0, end, 5 * H)])],
            T0 + 4 * H,
        );
        assert!(names(&again).iter().all(|n| *n != "quota.limit.hit"));
    }

    #[test]
    fn a_limit_already_full_when_first_seen_says_no_time() {
        let mut state = QuotaState::default();
        let events = state.observe(
            &[account("work", vec![window("5h", 100.0, T0 + H, 5 * H)])],
            T0,
        );
        let hit = events
            .iter()
            .find(|(n, _)| *n == "quota.limit.hit")
            .unwrap();
        assert_eq!(hit.1["elapsedShare"], Value::Null);
    }

    #[test]
    fn idle_and_unused_model_limits_are_left_out() {
        let mut state = QuotaState::default();
        let mut idle = window("5h", 0.0, T0 + H, 5 * H);
        idle.idle = true;
        let mut quiet = window("week Opus", 0.0, T0 + H, 7 * 86_400);
        quiet.quiet = true;
        assert!(state
            .observe(&[account("work", vec![idle, quiet])], T0)
            .is_empty());
    }

    #[test]
    fn the_weekly_model_limits_send_their_fullest() {
        let mut state = QuotaState::default();
        let read = [account(
            "work",
            vec![
                window("week Opus", 20.0, T0 + H, 7 * 86_400),
                window("week Fable", 55.0, T0 + H, 7 * 86_400),
            ],
        )];
        let events = state.observe(&read, T0);
        assert_eq!(events[0].1["weekModel"], 55);
    }

    #[test]
    fn every_event_it_makes_fits_the_contract() {
        let c = super::super::contract::contract();
        let mut state = QuotaState::default();
        let end = T0 + 5 * H;
        let mut all = state.observe(
            &[account(
                "work",
                vec![
                    window("5h", 50.0, end, 5 * H),
                    window("week Opus", 30.0, end, 7 * 86_400),
                ],
            )],
            T0 + H,
        );
        all.extend(state.observe(
            &[account("work", vec![window("5h", 100.0, end, 5 * H)])],
            T0 + 2 * H,
        ));
        all.extend(state.observe(
            &[account("work", vec![window("5h", 0.0, end + 5 * H, 5 * H)])],
            end + 60,
        ));
        assert!(names(&all).contains(&"quota.window.reset"));
        assert!(names(&all).contains(&"quota.limit.hit"));
        for (name, props) in &all {
            let shaped = c.shape(name, props).unwrap();
            assert_eq!(&shaped, props, "{name} lost a field");
        }
    }
}
