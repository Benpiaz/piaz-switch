//! What statistics keep on this computer, in `~/.pitstop/telemetry/`:
//! - `install-id`: the random ID, made with the first event. Only its
//!   hash is ever sent with events (see [`install_key`]);
//! - `queue.json`: events waiting to be sent, which Settings can show;
//! - `state.json`: what the quota tracker and the schedule remember;
//! - `off`: kept while statistics are turned off, beside the setting in
//!   `app.json`, so neither an older version nor a broken file turns them on;
//! - `sent`: kept once something from the current ID may have reached the
//!   server, so Settings offers to delete it.
//!
//! Nothing here is read from a login, the machine or an account. The ID is
//! made the first time an event is queued, never while statistics are off.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::quota::QuotaState;
use crate::Host;

/// The most events kept waiting; older ones go first.
pub const QUEUE_MAX: usize = 2000;
/// Events waiting longer than this are dropped unsent.
pub const QUEUE_DAYS: i64 = 14;

pub fn dir(host: &dyn Host) -> PathBuf {
    host.home().join(".pitstop").join("telemetry")
}

fn id_path(host: &dyn Host) -> PathBuf {
    dir(host).join("install-id")
}

/// Kept while statistics are turned off, beside the setting in `app.json`:
/// an older version rewriting `app.json` without the setting, or the file
/// breaking, never turns them back on.
fn off_path(host: &dyn Host) -> PathBuf {
    dir(host).join("off")
}

/// Kept once the server took a batch from this ID: there is something to
/// delete there.
fn sent_path(host: &dyn Host) -> PathBuf {
    dir(host).join("sent")
}

/// Whether statistics were turned off on this computer; a mark that can't
/// be read counts as off.
pub fn turned_off(host: &dyn Host) -> bool {
    !matches!(host.read(&off_path(host)), Ok(None))
}

pub fn set_turned_off(host: &dyn Host, off: bool) -> crate::error::Result<()> {
    if off {
        host.write_atomic(&off_path(host), b"off\n")
    } else {
        host.remove_file(&off_path(host))
    }
}

/// Whether a batch from the current ID was ever sent (it may have been
/// stored even when the answer got lost).
pub fn ever_sent(host: &dyn Host) -> bool {
    host.read(&sent_path(host)).ok().flatten().is_some()
}

pub fn mark_sent(host: &dyn Host) {
    if !ever_sent(host) {
        let _ = host.write_atomic(&sent_path(host), b"sent\n");
    }
}

/// A new ID has sent nothing yet.
pub fn forget_sent(host: &dyn Host) {
    let _ = host.remove_file(&sent_path(host));
}

fn queue_path(host: &dyn Host) -> PathBuf {
    dir(host).join("queue.json")
}

fn state_path(host: &dyn Host) -> PathBuf {
    dir(host).join("state.json")
}

/// A random version 4 UUID, from the operating system's random source;
/// none if that source fails (statistics then make nothing, and stop
/// nothing else).
pub fn new_uuid() -> Option<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).ok()?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

fn fresh_id(host: &dyn Host) -> crate::error::Result<String> {
    new_uuid().ok_or_else(|| crate::error::Error::Io {
        path: id_path(host),
        source: std::io::Error::other("no random source"),
    })
}

