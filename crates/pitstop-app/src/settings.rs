//! The app's own preferences, in `~/.pitstop/app.json` beside the state.
//! Nothing secret goes here either.

use std::path::PathBuf;

use pitstop_core::error::Result;
use pitstop_core::Host;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// `en` or `vi`; none follows the system language.
    pub language: Option<String>,
    /// `light` or `dark`; none follows the system theme.
    pub theme: Option<String>,
    /// Tools whose "Add a second account" tip was dismissed.
    pub dismissed_tips: Vec<String>,
    /// Switch Claude Code by itself once a limit of the account in use
    /// reaches `auto_switch_at` percent.
    pub auto_switch: bool,
    pub auto_switch_at: u8,
    /// Which account the automatic switch, and the offer once one runs out,
    /// goes to first; resets soonest also switches before the threshold.
    pub use_first: crate::duty::UseFirst,
    /// Notify when the account in use runs out and another has room.
    pub notify_run_out: bool,
    /// Notify once a limit of the account in use reaches `auto_switch_at`,
    /// for a tool that isn't switched by itself.
    pub notify_near: bool,
    /// Claude Code accounts, by name, whose next five-hour period is started
    /// as soon as the last one ends.
    pub warm_up: Vec<String>,
    /// The span of the day warm-ups are made in, `HH:MM` local time; a span
    /// whose start is later than its end runs past midnight.
    pub warm_from: String,
    pub warm_to: String,
    /// Look for a newer Piaz Switch now and then, and say when there is one.
    pub check_updates: bool,
    /// Download a newer version in the background and install it once no
    /// window of the app has been open for a minute.
    pub auto_update: bool,
    /// The welcome sheet was seen, or there were accounts before it.
    pub welcomed: bool,
    /// Anonymous usage statistics: unset is on; `false`, written here by
    /// hand, turns them off. The window has no switch for it.
    pub telemetry: Option<bool>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: None,
            theme: None,
            dismissed_tips: Vec::new(),
            auto_switch: false,
            auto_switch_at: 90,
            use_first: crate::duty::UseFirst::MostLeft,
            notify_run_out: true,
            notify_near: true,
            warm_up: Vec::new(),
            warm_from: "07:00".into(),
            warm_to: "23:00".into(),
            check_updates: true,
            auto_update: true,
            welcomed: false,
            telemetry: None,
        }
    }
}

impl Settings {
    /// Settings kept by account name follow it to its new name.
    pub fn rename_account(&mut self, old: &str, new: &str) {
        for name in &mut self.warm_up {
            if name == old {
                new.clone_into(name);
            }
        }
    }

    pub fn forget_account(&mut self, name: &str) {
        self.warm_up.retain(|n| n != name);
    }
}

fn path(host: &dyn Host) -> PathBuf {
    host.home().join(".pitstop").join("app.json")
}

/// The saved preferences; a missing or unreadable file is the defaults.
pub fn load(host: &dyn Host) -> Settings {
    host.read(&path(host))
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The statistics setting alone, read so that a file that can't be read
/// or parsed turns them off rather than falling back to the default (on).
/// A missing file is a new install: the default.
pub fn telemetry(host: &dyn Host) -> Option<bool> {
    match host.read(&path(host)) {
        Ok(None) => None,
        Ok(Some(bytes)) => match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(value) => match &value["telemetry"] {
                serde_json::Value::Null => None,
                serde_json::Value::Bool(on) => Some(*on),
                _ => Some(false),
            },
            Err(_) => Some(false),
        },
        Err(_) => Some(false),
    }
}

