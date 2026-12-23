//! Anonymous usage statistics in the app: on unless turned off by `PIAZ_SWITCH_TELEMETRY=0`, `DO_NOT_TRACK=1`, a CI
//! machine, a machine policy or `"telemetry": false` in `~/.pitstop/app.json`,
//! with no switch in the window; the privacy page and the README say how.
//! Made from what the app already does (the activity log, the usage reads),
//! kept in a queue on this computer, and sent in the background. The rules
//! and the events are in pitstop-core's `telemetry` and
//! `telemetry/schema.json`.

use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use pitstop_core::activity::{verb, Entry};
use pitstop_core::telemetry::events::{self, ReadFailure, FAILURE_EVERY};
use pitstop_core::telemetry::policy::{self, Choice, Standing};
use pitstop_core::telemetry::send::{self, Delivery, Transport};
use pitstop_core::telemetry::{self as stats, quota, store, Envelope};
use pitstop_core::Host;
use serde_json::{json, Map, Value};
use tauri::AppHandle;

use crate::app;
use crate::i18n::Lang;
use crate::model::{Late, Snapshot, ToolView, UsageView};
use crate::settings;

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// How often waiting events are sent, and a heartbeat looked at.
const ROUND: Duration = Duration::from_secs(5 * 60);
/// The first round after the app starts, once its first read is in.
const FIRST_ROUND: Duration = Duration::from_secs(30);
/// Batches sent in one round at most.
const BATCHES_PER_ROUND: usize = 5;
const HEARTBEAT_EVERY: i64 = 86_400;

/// One change at a time to what statistics keep on disk.
static LOCK: Mutex<()> = Mutex::new(());
/// The features already counted this run.
static FEATURES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn url() -> String {
    env(stats::ENV_URL)
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| stats::URL.to_owned())
}

/// Where statistics stand: the setting in `app.json`, and whatever turns
/// them off over it.
pub fn standing(host: &dyn Host) -> Standing {
    let policy_bytes = std::fs::read(policy::policy_path(&env)).ok();
    Standing {
        choice: Choice::from_setting(settings::telemetry(host)),
        lock: policy::lock(
            &env,
            policy_bytes.as_deref(),
            &url(),
            cfg!(debug_assertions),
        ),
    }
}

/// `10` or `11` on Windows, the major version on macOS; looked up once.
fn os_major() -> Option<String> {
    static MAJOR: OnceLock<Option<String>> = OnceLock::new();
    MAJOR.get_or_init(look_up_os_major).clone()
}

