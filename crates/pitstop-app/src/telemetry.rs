//! Anonymous usage statistics in the app: off until the person says yes,
//! made from what the app already does (the activity log, the usage reads),
//! kept in a queue Settings can show, and sent in the background. The rules
//! and the events are in pitstop-core's `telemetry` and
//! `telemetry/schema.json`.

use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use pitstop_core::activity::{verb, Entry};
use pitstop_core::telemetry::events::{self, ReadFailure, FAILURE_EVERY};
use pitstop_core::telemetry::policy::{self, Choice, Lock, Standing};
use pitstop_core::telemetry::send::{self, Delivery, Transport};
use pitstop_core::telemetry::{self as stats, quota, store, Envelope};
use pitstop_core::Host;
use serde::Serialize;
use serde_json::{json, Map, Value};
use tauri::AppHandle;

use crate::app;
use crate::i18n::Lang;
use crate::model::{Snapshot, UiError, UsageView};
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

/// Where statistics stand: the person's answer, and whatever turns them off
/// over it.
pub fn standing(host: &dyn Host) -> Standing {
    let policy_bytes = std::fs::read(policy::policy_path(&env)).ok();
    Standing {
        choice: Choice::from_setting(settings::load(host).telemetry),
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

/// Queue events, if statistics are on, asked under the lock so a no that
/// came a moment before wins. An event the contract refuses is left out;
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

/// What a snapshot's usage says: the accounts read, and the reads that
/// failed, by tool.
fn seen_of(snapshot: &Snapshot) -> (Vec<quota::Seen>, Vec<(&'static str, ReadFailure)>) {
    let mut seen = Vec::new();
    let mut failed = Vec::new();
    for tool in &snapshot.tools {
        for account in &tool.accounts {
            match &account.usage {
                Some(UsageView::Ok { windows }) => seen.push(quota::Seen {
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
                }),
                Some(UsageView::Expired) => failed.push((tool.id, ReadFailure::Expired)),
                Some(UsageView::Unauthorized) => failed.push((tool.id, ReadFailure::Unauthorized)),
                Some(UsageView::Failed {
                    rate_limited,
                    offline,
                    ..
                }) => failed.push((
                    tool.id,
                    if *rate_limited {
                        ReadFailure::RateLimited
                    } else if *offline {
                        ReadFailure::Offline
                    } else {
                        ReadFailure::Other
                    },
                )),
                None => {}
            }
        }
    }
    (seen, failed)
}

/// A usage read just ended: quota snapshots, resets and limits reached,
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
    let (seen, failed) = seen_of(&snapshot);
    let _guard = LOCK.lock();
    // Asked again under the lock: a no just now leaves nothing behind.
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
        // Asked once more right before it goes: a no in the meantime keeps it here.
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

// ---------- Settings ----------

/// What Settings shows of statistics.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryView {
    pub choice: Choice,
    pub lock: Option<Lock>,
    /// Events waiting to be sent.
    pub pending: usize,
    pub last_sent_at: Option<i64>,
    pub last_error: Option<String>,
    /// There is an ID, so something may have been sent: its data can be
    /// deleted on the server, statistics on or off.
    pub has_id: bool,
}

fn view(host: &dyn Host) -> TelemetryView {
    let standing = standing(host);
    let state = store::load_state(host);
    TelemetryView {
        choice: standing.choice,
        lock: standing.lock,
        pending: store::load_queue(host).len(),
        last_sent_at: state.last_sent_at,
        last_error: state.last_error,
        has_id: store::install_id(host).is_some(),
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("a blocking task panicked")
}

#[tauri::command]
pub async fn get_telemetry() -> TelemetryView {
    blocking(|| view(&app::host())).await
}

/// The person's answer. Yes makes the ID (once) and says the app started;
/// no drops everything waiting and keeps nothing but the ID, so saying yes
/// again is not a new install.
#[tauri::command]
pub async fn set_telemetry(app: AppHandle, on: bool) -> Result<TelemetryView, UiError> {
    blocking(move || {
        let host = app::host();
        if on && standing(&host).lock.is_some() {
            return Err(UiError::new(
                "telemetryLocked",
                "statistics are turned off on this computer",
            ));
        }
        {
            let _guard = LOCK.lock();
            let mut saved = settings::load(&host);
            saved.telemetry = Some(on);
            settings::save(&host, &saved).map_err(|e| UiError::from(&e))?;
            if !on {
                stats::turn_off(&host);
            }
        }
        if on {
            let made = {
                let _guard = LOCK.lock();
                store::ensure_install_id(&host)
                    .map_err(|e| UiError::from(&e))?
                    .1
            };
            if made {
                record(&host, "install.created", Map::new());
            }
            announce(&app, false);
        }
        Ok(view(&host))
    })
    .await
}

/// The events waiting to be sent, exactly as they will be sent.
#[derive(Debug, Clone, Serialize)]
pub struct Waiting {
    /// How many wait in all.
    pub total: usize,
    /// The next ones to go, in the order they will be sent.
    pub events: Vec<Value>,
}

/// How many of the waiting events Settings shows.
const WAITING_SHOWN: usize = 100;

#[tauri::command]
pub async fn telemetry_pending() -> Waiting {
    blocking(|| {
        feature("telemetry.preview");
        let queue = store::load_queue(&app::host());
        Waiting {
            total: queue.len(),
            events: queue.into_iter().take(WAITING_SHOWN).collect(),
        }
    })
    .await
}

/// Ask the server to delete everything it holds from this install, then
/// start over with a new ID (or none, with statistics off).
#[tauri::command]
pub async fn forget_telemetry() -> Result<TelemetryView, UiError> {
    blocking(|| {
        let host = app::host();
        if let Some(id) = store::install_id(&host) {
            let body = json!({ "install": id }).to_string();
            let delivery = send::Http::new(VERSION).post(&format!("{}/v1/delete", url()), &body);
            if delivery != Delivery::Accepted {
                return Err(UiError::new(
                    "telemetryUnreachable",
                    "the statistics server could not be reached",
                ));
            }
        }
        {
            let _guard = LOCK.lock();
            store::clear(&host, false);
        }
        if standing(&host).sending() {
            let made = {
                let _guard = LOCK.lock();
                store::ensure_install_id(&host)
                    .map(|(_, made)| made)
                    .unwrap_or(false)
            };
            if made {
                record(&host, "install.created", Map::new());
            }
        }
        Ok(view(&host))
    })
    .await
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