/// What events carry instead of the ID: its salted hash. The ID itself only
/// leaves this computer to ask the server to delete what it holds.
pub fn install_key(id: &str) -> String {
    let digest = Sha256::digest(format!("piaz-switch-telemetry-v1:{id}").as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// The ID, if one was made.
pub fn install_id(host: &dyn Host) -> Option<String> {
    let bytes = host.read(&id_path(host)).ok().flatten()?;
    let id = String::from_utf8(bytes).ok()?.trim().to_owned();
    super::contract::format_fits("uuid", &id).then_some(id)
}

/// The ID, made now if there is none (or the file holds something else).
/// The bool says it was just made.
pub fn ensure_install_id(host: &dyn Host) -> crate::error::Result<(String, bool)> {
    if let Some(id) = install_id(host) {
        return Ok((id, false));
    }
    let id = fresh_id(host)?;
    host.write_atomic(&id_path(host), format!("{id}\n").as_bytes())?;
    Ok((id, true))
}

/// A new ID in place of the old one: nothing sent later ties the two.
pub fn replace_install_id(host: &dyn Host) -> crate::error::Result<String> {
    let id = fresh_id(host)?;
    host.write_atomic(&id_path(host), format!("{id}\n").as_bytes())?;
    Ok(id)
}

/// What the schedule and the tracker remember.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct State {
    pub quota: QuotaState,
    /// The version that last ran with statistics on, for `app.updated`.
    pub last_version: Option<String>,
    pub heartbeat_at: Option<i64>,
    /// `provider|kind` → when a read failure was last sent.
    pub failures_sent: std::collections::BTreeMap<String, i64>,
    pub last_sent_at: Option<i64>,
    /// Why the last try to send failed, as a short code.
    pub last_error: Option<String>,
    /// Sends that failed in a row, and when to try again.
    pub failures: u32,
    pub retry_at: Option<i64>,
    /// Nothing is sent before this: a while after the ID was made, so
    /// someone who reads the privacy page first can turn it off in time.
    pub first_send_at: Option<i64>,
}

pub fn load_state(host: &dyn Host) -> State {
    host.read(&state_path(host))
        .ok()
        .flatten()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_state(host: &dyn Host, state: &State) -> crate::error::Result<()> {
    host.write_atomic(
        &state_path(host),
        &serde_json::to_vec(state).unwrap_or_default(),
    )
}

pub fn load_queue(host: &dyn Host) -> Vec<Value> {
    host.read(&queue_path(host))
        .ok()
        .flatten()
        .and_then(|b| serde_json::from_slice::<Vec<Value>>(&b).ok())
        .unwrap_or_default()
}

pub fn save_queue(host: &dyn Host, queue: &[Value]) -> crate::error::Result<()> {
    if queue.is_empty() {
        return host.remove_file(&queue_path(host));
    }
    host.write_atomic(
        &queue_path(host),
        &serde_json::to_vec(queue).unwrap_or_default(),
    )
}

/// Keep at most [`QUEUE_MAX`] events, none older than [`QUEUE_DAYS`].
pub fn trim_queue(queue: &mut Vec<Value>, now: i64) {
    let oldest = now - QUEUE_DAYS * 86_400;
    queue.retain(|e| {
        e["ts"]
            .as_str()
            .and_then(crate::usage::parse_rfc3339)
            .is_none_or(|at| at >= oldest)
    });
    if queue.len() > QUEUE_MAX {
        let extra = queue.len() - QUEUE_MAX;
        queue.drain(..extra);
    }
}

/// Everything statistics keep, gone: when they are turned off nothing
/// waits to be sent, and the ID (with the mark that it sent something)
/// goes too unless `keep_id`.
pub fn clear(host: &dyn Host, keep_id: bool) {
    let _ = host.remove_file(&queue_path(host));
    let _ = host.remove_file(&state_path(host));
    if !keep_id {
        let _ = host.remove_file(&id_path(host));
        let _ = host.remove_file(&sent_path(host));
    }
}

/// The ID file, gone: after a failed first record, so the next one makes it
/// again with its `install.created`.
pub fn forget_id(host: &dyn Host) {
    let _ = host.remove_file(&id_path(host));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeHost;
    use serde_json::json;

    #[test]
    fn a_new_id_is_a_random_v4_uuid() {
        let a = new_uuid().unwrap();
        let b = new_uuid().unwrap();
        assert_ne!(a, b);
        assert!(crate::telemetry::contract::format_fits("uuid", &a), "{a}");
    }

    #[test]
    fn the_key_is_a_salted_hash_of_the_id_and_never_the_id() {
        let id = "0b9d8c3e-5a7f-4c21-8e43-1d2f3a4b5c6d";
        let key = install_key(id);
        assert_eq!(key.len(), 64);
        assert!(!key.contains("0b9d8c3e"));
        assert_eq!(key, install_key(id));
        assert!(crate::telemetry::contract::format_fits("installKey", &key));
        // The same pair is pinned in site/worker/telemetry.test.mjs.
        assert_eq!(
            key,
            "05079680d12e8707073f25e43504c3ff89c5557dffc394ab0f684941f6d71327"
        );
    }

    #[test]
    fn the_id_is_made_once_and_kept() {
        let host = FakeHost::new();
        assert_eq!(install_id(&host), None);
        let (id, made) = ensure_install_id(&host).unwrap();
        assert!(made);
        let (again, made) = ensure_install_id(&host).unwrap();
        assert!(!made);
        assert_eq!(id, again);
        let other = replace_install_id(&host).unwrap();
        assert_ne!(other, id);
        assert_eq!(install_id(&host), Some(other));
    }

    #[test]
    fn the_off_mark_is_kept_until_turned_on_and_an_unreadable_one_is_off() {
        let host = FakeHost::new();
        assert!(!turned_off(&host));
        set_turned_off(&host, true).unwrap();
        assert!(turned_off(&host));
        clear(&host, false);
        assert!(
            turned_off(&host),
            "deleting the data doesn't turn statistics on"
        );
        set_turned_off(&host, false).unwrap();
        assert!(!turned_off(&host));
    }

    #[test]
    fn a_file_holding_something_else_is_no_id() {
        let host = FakeHost::new();
        host.put_file(id_path(&host), "ben@x.com");
        assert_eq!(install_id(&host), None);
    }

    #[test]
    fn the_queue_drops_old_events_and_keeps_the_newest() {
        let now = 1_800_000_000;
        let old = json!({"ts": "2020-01-01T00:00:00Z"});
        let new = json!({"ts": "2027-01-15T08:00:00Z"});
        let mut queue = vec![old, new.clone()];
        trim_queue(&mut queue, now);
        assert_eq!(queue, vec![new.clone()]);
        let mut many = vec![new; QUEUE_MAX + 5];
        trim_queue(&mut many, now);
        assert_eq!(many.len(), QUEUE_MAX);
    }

    #[test]
    fn state_and_queue_survive_a_save_and_clear_removes_them() {
        let host = FakeHost::new();
        let mut state = State {
            last_version: Some("0.7.0".into()),
            ..State::default()
        };
        state.quota.slot("claude-code", "work");
        save_state(&host, &state).unwrap();
        assert_eq!(load_state(&host), state);
        save_queue(&host, &[json!({"id": "x"})]).unwrap();
        assert_eq!(load_queue(&host).len(), 1);
        ensure_install_id(&host).unwrap();
        clear(&host, true);
        assert_eq!(load_state(&host), State::default());
        assert!(load_queue(&host).is_empty());
        assert!(install_id(&host).is_some());
        clear(&host, false);
        assert!(install_id(&host).is_none());
    }
}
