//! The events made from what the app already records: a change in the
//! activity log becomes a switch, an added or removed account, a renewal or a
//! warm-up. Only the tool, a verb, a reason and an outcome code go in: never
//! the account's name, which the log keeps on this computer.

use serde_json::{json, Map, Value};

use super::quota::{pct5, plan_slug, window_of};
use crate::activity::{verb, By, Entry};

/// A bucket of a count, as the contract's `accounts` enum names it.
pub fn count_bucket(n: usize) -> &'static str {
    match n {
        0 => "0",
        1 => "1",
        2 => "2",
        3 => "3",
        4..=5 => "4-5",
        6..=10 => "6-10",
        _ => "11+",
    }
}

/// An outcome as the contract's `code` format allows: the log's own code,
/// or `other`.
fn outcome(code: &str) -> &str {
    if super::contract::format_fits("code", code) {
        code
    } else {
        "other"
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// The event a change in the activity log is, if any. `plan` is the
/// account's plan, for one added. Changes made on the command line are
/// left out: the command line sends nothing.
pub fn from_activity(
    entry: &Entry,
    plan: Option<&str>,
) -> Option<(&'static str, Map<String, Value>)> {
    if entry.by != By::App {
        return None;
    }
    let provider = entry.provider.as_deref()?;
    let result = outcome(&entry.result);
    let event = match entry.verb.as_str() {
        verb::USE => (
            "account.switched",
            json!({"provider": provider, "by": "manual", "outcome": result}),
        ),
        verb::AUTO_SWITCH => {
            let mut fields = json!({"provider": provider, "by": "auto", "outcome": result});
            let detail = entry.detail.as_deref().unwrap_or("");
            let mut parts = detail.split('|');
            match parts.next() {
                Some("limit") => {
                    fields["reason"] = json!("limit");
                    if let Some(label) = parts.next() {
                        fields["window"] = json!(window_of(provider, label).0);
                    }
                    if let Some(percent) = parts.next().and_then(|p| p.parse::<f64>().ok()) {
                        fields["atPercent"] = json!(pct5(percent));
                    }
                }
                Some("resetsFirst") => fields["reason"] = json!("resetsFirst"),
                _ => {}
            }
            ("account.switched", fields)
        }
        verb::ENROLL | verb::SIGN_IN | verb::SIGN_IN_AGAIN => {
            let via = match entry.verb.as_str() {
                verb::ENROLL => "enroll",
                verb::SIGN_IN => "signIn",
                _ => "signInAgain",
            };
            (
                "account.added",
                json!({
                    "provider": provider,
                    "via": via,
                    "plan": plan.map(plan_slug),
                    "outcome": result,
                }),
            )
        }
        verb::FORGET if entry.worked() => ("account.removed", json!({"provider": provider})),
        verb::RENEW => (
            "login.renewed",
            json!({"provider": provider, "outcome": result}),
        ),
        verb::WARM_UP => (
            "warmup.ran",
            json!({"provider": provider, "outcome": result}),
        ),
        _ => return None,
    };
    Some((event.0, object(event.1)))
}

/// The kind of a failed usage read, as `quota.read.failed` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFailure {
    Expired,
    Unauthorized,
    RateLimited,
    Offline,
    Other,
}

impl ReadFailure {
    pub fn code(self) -> &'static str {
        match self {
            ReadFailure::Expired => "expired",
            ReadFailure::Unauthorized => "unauthorized",
            ReadFailure::RateLimited => "rateLimited",
            ReadFailure::Offline => "offline",
            ReadFailure::Other => "other",
        }
    }
}