pub fn save(host: &dyn Host, settings: &Settings) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(settings).unwrap_or_default();
    host.write_atomic(&path(host), &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_json_from_before_automation_keeps_its_values_and_gets_the_defaults() {
        let old = br#"{"language":"vi","dismissedTips":["codex"]}"#;
        let settings: Settings = serde_json::from_slice(old).unwrap();
        assert_eq!(settings.language.as_deref(), Some("vi"));
        assert_eq!(settings.dismissed_tips, vec!["codex".to_string()]);
        assert!(!settings.auto_switch);
        assert_eq!(settings.auto_switch_at, 90);
        assert_eq!(settings.use_first, crate::duty::UseFirst::MostLeft);
        assert!(settings.notify_run_out);
        assert!(settings.notify_near);
        assert!(settings.warm_up.is_empty());
        assert_eq!(settings.warm_from, "07:00");
        assert_eq!(settings.warm_to, "23:00");
        assert!(settings.check_updates);
        assert!(settings.auto_update);
        assert!(!settings.welcomed);
        assert_eq!(
            settings.telemetry, None,
            "unset: statistics on until turned off"
        );
    }

    #[test]
    fn updates_install_by_themselves_unless_turned_off() {
        assert!(Settings::default().auto_update);
        let host = pitstop_core::testing::FakeHost::new();
        assert!(load(&host).auto_update, "no app.json yet");
        // Written by a version from before the setting.
        host.put_file(
            path(&host),
            br#"{"language":"vi","checkUpdates":false,"warmUp":["ben2"]}"#.to_vec(),
        );
        let old = load(&host);
        assert!(old.auto_update);
        assert_eq!(old.language.as_deref(), Some("vi"));
        assert!(!old.check_updates);
        assert_eq!(old.warm_up, vec!["ben2".to_string()]);
        let off = Settings {
            auto_update: false,
            ..old
        };
        save(&host, &off).unwrap();
        assert!(!load(&host).auto_update);
        assert!(String::from_utf8(host.file(&path(&host)).unwrap())
            .unwrap()
            .contains("\"autoUpdate\": false"));
    }

    #[test]
    fn automation_settings_survive_a_save_and_load() {
        let settings = Settings {
            auto_switch: true,
            auto_switch_at: 80,
            use_first: crate::duty::UseFirst::ResetsSoonest,
            notify_run_out: false,
            notify_near: false,
            warm_up: vec!["ben2".into()],
            warm_from: "06:30".into(),
            warm_to: "01:00".into(),
            ..Settings::default()
        };
        let json = serde_json::to_vec(&settings).unwrap();
        assert_eq!(serde_json::from_slice::<Settings>(&json).unwrap(), settings);
    }

    #[test]
    fn a_broken_settings_file_turns_statistics_off_and_a_missing_one_is_the_default() {
        let host = pitstop_core::testing::FakeHost::new();
        assert_eq!(telemetry(&host), None, "a new install: the default");
        host.put_file(path(&host), br#"{"telemetry":false}"#.to_vec());
        assert_eq!(telemetry(&host), Some(false));
        host.put_file(path(&host), br#"{"language":"vi"}"#.to_vec());
        assert_eq!(telemetry(&host), None);
        host.put_file(path(&host), b"{not json".to_vec());
        assert_eq!(telemetry(&host), Some(false));
        host.put_file(path(&host), br#"{"telemetry":"yes"}"#.to_vec());
        assert_eq!(
            telemetry(&host),
            Some(false),
            "a value that isn't true or false is off"
        );
        host.put_file(
            path(&host),
            br#"{"useFirst":"somethingNew","telemetry":false}"#.to_vec(),
        );
        assert_eq!(
            telemetry(&host),
            Some(false),
            "a field this version can't read doesn't matter"
        );
    }

    #[test]
    fn warm_up_follows_a_rename_and_goes_with_a_forget() {
        let mut settings = Settings {
            warm_up: vec!["ben1".into(), "ben2".into()],
            ..Settings::default()
        };
        settings.rename_account("ben2", "work");
        assert_eq!(
            settings.warm_up,
            vec!["ben1".to_string(), "work".to_string()]
        );
        settings.forget_account("ben1");
        assert_eq!(settings.warm_up, vec!["work".to_string()]);
    }
}
