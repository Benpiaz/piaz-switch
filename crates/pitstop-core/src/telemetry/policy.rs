//! Whether statistics may be sent. They are on unless the setting in
//! `app.json` says `false`, and three things turn them off over that, never
//! on: the build, the environment, and a policy file for the whole machine.
//! The window shows none of it.

use std::path::PathBuf;

use serde::Serialize;

/// What turned statistics off over the setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Lock {
    /// This build sends nothing: no address to send to, or a build made to
    /// work on the app.
    Build,
    /// `PIAZ_SWITCH_TELEMETRY=0`, `DO_NOT_TRACK=1`, or a CI machine.
    Env,
    /// The machine's policy file says `"telemetry": false`.
    Policy,
}

/// The setting in `app.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Choice {
    On,
    Off,
}

impl Choice {
    /// Unset is on: statistics are sent unless turned off.
    pub fn from_setting(setting: Option<bool>) -> Self {
        match setting {
            Some(false) => Choice::Off,
            None | Some(true) => Choice::On,
        }
    }
}

/// Where statistics stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Standing {
    pub choice: Choice,
    pub lock: Option<Lock>,
}

impl Standing {
    pub fn sending(&self) -> bool {
        self.lock.is_none() && self.choice == Choice::On
    }
}

/// An environment variable set to something other than empty, `0`,
/// `false`, `off` or `no`.
fn truthy(value: Option<String>) -> bool {
    value.is_some_and(|v| {
        let v = v.trim().to_ascii_lowercase();
        !matches!(v.as_str(), "" | "0" | "false" | "off" | "no")
    })
}

/// An environment variable set to `0`, `false`, `off` or `no`.
fn falsy(value: Option<String>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        )
    })
}

/// The variable that turns statistics off (`0`) on this machine, or back on
/// (`1`) on a CI machine. It never answers for the person.
pub const ENV_SWITCH: &str = "PIAZ_SWITCH_TELEMETRY";
/// Lets a build made to work on the app send, to a test server.
pub const ENV_DEV: &str = "PIAZ_SWITCH_TELEMETRY_DEV";
const CI_VARS: [&str; 6] = [
    "CI",
    "GITHUB_ACTIONS",
    "GITLAB_CI",
    "JENKINS_URL",
    "TF_BUILD",
    "BUILDKITE",
];

/// What turns statistics off, from the strongest: the build (`url` empty, or
/// a build made to work on the app without [`ENV_DEV`]), the environment,
/// then the policy file's bytes.
pub fn lock(
    env: &dyn Fn(&str) -> Option<String>,
    policy: Option<&[u8]>,
    url: &str,
    dev_build: bool,
) -> Option<Lock> {
    if url.trim().is_empty() || (dev_build && !truthy(env(ENV_DEV))) {
        return Some(Lock::Build);
    }
    if falsy(env(ENV_SWITCH)) || truthy(env("DO_NOT_TRACK")) {
        return Some(Lock::Env);
    }
    if CI_VARS.iter().any(|name| truthy(env(name))) && !truthy(env(ENV_SWITCH)) {
        return Some(Lock::Env);
    }
    if policy.is_some_and(policy_says_off) {
        return Some(Lock::Policy);
    }
    None
}

/// A policy file that says `{"telemetry": false}` (or `"off"`). One that
/// can't be read says nothing.
fn policy_says_off(bytes: &[u8]) -> bool {
    let Ok(policy) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return false;
    };
    match &policy["telemetry"] {
        serde_json::Value::Bool(on) => !on,
        serde_json::Value::String(s) => {
            matches!(s.to_ascii_lowercase().as_str(), "off" | "false" | "0")
        }
        _ => false,
    }
}

/// Where an administrator puts the policy file for the whole machine.
pub fn policy_path(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    if cfg!(windows) {
        let base = env("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
        PathBuf::from(base).join("PiazSwitch").join("policy.json")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/PiazSwitch/policy.json")
    } else {
        PathBuf::from("/etc/piaz-switch/policy.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| vars.get(name).cloned()
    }

    const URL: &str = "https://openvibecode.dev/api/telemetry";

    #[test]
    fn nothing_turns_it_off_on_an_ordinary_machine() {
        assert_eq!(lock(&env(&[]), None, URL, false), None);
    }

    #[test]
    fn a_build_without_an_address_or_made_to_work_on_sends_nothing() {
        assert_eq!(lock(&env(&[]), None, "", false), Some(Lock::Build));
        assert_eq!(lock(&env(&[]), None, URL, true), Some(Lock::Build));
        assert_eq!(lock(&env(&[(ENV_DEV, "1")]), None, URL, true), None);
    }

    #[test]
    fn the_environment_turns_it_off_and_do_not_track_wins() {
        assert_eq!(
            lock(&env(&[(ENV_SWITCH, "0")]), None, URL, false),
            Some(Lock::Env)
        );
        assert_eq!(
            lock(&env(&[(ENV_SWITCH, "false")]), None, URL, false),
            Some(Lock::Env)
        );
        assert_eq!(
            lock(&env(&[("DO_NOT_TRACK", "1")]), None, URL, false),
            Some(Lock::Env)
        );
        assert_eq!(
            lock(
                &env(&[("DO_NOT_TRACK", "1"), (ENV_SWITCH, "1")]),
                None,
                URL,
                false
            ),
            Some(Lock::Env)
        );
        assert_eq!(lock(&env(&[("DO_NOT_TRACK", "0")]), None, URL, false), None);
    }

    #[test]
    fn a_ci_machine_sends_nothing_unless_asked_to() {
        assert_eq!(
            lock(&env(&[("CI", "true")]), None, URL, false),
            Some(Lock::Env)
        );
        assert_eq!(
            lock(&env(&[("GITHUB_ACTIONS", "true")]), None, URL, false),
            Some(Lock::Env)
        );
        assert_eq!(
            lock(&env(&[("CI", "true"), (ENV_SWITCH, "1")]), None, URL, false),
            None
        );
        assert_eq!(lock(&env(&[("CI", "false")]), None, URL, false), None);
    }

    #[test]
    fn a_policy_file_turns_it_off_and_a_broken_one_says_nothing() {
        let off = br#"{"telemetry": false}"#;
        assert_eq!(lock(&env(&[]), Some(off), URL, false), Some(Lock::Policy));
        assert_eq!(
            lock(&env(&[]), Some(br#"{"telemetry": "off"}"#), URL, false),
            Some(Lock::Policy)
        );
        assert_eq!(
            lock(&env(&[]), Some(br#"{"telemetry": true}"#), URL, false),
            None
        );
        assert_eq!(lock(&env(&[]), Some(b"{not json"), URL, false), None);
    }

    #[test]
    fn on_unless_turned_off_with_nothing_over_it() {
        let yes = Standing {
            choice: Choice::On,
            lock: None,
        };
        assert!(yes.sending());
        assert!(!Standing {
            choice: Choice::Off,
            lock: None
        }
        .sending());
        assert!(!Standing {
            choice: Choice::On,
            lock: Some(Lock::Policy)
        }
        .sending());
        assert_eq!(Choice::from_setting(None), Choice::On, "unset is on");
        assert_eq!(Choice::from_setting(Some(false)), Choice::Off);
        assert_eq!(Choice::from_setting(Some(true)), Choice::On);
    }
}