/// How long one kind of read failure of one tool waits before it is sent
/// again.
pub const FAILURE_EVERY: i64 = 6 * 3600;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::contract::contract;
    use crate::ProviderId;

    fn fits(event: &(&'static str, Map<String, Value>)) {
        let shaped = contract().shape(event.0, &event.1).unwrap();
        assert_eq!(shaped, event.1, "{} lost a field", event.0);
    }

    #[test]
    fn counts_go_in_buckets() {
        assert_eq!(count_bucket(0), "0");
        assert_eq!(count_bucket(3), "3");
        assert_eq!(count_bucket(5), "4-5");
        assert_eq!(count_bucket(10), "6-10");
        assert_eq!(count_bucket(40), "11+");
    }

    #[test]
    fn a_switch_by_hand_says_who_and_how_it_went_not_to_whom() {
        let entry = Entry::new(1, verb::USE, By::App)
            .provider(ProviderId::ClaudeCode)
            .account("work")
            .from(Some("home"));
        let event = from_activity(&entry, None).unwrap();
        assert_eq!(event.0, "account.switched");
        assert_eq!(
            Value::Object(event.1.clone()),
            json!({"provider": "claude-code", "by": "manual", "outcome": "done"})
        );
        fits(&event);
    }

    #[test]
    fn an_automatic_switch_says_which_limit_and_how_full() {
        let entry = Entry::new(1, verb::AUTO_SWITCH, By::App)
            .provider(ProviderId::ClaudeCode)
            .account("b")
            .from(Some("a"))
            .detail("limit|week Opus|92");
        let event = from_activity(&entry, None).unwrap();
        assert_eq!(event.1["reason"], "limit");
        assert_eq!(event.1["window"], "week-model");
        assert_eq!(event.1["atPercent"], 90);
        fits(&event);
        let early = Entry::new(1, verb::AUTO_SWITCH, By::App)
            .provider(ProviderId::ClaudeCode)
            .detail("resetsFirst|1800000000|1800090000");
        let event = from_activity(&early, None).unwrap();
        assert_eq!(event.1["reason"], "resetsFirst");
        assert!(!event.1.contains_key("atPercent"));
        fits(&event);
    }

    #[test]
    fn an_added_account_says_how_and_its_plan() {
        let entry = Entry::new(1, verb::SIGN_IN, By::App)
            .provider(ProviderId::Codex)
            .account("work")
            .result("notLoggedIn");
        let event = from_activity(&entry, Some("Plus")).unwrap();
        assert_eq!(event.0, "account.added");
        assert_eq!(event.1["via"], "signIn");
        assert_eq!(event.1["plan"], "plus");
        assert_eq!(event.1["outcome"], "notLoggedIn");
        fits(&event);
    }

    #[test]
    fn a_removal_that_worked_renewals_and_warm_ups_are_sent() {
        let forget = Entry::new(1, verb::FORGET, By::App)
            .provider(ProviderId::Cursor)
            .account("x");
        assert_eq!(from_activity(&forget, None).unwrap().0, "account.removed");
        let failed = forget.clone().result("busy");
        assert!(from_activity(&failed, None).is_none());
        let renew = Entry::new(1, verb::RENEW, By::App)
            .provider(ProviderId::ClaudeCode)
            .result("refused");
        let event = from_activity(&renew, None).unwrap();
        assert_eq!(event.0, "login.renewed");
        fits(&event);
        let warm = Entry::new(1, verb::WARM_UP, By::App).provider(ProviderId::ClaudeCode);
        fits(&from_activity(&warm, None).unwrap());
    }

    #[test]
    fn the_command_line_and_renames_send_nothing() {
        let cli = Entry::new(1, verb::USE, By::Cli).provider(ProviderId::ClaudeCode);
        assert!(from_activity(&cli, None).is_none());
        let rename = Entry::new(1, verb::RENAME, By::App).provider(ProviderId::ClaudeCode);
        assert!(from_activity(&rename, None).is_none());
    }

    #[test]
    fn an_outcome_that_is_not_a_code_is_sent_as_other() {
        let entry = Entry::new(1, verb::USE, By::App)
            .provider(ProviderId::ClaudeCode)
            .result("C:\\Users\\ben failed");
        assert_eq!(from_activity(&entry, None).unwrap().1["outcome"], "other");
    }
}
