//! Grok Build, xAI's coding agent (also a provider in T3 Code).
//!
//! Its login is `~/.grok/auth.json` (seen on a real install, 2026-11): an
//! object keyed by `<issuer>::<client id>`, each value holding a session
//! (`key`, an access token; `refresh_token`; `expires_at`; `email`;
//! `user_id`; `team_id`). The vault blob is the file verbatim, since the file
//! is the login. The login names its owner, so no request is needed to tell
//! accounts apart.
//!
//! Grok renews the access token itself and rewrites the file; a switch is for
//! the sessions that start afterwards. Usage is the weekly pool its own
//! `/usage` reads (see `usage::parse_grok`).

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{ActiveCredential, Details, Provider, ProviderId};
use crate::error::{Error, Result};
use crate::host::Host;
use crate::usage::parse_rfc3339;

pub struct Grok;

pub fn auth_path(host: &dyn Host) -> PathBuf {
    host.home().join(".grok").join("auth.json")
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    let found = value.get(key)?.as_str()?.trim();
    (!found.is_empty()).then_some(found)
}

fn expiry(session: &Value) -> Option<i64> {
    text(session, "expires_at").and_then(parse_rfc3339)
}

/// The session in use inside an `auth.json`: of the entries holding an access
/// token, the one that lasts longest, being the one renewed last; entries
/// that tie go by their key, so the same file always gives the same one.
fn session(blob: &[u8]) -> Option<Value> {
    let all: Value = serde_json::from_slice(blob).ok()?;
    let mut sessions: Vec<(&String, &Value)> = all
        .as_object()?
        .iter()
        .filter(|(_, entry)| text(entry, "key").is_some())
        .collect();
    sessions.sort_by(|(a_key, a), (b_key, b)| expiry(b).cmp(&expiry(a)).then(a_key.cmp(b_key)));
    sessions.first().map(|(_, entry)| (*entry).clone())
}

/// The access token inside a login, unless its expiry is already past.
/// Deliberately not `Debug`.
pub enum Access {
    Valid(String),
    Expired,
    Missing,
}

pub fn access(blob: &[u8], now: i64) -> Access {
    let Some(session) = session(blob) else {
        return Access::Missing;
    };
    let Some(key) = text(&session, "key") else {
        return Access::Missing;
    };
    match expiry(&session) {
        Some(at) if at <= now => Access::Expired,
        _ => Access::Valid(key.to_owned()),
    }
}

impl Provider for Grok {
    fn id(&self) -> ProviderId {
        ProviderId::Grok
    }

    fn read_active(&self, host: &dyn Host) -> Result<Option<ActiveCredential>> {
        let Some(blob) = host.read(&auth_path(host))? else {
            return Ok(None);
        };
        if session(&blob).is_none() {
            return Ok(None);
        }
        Ok(Some(ActiveCredential {
            details: self.details(&blob),
            blob,
        }))
    }

    fn write_active(&self, host: &dyn Host, blob: &[u8]) -> Result<()> {
        if session(blob).is_none() {
            return Err(Error::InvalidData("not a Grok login".into()));
        }
        host.write_atomic(&auth_path(host), blob)
    }

    /// A Grok account is known by its user and team, or by its address where
    /// the login names neither.
    fn details(&self, blob: &[u8]) -> Details {
        let Some(session) = session(blob) else {
            return Details::default();
        };
        let email = text(&session, "email")
            .filter(|e| e.contains('@'))
            .map(str::to_owned);
        let identity = match text(&session, "user_id") {
            Some(user) => Some(format!(
                "{user}:{}",
                text(&session, "team_id").unwrap_or("")
            )),
            None => email.as_ref().map(|e| format!("{}:", e.to_lowercase())),
        };
        Details {
            identity,
            label: email,
            plan: None,
        }
    }

    /// Grok signs in by itself; Piaz Switch only parks what it left.
    fn read_signed_in(&self, _host: &dyn Host, _dir: &Path) -> Result<Option<ActiveCredential>> {
        Ok(None)
    }

    fn discard_signed_in(&self, _host: &dyn Host, _dir: &Path) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeHost;

    fn entry(email: &str, expires_at: &str) -> String {
        format!(
            r#"{{"key":"tok-{email}","email":"{email}","user_id":"u-{email}","team_id":"t1","expires_at":"{expires_at}","refresh_token":"r"}}"#
        )
    }

    fn login(email: &str, expires_at: &str) -> String {
        format!(
            r#"{{"https://auth.x.ai::c1":{}}}"#,
            entry(email, expires_at)
        )
    }

    #[test]
    fn the_login_names_its_owner_and_is_switched_by_file() {
        let host = FakeHost::new();
        host.put_file(auth_path(&host), login("A@x.com", "2099-01-01T00:00:00Z"));
        let live = Grok.read_active(&host).unwrap().unwrap();
        assert_eq!(live.details.label.as_deref(), Some("A@x.com"));
        assert_eq!(live.details.identity.as_deref(), Some("u-A@x.com:t1"));

        let other = login("b@x.com", "2099-01-01T00:00:00Z");
        Grok.write_active(&host, other.as_bytes()).unwrap();
        assert_eq!(host.file(&auth_path(&host)).unwrap(), other.as_bytes());
    }

    #[test]
    fn without_a_user_id_the_address_tells_accounts_apart() {
        let blob = r#"{"i::c":{"key":"k","email":"Me@X.com"}}"#;
        assert_eq!(
            Grok.details(blob.as_bytes()).identity.as_deref(),
            Some("me@x.com:")
        );
    }

    #[test]
    fn of_several_sessions_the_one_renewed_last_is_the_login() {
        // Its key sorts first, but its token lapsed long ago.
        let blob = format!(
            r#"{{"a::old":{},"b::new":{}}}"#,
            entry("old@x.com", "2001-01-01T00:00:00Z"),
            entry("new@x.com", "2099-01-01T00:00:00Z"),
        );
        assert_eq!(
            Grok.details(blob.as_bytes()).label.as_deref(),
            Some("new@x.com")
        );
        assert!(matches!(
            access(blob.as_bytes(), 1_800_000_000),
            Access::Valid(t) if t == "tok-new@x.com"
        ));
    }

    #[test]
    fn an_expired_token_is_not_offered_and_a_file_with_no_session_is_not_a_login() {
        let expired = login("a@x.com", "2001-01-01T00:00:00.123456789Z");
        assert!(matches!(
            access(expired.as_bytes(), 1_800_000_000),
            Access::Expired
        ));
        let live = login("a@x.com", "2099-01-01T00:00:00.5Z");
        assert!(matches!(
            access(live.as_bytes(), 1_800_000_000),
            Access::Valid(_)
        ));
        let host = FakeHost::new();
        host.put_file(auth_path(&host), "{}");
        assert!(Grok.read_active(&host).unwrap().is_none());
        assert!(Grok.write_active(&host, b"{}").is_err());
    }
}
