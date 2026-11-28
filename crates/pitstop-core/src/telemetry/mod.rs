//! Anonymous usage statistics: off until the person says yes in the app,
//! never tied to an account, and only what `telemetry/schema.json` lists.
//!
//! The app makes events ([`make`]), keeps them in a queue on this computer
//! ([`enqueue`]) that Settings can show, and sends them in batches
//! ([`take_batch`], then [`settle`] with what came of it). See
//! `telemetry/README.md`.

pub mod contract;
pub mod events;
pub mod policy;
pub mod quota;
pub mod send;
pub mod store;

#[cfg(test)]
mod audit;

use serde_json::{json, Map, Value};

use crate::Host;
use contract::{contract, Refused};
use send::Delivery;

/// Where statistics go. `PIAZ_SWITCH_TELEMETRY_URL` points a build at
/// another server, to test one.
pub const URL: &str = "https://openvibecode.dev/api/telemetry";
pub const ENV_URL: &str = "PIAZ_SWITCH_TELEMETRY_URL";

/// The most events in one batch.
pub const BATCH_MAX: usize = 100;

/// The fields every event has, filled by the app; nobody making an event
/// sets them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    /// The app's version.
    pub app: String,
    /// `release`, or `dev` for a build made to work on the app.
    pub channel: &'static str,
    pub os: &'static str,
    /// `10` or `11` on Windows, the major version on macOS.
    pub os_major: Option<String>,
    pub arch: &'static str,
    /// The language the app shows: `vi` or `en`.
    pub lang: &'static str,
}

impl Envelope {
    pub fn here(app: &str, dev: bool, lang: &'static str, os_major: Option<String>) -> Self {
        Envelope {
            app: app.to_owned(),
            channel: if dev { "dev" } else { "release" },
            os: if cfg!(windows) {
                "windows"
            } else if cfg!(target_os = "macos") {
                "macos"
            } else {
                "linux"
            },
            os_major: os_major.filter(|m| contract::format_fits("osMajor", m)),
            arch: match std::env::consts::ARCH {
                "x86_64" => "x64",
                "aarch64" => "arm64",
                _ => "other",
            },
            lang,
        }
    }
}

/// `YYYY-MM-DD` of a day counted from 1970-01-01.
fn civil(days: i64) -> (i64, u32, u32) {
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// The hour `now` falls in, UTC: events never say the minute.
pub fn hour(now: i64) -> String {
    let (y, m, d) = civil(now.div_euclid(86_400));
    let h = now.rem_euclid(86_400) / 3600;
    format!("{y:04}-{m:02}-{d:02}T{h:02}:00:00Z")
}

/// An event as it will be sent: the envelope, a new random ID, the hour,
/// and the fields the contract allows of `props`.
pub fn make(
    envelope: &Envelope,
    name: &str,
    props: &Map<String, Value>,
    now: i64,
) -> Result<Value, Refused> {
    let fields = contract().shape(name, props)?;
    let id = store::new_uuid().ok_or_else(|| Refused::Field("id".into()))?;
    let mut event = Map::new();
    event.insert("id".into(), json!(id));
    event.insert("event".into(), json!(name));
    event.insert("ts".into(), json!(hour(now)));
    event.insert("app".into(), json!(envelope.app));
    event.insert("channel".into(), json!(envelope.channel));
    event.insert("os".into(), json!(envelope.os));
    event.insert(
        "osMajor".into(),
        envelope.os_major.as_ref().map_or(Value::Null, |m| json!(m)),
    );
    event.insert("arch".into(), json!(envelope.arch));
    event.insert("lang".into(), json!(envelope.lang));
    event.extend(fields);
    contract().check(&event)?;
    Ok(Value::Object(event))
}

/// Queue events, only while statistics are on. The caller holds its lock
/// and reads `standing` under it, so a no that came just before is seen.
/// Returns how many were queued.
pub fn record(
    host: &dyn Host,
    standing: &policy::Standing,
    envelope: &Envelope,
    events: &[(&str, Map<String, Value>)],
    now: i64,
) -> usize {
    if !standing.sending() {
        return 0;
    }
    let made: Vec<Value> = events
        .iter()
        .filter_map(|(name, props)| make(envelope, name, props, now).ok())
        .collect();
    let count = made.len();
    match enqueue(host, made, now) {
        Ok(()) => count,
        Err(_) => 0,
    }
}

/// Statistics turned off: nothing waits to be sent and the tracker
/// forgets; the ID stays, so saying yes again is not a new install.
pub fn turn_off(host: &dyn Host) {
    store::clear(host, true);
}

/// Add events to the queue.
pub fn enqueue(host: &dyn Host, events: Vec<Value>, now: i64) -> crate::error::Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    let mut queue = store::load_queue(host);
    queue.extend(events);
    store::trim_queue(&mut queue, now);
    store::save_queue(host, &queue)
}