#[cfg(windows)]
fn look_up_os_major() -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("cmd")
        .args(["/C", "ver"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    windows_major(&String::from_utf8_lossy(&out.stdout))
}

/// From `Microsoft Windows [Version 10.0.26100.1]`: Windows 11 is build
/// 22000 and later, though it still says 10.
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_major(ver: &str) -> Option<String> {
    let numbers = ver.split("Version ").nth(1)?;
    let mut parts = numbers.trim().trim_end_matches(']').split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let _minor = parts.next()?;
    let build: u32 = parts.next()?.parse().ok()?;
    Some(if major == 10 && build >= 22_000 {
        "11".into()
    } else {
        major.to_string()
    })
}

#[cfg(target_os = "macos")]
fn look_up_os_major() -> Option<String> {
    let out = std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim().split('.').next().map(str::to_owned)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn look_up_os_major() -> Option<String> {
    None
}

fn envelope(host: &dyn Host) -> Envelope {
    let lang = Lang::resolve(settings::load(host).language.as_deref()).code();
    Envelope::here(VERSION, cfg!(debug_assertions), lang, os_major())
}

/// Queue events, if statistics are on, asked under the lock so statistics
/// turned off a moment before win. An event the contract refuses is left out;
/// nothing here ever stops what the app was doing.
fn record_all(host: &dyn Host, events: Vec<(&'static str, Map<String, Value>)>) {
    if events.is_empty() {
        return;
    }
    let _guard = LOCK.lock();
    record_locked(host, &events);
}

/// The same, for a caller already holding the lock.
fn record_locked(host: &dyn Host, events: &[(&'static str, Map<String, Value>)]) {
    let standing = standing(host);
    if standing.sending() {
        stats::record(host, &standing, &envelope(host), events, app::now());
    }
}

fn record(host: &dyn Host, name: &'static str, props: Map<String, Value>) {
    record_all(host, vec![(name, props)]);
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// A change just logged: a switch, an account added or removed, a renewal,
/// a warm-up. A rename moves the account's slot along.
pub fn on_activity(host: &dyn Host, entry: &Entry) {
    if !standing(host).sending() {
        return;
    }
    if entry.verb == verb::RENAME && entry.worked() {
        if let (Some(provider), Some(old), Some(new)) =
            (&entry.provider, &entry.from, &entry.account)
        {
            let _guard = LOCK.lock();
            if !standing(host).sending() {
                return;
            }
            let mut state = store::load_state(host);
            state.quota.rename(provider, old, new);
            let _ = store::save_state(host, &state);
        }
        return;
    }
    let plan = match entry.verb.as_str() {
        verb::ENROLL | verb::SIGN_IN | verb::SIGN_IN_AGAIN => plan_of(entry),
        _ => None,
    };
    if let Some((name, props)) = events::from_activity(entry, plan.as_deref()) {
        record(host, name, props);
    }
}

fn plan_of(entry: &Entry) -> Option<String> {
    let state = app::engine().state().ok()?;
    state
        .accounts
        .iter()
        .find(|a| {
            Some(a.provider.as_str()) == entry.provider.as_deref()
                && Some(&a.name) == entry.account.as_ref()
        })
        .and_then(|a| a.plan.clone())
}

/// What `tools` say of usage at `now`: the accounts read just now, and the
/// reads that failed, by tool. Numbers left standing over a failed read were
/// counted when they came, and count again only while they are not old.
fn seen_of(tools: &[ToolView], now: i64) -> (Vec<quota::Seen>, Vec<(&'static str, ReadFailure)>) {
    let mut seen = Vec::new();
    let mut failed = Vec::new();
    for tool in tools {
        for account in &tool.accounts {
            let failure = match &account.usage {
                Some(UsageView::Expired) => Some(ReadFailure::Expired),
                Some(UsageView::Unauthorized) => Some(ReadFailure::Unauthorized),
                _ => account.failure().map(|why| match why {
                    Late::RateLimited => ReadFailure::RateLimited,
                    Late::Offline => ReadFailure::Offline,
                    Late::Failed => ReadFailure::Other,
                }),
            };
            failed.extend(failure.map(|kind| (tool.id, kind)));
            let Some(UsageView::Ok { windows, .. }) = &account.usage else {
                continue;
            };
            if account.is_old(now) {
                continue;
            }
            seen.push(quota::Seen {
                provider: tool.id.to_owned(),
                account: account.name.clone(),
                plan: account.plan.clone(),
                in_use: account.in_use,
                windows: windows
                    .iter()
                    .map(|w| quota::SeenWindow {
                        label: w.label.clone(),
                        percent: w.percent,
                        resets_at: w.resets_at,
                        length_secs: w.length_secs,
                        idle: w.idle,
                        quiet: w.quiet,
                    })
                    .collect(),
            });
        }
    }
    (seen, failed)
}

/// A pass over the accounts just ended: quota snapshots, resets and limits reached,
/// and failed reads, at most once every few hours each.
pub fn after_read(app: &AppHandle) {
    let host = app::host();
    if !standing(&host).sending() {
        return;
    }
    let Some(snapshot) = app::snapshot(app) else {
        return;
    };
    let now = app::now();
    let (seen, failed) = seen_of(&snapshot.tools, now);
    let _guard = LOCK.lock();
    // Asked again under the lock: turned off just now leaves nothing behind.
    if !standing(&host).sending() {
        return;
    }
    let events = {
        let mut state = store::load_state(&host);
        let mut out = state.quota.observe(&seen, now);
        for (provider, kind) in failed {
            let key = format!("{provider}|{}", kind.code());
            if state
                .failures_sent
                .get(&key)
                .is_none_or(|at| now - at >= FAILURE_EVERY)
            {
                state.failures_sent.insert(key, now);
                out.push((
                    "quota.read.failed",
                    object(json!({"provider": provider, "kind": kind.code()})),
                ));
            }
        }
        let _ = store::save_state(&host, &state);
        out
    };
    record_locked(&host, &events);
}

/// What `app.started` and `app.heartbeat` say: accounts per tool as a
/// range, and the automatic features chosen.
fn start_fields(snapshot: &Snapshot) -> Map<String, Value> {
    let count = |id: &str| {
        let n = snapshot
            .tools
            .iter()
            .find(|t| t.id == id)
            .map_or(0, |t| t.accounts.len());
        events::count_bucket(n)
    };
    let a = &snapshot.automation;
    object(json!({
        "accountsClaude": count("claude-code"),
        "accountsCodex": count("codex"),
        "accountsCursor": count("cursor"),
        "accountsAntigravity": count("antigravity"),
        "autoSwitch": a.auto_switch,
        "autoSwitchAt": a.auto_switch_at,
        "useFirst": serde_json::to_value(a.use_first).unwrap_or(Value::Null),
        "warmUp": events::count_bucket(a.warm_up.iter().filter(|r| r.on).count()),
        "notifyRunOut": a.notify_run_out,
        "notifyNear": a.notify_near,
        "autostart": snapshot.autostart,
    }))
}

/// `app.started` (or a heartbeat), with `app.updated` first when the version
/// changed since statistics last ran.
fn announce(app: &AppHandle, heartbeat: bool) {
    let host = app::host();
    if !standing(&host).sending() {
        return;
    }
    let Some(snapshot) = app::snapshot(app) else {
        return;
    };
    let now = app::now();
    let mut out = Vec::new();
    let _guard = LOCK.lock();
    if !standing(&host).sending() {
        return;
    }
    {
        let mut state = store::load_state(&host);
        if !heartbeat {
            if let Some(from) = state.last_version.as_deref().filter(|v| *v != VERSION) {
                out.push(("app.updated", object(json!({"from": from, "to": VERSION}))));
            }
            state.last_version = Some(VERSION.to_owned());
        }
        state.heartbeat_at = Some(now);
        let _ = store::save_state(&host, &state);
    }
    out.push((
        if heartbeat {
            "app.heartbeat"
        } else {
            "app.started"
        },
        start_fields(&snapshot),
    ));
    record_locked(&host, &out);
}

/// A heartbeat once the app has run a day since the last one.
fn heartbeat_if_due(app: &AppHandle) {
    let host = app::host();
    if !standing(&host).sending() {
        return;
    }
    let due = store::load_state(&host)
        .heartbeat_at
        .is_none_or(|at| app::now() - at >= HEARTBEAT_EVERY);
    if due {
        announce(app, true);
    }
}

fn jitter() -> f64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    f64::from(nanos % 1000) / 1000.0
}

/// Send what waits, a batch at a time, until nothing is left, a send fails,
/// or the round's share is spent.
fn flush(host: &dyn Host) {
    if !standing(host).sending() {
        drop_waiting(host);
        return;
    }
    let http = send::Http::new(VERSION);
    let events_url = format!("{}/v1/events", url());
    for _ in 0..BATCHES_PER_ROUND {
        let batch = {
            let _guard = LOCK.lock();
            if !standing(host).sending() {
                return;
            }
            stats::take_batch(host, app::now())
        };
        let Some(batch) = batch else {
            return;
        };
        // Asked once more right before it goes: turned off meanwhile keeps it here.
        if !standing(host).sending() {
            return;
        }
        let delivery = http.post(&events_url, &batch.body);
        {
            let _guard = LOCK.lock();
            // Turned off while the batch was out: nothing more is kept.
            if !standing(host).sending() {
                return;
            }
            stats::settle(host, &batch, &delivery, app::now(), jitter());
        }
        if !matches!(delivery, Delivery::Accepted | Delivery::Rejected(_)) {
            return;
        }
    }
}

/// Statistics turned off: whatever waits is dropped unsent, and the ID
/// stays, so turning them on again is not a new install.
fn drop_waiting(host: &dyn Host) {
    let _guard = LOCK.lock();
    if !standing(host).sending() && !store::load_queue(host).is_empty() {
        stats::turn_off(host);
    }
}

/// The background work: the start, heartbeats, and sending.
pub fn start(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        if standing(&app::host()).sending() {
            let _ = os_major();
        }
        std::thread::sleep(FIRST_ROUND);
        // The start needs the first look at the accounts; it comes within
        // seconds, but a slow machine may take longer.
        for _ in 0..60 {
            if app::snapshot(&app).is_some() {
                break;
            }
            std::thread::sleep(Duration::from_secs(5));
        }
        announce(&app, false);
        loop {
            flush(&app::host());
            heartbeat_if_due(&app);
            std::thread::sleep(ROUND);
        }
    });
}

/// A feature used, counted once each time the app runs.
pub fn feature(name: &'static str) {
    let host = app::host();
    if !standing(&host).sending() {
        return;
    }
    {
        let Ok(mut seen) = FEATURES.lock() else {
            return;
        };
        if seen.contains(&name) {
            return;
        }
        seen.push(name);
    }
    record(&host, "feature.used", object(json!({"feature": name})));
}

// ---------- the window ----------

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("a blocking task panicked")
}

/// A feature the window saw used.
#[tauri::command]
pub async fn telemetry_feature(feature: String) {
    const FROM_WINDOW: [&str; 5] = [
        "usage.open",
        "activity.open",
        "diagnostics.open",
        "webWindow.open",
        "update.install",
    ];
    if let Some(name) = FROM_WINDOW.iter().copied().find(|f| *f == feature) {
        blocking(move || self::feature(name)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AccountView, LateView};

    const NOW: i64 = 1_800_000_000;

    /// An account whose numbers were read `ago` seconds before [`NOW`], the
    /// last read since having failed for `late`.
    fn read(name: &str, ago: i64, late: Option<Late>) -> AccountView {
        AccountView {
            name: name.into(),
            label: None,
            plan: None,
            in_use: false,
            parked_at: None,
            usage: Some(UsageView::Ok {
                windows: Vec::new(),
                balance: None,
            }),
            read_at: Some(NOW - ago),
            late: late.map(|why| LateView {
                why,
                message: String::new(),
            }),
            next_read_at: None,
        }
    }

    fn unread(name: &str, usage: UsageView) -> AccountView {
        AccountView {
            usage: Some(usage),
            read_at: None,
            ..read(name, 0, None)
        }
    }

    #[test]
    fn only_numbers_just_read_count_as_seen_and_every_failed_read_as_one() {
        let failed = UsageView::Failed {
            message: String::new(),
            rate_limited: false,
            offline: true,
            why: None,
        };
        let tools = [crate::model::ToolView {
            id: "claude-code",
            name: "Claude Code",
            installed: Some(true),
            live: crate::model::LiveView::LoggedOut,
            accounts: vec![
                read("fresh", 15 * 60, None),
                read("old", 15 * 60 + 1, None),
                read("fresh-but-late", 60, Some(Late::RateLimited)),
                read("old-and-late", 3600, Some(Late::Failed)),
                unread("refused", UsageView::Unauthorized),
                unread("lapsed", UsageView::Expired),
                unread("offline", failed),
                AccountView {
                    usage: None,
                    ..unread("unread", UsageView::Expired)
                },
            ],
        }];
        let (seen, failed) = seen_of(&tools, NOW);
        let names: Vec<_> = seen.iter().map(|s| s.account.as_str()).collect();
        assert_eq!(names, ["fresh", "fresh-but-late"]);
        let kinds: Vec<_> = failed.iter().map(|(_, kind)| kind.code()).collect();
        assert_eq!(
            kinds,
            [
                ReadFailure::RateLimited,
                ReadFailure::Other,
                ReadFailure::Unauthorized,
                ReadFailure::Expired,
                ReadFailure::Offline,
            ]
            .map(|kind| kind.code())
        );
    }

    #[test]
    fn windows_11_is_build_22000_and_later() {
        assert_eq!(
            windows_major("\r\nMicrosoft Windows [Version 10.0.26300.7171]\r\n").as_deref(),
            Some("11")
        );
        assert_eq!(
            windows_major("Microsoft Windows [Version 10.0.19045.5737]").as_deref(),
            Some("10")
        );
        assert_eq!(windows_major("nothing here"), None);
    }
}
