use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{Error, Result};
use crate::host::Host;
use crate::provider::ProviderId;

/// Non-secret metadata only. Credentials never go in here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountMeta {
    pub name: String,
    pub provider: ProviderId,
    pub label: Option<String>,
    pub parked_at: Option<u64>,
    /// Who the parked login belongs to (see `provider::Details`). Absent in
    /// state written by 0.1.0 until the account is next parked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    pub accounts: Vec<AccountMeta>,
    /// provider id -> name of the account currently holding the live credential.
    pub active: BTreeMap<String, String>,
    /// Accounts of tools this version does not know yet, as they were read:
    /// written back untouched on save, so an older build neither fails to load
    /// nor drops the accounts a newer build added for a newer tool.
    pub(crate) unknown_accounts: Vec<String>,
}

#[derive(Deserialize)]
struct RawState {
    #[serde(default)]
    accounts: Vec<serde_json::Value>,
    #[serde(default)]
    active: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct WireState<'a> {
    accounts: Vec<serde_json::Value>,
    active: &'a BTreeMap<String, String>,
}

fn is_unknown_provider(entry: &serde_json::Value) -> bool {
    let Some(name) = entry.get("provider").and_then(serde_json::Value::as_str) else {
        return false;
    };
    serde_json::from_value::<ProviderId>(serde_json::Value::String(name.to_owned())).is_err()
}

impl<'de> Deserialize<'de> for State {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = RawState::deserialize(deserializer)?;
        let mut accounts = Vec::with_capacity(raw.accounts.len());
        let mut unknown_accounts = Vec::new();
        for entry in raw.accounts {
            if is_unknown_provider(&entry) {
                let text = serde_json::to_string(&entry).map_err(serde::de::Error::custom)?;
                unknown_accounts.push(text);
            } else {
                let meta: AccountMeta =
                    serde_json::from_value(entry).map_err(serde::de::Error::custom)?;
                accounts.push(meta);
            }
        }
        Ok(State {
            accounts,
            active: raw.active,
            unknown_accounts,
        })
    }
}

impl Serialize for State {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut accounts = Vec::with_capacity(self.accounts.len() + self.unknown_accounts.len());
        for meta in &self.accounts {
            let value = serde_json::to_value(meta).map_err(serde::ser::Error::custom)?;
            accounts.push(value);
        }
        for raw in &self.unknown_accounts {
            let value: serde_json::Value =
                serde_json::from_str(raw).map_err(serde::ser::Error::custom)?;
            accounts.push(value);
        }
        WireState {
            accounts,
            active: &self.active,
        }
        .serialize(serializer)
    }
}

pub fn state_path(host: &dyn Host) -> PathBuf {
    host.home().join(".pitstop").join("state.json")
}

impl State {
    pub fn load(host: &dyn Host) -> Result<State> {
        match host.read(&state_path(host))? {
            None => Ok(State::default()),
            Some(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| Error::InvalidData(format!("state.json: {e}"))),
        }
    }

    pub fn save(&self, host: &dyn Host) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| Error::InvalidData(format!("state.json: {e}")))?;
        host.write_atomic(&state_path(host), &bytes)
    }

    pub fn active_name(&self, provider: ProviderId) -> Option<&String> {
        self.active.get(provider.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeHost;

    #[test]
    fn load_missing_state_is_empty() {
        let host = FakeHost::new();
        let state = State::load(&host).unwrap();
        assert!(state.accounts.is_empty());
        assert!(state.active.is_empty());
    }

    #[test]
    fn save_then_load_roundtrips() {
        let host = FakeHost::new();
        let mut state = State::default();
        state.accounts.push(AccountMeta {
            name: "work".into(),
            provider: ProviderId::ClaudeCode,
            label: Some("user@example.com".into()),
            parked_at: Some(1_760_000_000),
            identity: Some("acc-1:org-1".into()),
            plan: Some("Max 20x".into()),
        });
        state.active.insert("claude-code".into(), "work".into());
        state.save(&host).unwrap();
        assert_eq!(State::load(&host).unwrap(), state);
    }

    #[test]
    fn state_written_by_0_1_0_still_loads() {
        let host = FakeHost::new();
        host.put_file(
            state_path(&host),
            r#"{"accounts":[{"name":"work","provider":"claude-code","label":"a@x.com","parked_at":1760000000}],"active":{"claude-code":"work"}}"#,
        );
        let state = State::load(&host).unwrap();
        assert_eq!(state.accounts[0].identity, None);
        assert_eq!(state.accounts[0].plan, None);
        assert_eq!(state.active_name(ProviderId::ClaudeCode).unwrap(), "work");
    }

    #[test]
    fn unknown_provider_accounts_are_ignored_on_load_and_kept_on_save() {
        let host = FakeHost::new();
        host.put_file(
            state_path(&host),
            r#"{
  "accounts": [
    {"name": "work", "provider": "claude-code", "label": "a@x.com", "parked_at": 1760000000},
    {"name": "beta", "provider": "future-tool", "label": "b@x.com", "parked_at": 1760000001, "extra": 42}
  ],
  "active": {
    "claude-code": "work",
    "future-tool": "beta"
  }
}"#,
        );
        let mut state = State::load(&host).unwrap();
        assert_eq!(state.accounts.len(), 1);
        assert_eq!(state.accounts[0].name, "work");
        assert_eq!(state.active_name(ProviderId::ClaudeCode).unwrap(), "work");

        state.accounts.push(AccountMeta {
            name: "personal".into(),
            provider: ProviderId::Codex,
            label: Some("c@x.com".into()),
            parked_at: Some(1_760_000_002),
            identity: None,
            plan: None,
        });
        state.save(&host).unwrap();

        let saved: serde_json::Value =
            serde_json::from_slice(&host.read(&state_path(&host)).unwrap().unwrap()).unwrap();
        let accounts = saved["accounts"].as_array().unwrap();
        assert_eq!(accounts.len(), 3);
        let kept = accounts
            .iter()
            .find(|a| a["provider"] == "future-tool")
            .expect("unknown provider entry preserved");
        assert_eq!(kept["name"], "beta");
        assert_eq!(kept["extra"], 42);
        assert_eq!(saved["active"]["future-tool"], "beta");
    }

    #[test]
    fn malformed_known_account_still_fails_to_load() {
        let host = FakeHost::new();
        host.put_file(
            state_path(&host),
            r#"{"accounts":[{"provider":"claude-code"}],"active":{}}"#,
        );
        assert!(State::load(&host).is_err());

        host.put_file(
            state_path(&host),
            r#"{"accounts":[{"name":"x","provider":123}],"active":{}}"#,
        );
        assert!(State::load(&host).is_err());
    }
}