/// A batch ready to send: its body and the IDs of its events.
#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub body: String,
    pub ids: Vec<String>,
}

/// The oldest waiting events as a batch, unless nothing waits, the last
/// failure's wait is not over, or there is no ID.
pub fn take_batch(host: &dyn Host, now: i64) -> Option<Batch> {
    let state = store::load_state(host);
    if state.retry_at.is_some_and(|at| at > now) {
        return None;
    }
    let mut queue = store::load_queue(host);
    store::trim_queue(&mut queue, now);
    // Anything the contract no longer allows (an older app's queue) waits no more.
    queue.retain(|e| e.as_object().is_some_and(|e| contract().check(e).is_ok()));
    if queue.is_empty() {
        return None;
    }
    let id = store::install_id(host)?;
    let events: Vec<Value> = queue.into_iter().take(BATCH_MAX).collect();
    let ids = events
        .iter()
        .filter_map(|e| e["id"].as_str().map(str::to_owned))
        .collect();
    let body = json!({
        "schema": contract().version(),
        "install": store::install_key(&id),
        "events": events,
    })
    .to_string();
    Some(Batch { body, ids })
}

/// Apply what became of a batch: sent or refused events leave the queue; a
/// failure waits longer each time; a deleted install gets a new ID and
/// sends nothing it had waiting. `random` is in `[0, 1)`.
pub fn settle(host: &dyn Host, batch: &Batch, delivery: &Delivery, now: i64, random: f64) {
    let mut state = store::load_state(host);
    match delivery {
        Delivery::Accepted | Delivery::Rejected(_) => {
            let mut queue = store::load_queue(host);
            queue.retain(|e| {
                !e["id"]
                    .as_str()
                    .is_some_and(|id| batch.ids.iter().any(|b| b == id))
            });
            let _ = store::save_queue(host, &queue);
            state.failures = 0;
            state.retry_at = None;
            match delivery {
                Delivery::Accepted => {
                    state.last_sent_at = Some(now);
                    state.last_error = None;
                }
                Delivery::Rejected(status) => state.last_error = Some(format!("rejected{status}")),
                _ => {}
            }
        }
        Delivery::Forgotten => {
            store::clear(host, true);
            let _ = store::replace_install_id(host);
            state = store::State::default();
        }
        Delivery::Failed(code) => {
            state.failures = state.failures.saturating_add(1);
            state.retry_at = Some(now + send::backoff(state.failures, random));
            state.last_error = Some(code.clone());
        }
    }
    let _ = store::save_state(host, &state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeHost;

    fn envelope() -> Envelope {
        Envelope::here("0.7.0", false, "vi", Some("11".into()))
    }

    #[test]
    fn hours_are_utc_and_never_say_the_minute() {
        assert_eq!(hour(0), "1970-01-01T00:00:00Z");
        assert_eq!(hour(1_800_000_000), "2027-01-15T08:00:00Z");
        assert_eq!(hour(1_800_000_000 + 59 * 60), "2027-01-15T08:00:00Z");
        assert_eq!(hour(951_782_400 + 3600 * 5), "2000-02-29T05:00:00Z");
    }

    #[test]
    fn a_made_event_has_the_envelope_and_only_allowed_fields() {
        let mut props = Map::new();
        props.insert("feature".into(), json!("usage.open"));
        props.insert("path".into(), json!("C:\\Users\\ben"));
        let event = make(&envelope(), "feature.used", &props, 1_800_000_000).unwrap();
        assert_eq!(event["event"], "feature.used");
        assert_eq!(event["ts"], "2027-01-15T08:00:00Z");
        assert_eq!(event["app"], "0.7.0");
        assert_eq!(event["lang"], "vi");
        assert_eq!(event["feature"], "usage.open");
        assert!(event.get("path").is_none());
        assert!(contract::format_fits("uuid", event["id"].as_str().unwrap()));
    }

    fn feature_event() -> Vec<(&'static str, Map<String, Value>)> {
        let mut props = Map::new();
        props.insert("feature".into(), json!("usage.open"));
        vec![("feature.used", props)]
    }

    #[test]
    fn nothing_is_queued_before_a_yes_nor_while_locked() {
        use policy::{Choice, Lock, Standing};
        let host = FakeHost::new();
        for standing in [
            Standing {
                choice: Choice::Ask,
                lock: None,
            },
            Standing {
                choice: Choice::Off,
                lock: None,
            },
            Standing {
                choice: Choice::On,
                lock: Some(Lock::Env),
            },
            Standing {
                choice: Choice::On,
                lock: Some(Lock::Policy),
            },
            Standing {
                choice: Choice::On,
                lock: Some(Lock::Build),
            },
        ] {
            assert_eq!(
                record(
                    &host,
                    &standing,
                    &envelope(),
                    &feature_event(),
                    1_800_000_000
                ),
                0
            );
            assert!(store::load_queue(&host).is_empty(), "{standing:?}");
        }
        assert!(
            store::install_id(&host).is_none(),
            "no ID is made without a yes"
        );
        let yes = Standing {
            choice: Choice::On,
            lock: None,
        };
        assert_eq!(
            record(&host, &yes, &envelope(), &feature_event(), 1_800_000_000),
            1
        );
        assert_eq!(store::load_queue(&host).len(), 1);
    }

    #[test]
    fn turning_off_drops_the_queue_and_the_tracker_and_keeps_the_id() {
        let host = FakeHost::new();
        let (id, _) = store::ensure_install_id(&host).unwrap();
        queued(&host, 3);
        let mut state = store::State::default();
        state.quota.slot("claude-code", "work");
        store::save_state(&host, &state).unwrap();
        turn_off(&host);
        assert!(store::load_queue(&host).is_empty());
        assert_eq!(store::load_state(&host), store::State::default());
        assert_eq!(store::install_id(&host), Some(id));
    }

    #[test]
    fn an_unknown_event_is_refused() {
        assert!(make(&envelope(), "account.hacked", &Map::new(), 0).is_err());
    }

    fn queued(host: &FakeHost, n: usize) {
        let mut props = Map::new();
        props.insert("feature".into(), json!("usage.open"));
        let now = 1_800_000_000;
        let events = (0..n)
            .map(|_| make(&envelope(), "feature.used", &props, now).unwrap())
            .collect();
        enqueue(host, events, now).unwrap();
    }

    #[test]
    fn a_batch_carries_the_hashed_id_never_the_id() {
        let host = FakeHost::new();
        queued(&host, 3);
        assert!(
            take_batch(&host, 1_800_000_000).is_none(),
            "no ID, no batch"
        );
        let (id, _) = store::ensure_install_id(&host).unwrap();
        let batch = take_batch(&host, 1_800_000_000).unwrap();
        assert_eq!(batch.ids.len(), 3);
        assert!(!batch.body.contains(&id));
        assert!(batch.body.contains(&store::install_key(&id)));
        let body: Value = serde_json::from_str(&batch.body).unwrap();
        assert_eq!(body["schema"], contract().version());
    }

    #[test]
    fn a_batch_takes_at_most_the_batch_size() {
        let host = FakeHost::new();
        store::ensure_install_id(&host).unwrap();
        queued(&host, BATCH_MAX + 7);
        let batch = take_batch(&host, 1_800_000_000).unwrap();
        assert_eq!(batch.ids.len(), BATCH_MAX);
    }

    #[test]
    fn what_was_sent_leaves_the_queue_and_new_events_stay() {
        let host = FakeHost::new();
        store::ensure_install_id(&host).unwrap();
        queued(&host, 2);
        let batch = take_batch(&host, 1_800_000_000).unwrap();
        queued(&host, 1);
        settle(&host, &batch, &Delivery::Accepted, 1_800_000_100, 0.5);
        assert_eq!(store::load_queue(&host).len(), 1);
        assert_eq!(store::load_state(&host).last_sent_at, Some(1_800_000_100));
    }

    #[test]
    fn a_failure_keeps_the_batch_and_waits_before_the_next_try() {
        let host = FakeHost::new();
        store::ensure_install_id(&host).unwrap();
        queued(&host, 2);
        let now = 1_800_000_000;
        let batch = take_batch(&host, now).unwrap();
        settle(&host, &batch, &Delivery::Failed("network".into()), now, 0.5);
        assert_eq!(store::load_queue(&host).len(), 2);
        assert!(take_batch(&host, now + 10).is_none());
        assert!(take_batch(&host, now + 31).is_some());
        let state = store::load_state(&host);
        assert_eq!(state.failures, 1);
        assert_eq!(state.last_error.as_deref(), Some("network"));
    }

    #[test]
    fn a_refused_batch_is_dropped_not_retried() {
        let host = FakeHost::new();
        store::ensure_install_id(&host).unwrap();
        queued(&host, 2);
        let batch = take_batch(&host, 1_800_000_000).unwrap();
        settle(&host, &batch, &Delivery::Rejected(400), 1_800_000_000, 0.5);
        assert!(store::load_queue(&host).is_empty());
    }

    /// Against a real server: `cd site && npx wrangler dev`, then
    /// `PIAZ_SWITCH_TELEMETRY_URL=http://127.0.0.1:8787/api/telemetry cargo test -p pitstop-core -- --ignored sends_to_a_real_server`.
    #[test]
    #[ignore]
    fn sends_to_a_real_server() {
        let url = std::env::var(ENV_URL).expect("PIAZ_SWITCH_TELEMETRY_URL");
        let host = FakeHost::new();
        let (id, _) = store::ensure_install_id(&host).unwrap();
        let envelope = Envelope::here("0.7.0", true, "vi", None);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let mut props = Map::new();
        props.insert("feature".into(), json!("usage.open"));
        let event = make(&envelope, "feature.used", &props, now).unwrap();
        enqueue(&host, vec![event], now).unwrap();
        let http = send::Http::new("0.7.0");
        let batch = take_batch(&host, now).unwrap();
        let delivery = send::Transport::post(&http, &format!("{url}/v1/events"), &batch.body);
        assert_eq!(delivery, Delivery::Accepted);
        settle(&host, &batch, &delivery, now, 0.5);
        assert!(store::load_queue(&host).is_empty());
        let body = json!({ "install": id }).to_string();
        assert_eq!(
            send::Transport::post(&http, &format!("{url}/v1/delete"), &body),
            Delivery::Accepted
        );
        // Its old events are now refused: the app starts over with a new ID.
        let again = make(&envelope, "feature.used", &props, now).unwrap();
        let body = json!({"schema": contract().version(), "install": store::install_key(&id), "events": [again]}).to_string();
        assert_eq!(
            send::Transport::post(&http, &format!("{url}/v1/events"), &body),
            Delivery::Forgotten
        );
    }

    #[test]
    fn a_deleted_install_gets_a_new_id_and_drops_its_queue() {
        let host = FakeHost::new();
        let (id, _) = store::ensure_install_id(&host).unwrap();
        queued(&host, 2);
        let batch = take_batch(&host, 1_800_000_000).unwrap();
        settle(&host, &batch, &Delivery::Forgotten, 1_800_000_000, 0.5);
        assert!(store::load_queue(&host).is_empty());
        let new = store::install_id(&host).unwrap();
        assert_ne!(new, id);
    }
}
