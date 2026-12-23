//! The usage the app last showed, kept in `~/.pitstop/usage.json` for the
//! programs that run apart from it, such as Claude Code's status line, which
//! must answer at once and may not ask the services itself, and for the app's
//! own next start.
//!
//! Only names, plans, which account is in use, the limits and how reading
//! them went go in: never a token or an email.

use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize};

use crate::error::Result;
use crate::Host;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Cache {
    /// When the newest of the usage shown was read, epoch seconds; none before
    /// the first read. [`AccountCache::read_at`] says it of each account.
    pub read_at: Option<i64>,
    pub tools: Vec<ToolCache>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ToolCache {
    /// The tool, as `claude-code`.
    pub provider: String,
    pub accounts: Vec<AccountCache>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AccountCache {
    pub name: String,
    pub in_use: bool,
    pub plan: Option<String>,
    /// How its last read went: one of the constants in [`status`].
    pub status: String,
    /// Its limits, when `status` is [`status::OK`].
    pub windows: Vec<WindowCache>,
    /// When these limits were read, epoch seconds: accounts are read each at
    /// its own time, and one turned away keeps the numbers it had. None in a
    /// file written before 0.9.0, where [`Cache::read_at`] stands for all.
    pub read_at: Option<i64>,
    /// None for an account on its ordinary pace, and where this isn't what it
    /// should be: the rest of the file holds all the same.
    #[serde(deserialize_with = "or_none")]
    pub turned_away: Option<TurnedAway>,
}

/// Where an account stands that a service turned away for coming too often,
/// until it is back on its ordinary pace: what the app has to know of it to go
/// on after a restart as if it had never stopped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TurnedAway {
    /// When it was last asked about, epoch seconds; none when its turn has
    /// come since, and nobody could be asked.
    pub asked_at: Option<i64>,
    /// Whether that was turned away; if not, it has been let in again since.
    pub refused: bool,
    /// When the service then said to come back, epoch seconds, if it did.
    pub until: Option<i64>,
    /// How many times over its wait is doubled.
    pub strain: u32,
    /// Good answers in a row since, towards doubling it one time less.
    pub good: u32,
    /// Something is known of it since without asking anybody, such as its
    /// login having lapsed.
    pub looked: bool,
}

/// A value that isn't what it should be is none.
fn or_none<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WindowCache {
    /// `5h`, `week`, `week Opus`…
    pub label: String,
    pub percent: f64,
    pub resets_at: Option<i64>,
    pub length_secs: Option<i64>,
    /// Nothing used and no period running yet.
    pub idle: bool,
}

impl WindowCache {
    /// The share of the limit used as it stands at `now`: one past its reset
    /// has started afresh.
    pub fn used_at(&self, now: i64) -> f64 {
        if self.resets_at.is_some_and(|at| at <= now) {
            0.0
        } else {
            self.percent
        }
    }
}

/// How an account's last read went.
pub mod status {
    pub const OK: &str = "ok";
    /// Its access token lapsed.
    pub const EXPIRED: &str = "expired";
    /// The service refused its login: it has to sign in again.
    pub const REFUSED: &str = "refused";
    /// The read failed (offline, turned away).
    pub const FAILED: &str = "failed";
    /// Not read yet.
    pub const UNREAD: &str = "unread";
}

impl Cache {
    /// The tool's accounts, `claude-code` and so on.
    pub fn tool(&self, provider: &str) -> Option<&ToolCache> {
        self.tools.iter().find(|t| t.provider == provider)
    }
}

pub fn path(host: &dyn Host) -> PathBuf {
    host.home().join(".pitstop").join("usage.json")
}

/// The cache as last written; none when there is none or it can't be read.
pub fn load(host: &dyn Host) -> Option<Cache> {
    let bytes = host.read(&path(host)).ok()??;
    serde_json::from_slice(&bytes).ok()
}

/// `cache` as the file holds it.
pub fn to_bytes(cache: &Cache) -> Vec<u8> {
    serde_json::to_vec(cache).unwrap_or_default()
}

pub fn save(host: &dyn Host, cache: &Cache) -> Result<()> {
    host.write_atomic(&path(host), &to_bytes(cache))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeHost;

    pub(crate) fn sample() -> Cache {
        Cache {
            read_at: Some(1_000),
            tools: vec![ToolCache {
                provider: "claude-code".into(),
                accounts: vec![AccountCache {
                    name: "ben1".into(),
                    in_use: true,
                    plan: Some("Max 20x".into()),
                    status: status::OK.into(),
                    windows: vec![WindowCache {
                        label: "5h".into(),
                        percent: 42.0,
                        resets_at: Some(5_000),
                        length_secs: Some(18_000),
                        idle: false,
                    }],
                    read_at: Some(900),
                    turned_away: Some(TurnedAway {
                        asked_at: Some(1_000),
                        refused: true,
                        until: Some(1_120),
                        strain: 2,
                        good: 0,
                        looked: false,
                    }),
                }],
            }],
        }
    }

    /// `usage.json` as 0.8.0 left it, before accounts had times of their own.
    #[test]
    fn a_cache_from_before_accounts_had_their_own_times_still_loads() {
        let host = FakeHost::new();
        host.put_file(
            path(&host),
            br#"{"readAt":1000,"tools":[{"provider":"claude-code","accounts":[
                {"name":"ben1","inUse":true,"plan":"Max 20x","status":"ok","windows":[
                    {"label":"5h","percent":42.0,"resetsAt":5000,"lengthSecs":18000,"idle":false}]}]}]}"#
                .to_vec(),
        );
        let mut expected = sample();
        expected.tools[0].accounts[0].read_at = None;
        expected.tools[0].accounts[0].turned_away = None;
        assert_eq!(load(&host), Some(expected));
    }

    /// An app or command line from before 0.9.0 goes on reading the file.
    #[test]
    fn a_version_before_0_9_0_finds_all_it_knows_in_the_file() {
        #[derive(Default, Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct Old {
            read_at: Option<i64>,
            tools: Vec<OldTool>,
        }
        #[derive(Default, Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct OldTool {
            provider: String,
            accounts: Vec<OldAccount>,
        }
        #[derive(Default, Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct OldAccount {
            name: String,
            in_use: bool,
            plan: Option<String>,
            status: String,
            windows: Vec<WindowCache>,
        }
        let old: Old = serde_json::from_slice(&to_bytes(&sample())).unwrap();
        assert_eq!((old.read_at, old.tools.len()), (Some(1_000), 1));
        assert_eq!(old.tools[0].provider, "claude-code");
        let ben1 = &old.tools[0].accounts[0];
        let expected = sample().tools.remove(0).accounts.remove(0);
        assert_eq!((&ben1.name, ben1.in_use), (&expected.name, true));
        assert_eq!(ben1.plan, expected.plan);
        assert_eq!(ben1.status, expected.status);
        assert_eq!(ben1.windows, expected.windows);
    }

    #[test]
    fn what_makes_no_sense_of_being_turned_away_costs_nothing_else_of_the_file() {
        let host = FakeHost::new();
        let load_with = |turned_away: &str| {
            let json = format!(
                r#"{{"readAt":1000,"tools":[{{"provider":"codex","accounts":[
                    {{"name":"ben1","status":"ok","readAt":900,"turnedAway":{turned_away}}},
                    {{"name":"ben2","status":"ok","readAt":800}}]}}]}}"#
            );
            host.put_file(path(&host), json.into_bytes());
            let accounts = load(&host)
                .expect("the file loads")
                .tools
                .remove(0)
                .accounts;
            let read: Vec<_> = accounts.iter().map(|a| (&*a.name, a.read_at)).collect();
            assert_eq!(read, [("ben1", Some(900)), ("ben2", Some(800))]);
            assert_eq!(accounts[1].turned_away, None);
            accounts[0].turned_away
        };
        for odd in [
            "null",
            "true",
            "1120",
            r#""soon""#,
            "[1,2]",
            r#"{"strain":-1}"#,
            r#"{"strain":5000000000}"#,
            r#"{"strain":2,"askedAt":"noon"}"#,
            r#"{"refused":1}"#,
        ] {
            assert_eq!(load_with(odd), None, "{odd}");
        }
        // Part of it, or more than this version knows, is taken as it is.
        let expected = TurnedAway {
            strain: 2,
            ..TurnedAway::default()
        };
        assert_eq!(load_with(r#"{"strain":2,"mood":"grim"}"#), Some(expected));
    }

    #[test]
    fn the_cache_comes_back_as_it_was_saved() {
        let host = FakeHost::new();
        assert_eq!(load(&host), None);
        save(&host, &sample()).unwrap();
        assert_eq!(load(&host), Some(sample()));
        assert_eq!(
            load(&host).unwrap().tool("claude-code").unwrap().accounts[0].name,
            "ben1"
        );
    }

    #[test]
    fn a_damaged_cache_reads_as_none_and_a_partial_one_gets_defaults() {
        let host = FakeHost::new();
        host.put_file(path(&host), b"{not json".to_vec());
        assert_eq!(load(&host), None);
        host.put_file(path(&host), br#"{"tools":[{"provider":"codex"}]}"#.to_vec());
        let cache = load(&host).unwrap();
        assert_eq!(cache.read_at, None);
        assert!(cache.tool("codex").unwrap().accounts.is_empty());
    }
}
