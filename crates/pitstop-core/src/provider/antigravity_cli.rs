//! Antigravity's command line, `agy`, as T3 Code runs it: a provider apart
//! from the Antigravity IDE (see [`super::antigravity`]).
//!
//! As measured (agy 1.5.25, T3 Code Beta, 2026-12-07): T3 Code runs
//! `agy acp --gemini-dir <profile> --app-data-dir antigravity-acp`, where
//! `<profile>` is `~/.t3/userdata/providers/antigravity/<lowercase hex sha256
//! of the T3 Code instance id>`. Only the default instance, `antigravity`, is
//! handled. With the environment T3 Code sets (see `signin::command`) the
//! login is one JSON file, `<profile>/antigravity-acp/antigravity-oauth-token`:
//! `{"token":{"access_token","token_type","refresh_token","expiry",
//! "expires_in"},"auth_method","id_token_email"}`. The vault blob is that file
//! verbatim, since the file is the login, and it names its owner.
//!
//! agy renews the access token itself, about hourly, and rewrites the file; a
//! switch writes the file and is for what agy reads afterwards. A running agy
//! is never stopped. T3 Code keeps a copy of the file under
//! `<profile>/usage-home` for its own `agy usage`: that copy is T3 Code's and
//! is never touched. Limits are read by running agy itself on a copy of a
//! login, in a private home (see [`crate::agy_usage`]).

use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{text, ActiveCredential, Details, Provider, ProviderId};
use crate::error::{Error, Result};
use crate::host::Host;

pub struct AntigravityCli;

/// T3 Code's default Antigravity instance, the only one handled.
pub const INSTANCE: &str = "antigravity";

/// The profile T3 Code gives `agy` as its `--gemini-dir`.
pub fn profile_dir(host: &dyn Host) -> PathBuf {
    let digest = Sha256::digest(INSTANCE.as_bytes());
    let folder: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    host.home()
        .join(".t3")
        .join("userdata")
        .join("providers")
        .join("antigravity")
        .join(folder)
}

/// The login file `agy` keeps in a `--gemini-dir`.
pub fn token_path_in(profile: &Path) -> PathBuf {
    profile
        .join("antigravity-acp")
        .join("antigravity-oauth-token")
}

/// The login T3 Code's Antigravity is using.
pub fn token_path(host: &dyn Host) -> PathBuf {
    token_path_in(&profile_dir(host))
}

/// The login in a token file, as agy 1.5 keeps it: an object whose
/// `token.refresh_token` is a non-empty string.
fn login(blob: &[u8]) -> Option<Value> {
    let all: Value = serde_json::from_slice(blob).ok()?;
    all.get("token")
        .and_then(|token| text(token, "refresh_token"))
        .map(|_| all)
}

/// Whether a token file holds a login agy could use: its own shape, with a
/// refresh token. Only such a login is handed to agy to read limits with.
pub(crate) fn usable(blob: &[u8]) -> bool {
    login(blob).is_some()
}

/// Whether a token file is in agy's own shape (a `token` object), usable or
/// not: one without a refresh token agy could renew is signed out, not a
/// login in a shape not known here.
pub(crate) fn agy_shaped(blob: &[u8]) -> bool {
    serde_json::from_slice::<Value>(blob)
        .is_ok_and(|all| matches!(all.get("token"), Some(Value::Object(_))))
}

/// Whether a token file holds a login, known here or not. agy's own shape
/// (a `token` object) holds one only as a [`login`]: without a refresh token
/// agy could renew, it is signed out. Any other object with something in it
/// is a login in a shape not known here (a newer agy's, say): nobody's by
/// name, but never to be written over as if the file were empty.
fn holds_something(blob: &[u8]) -> bool {
    let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(blob) else {
        return false;
    };
    match fields.get("token") {
        Some(Value::Object(_)) => login(blob).is_some(),
        _ => !fields.is_empty(),
    }
}

/// The file at `path` as a credential, when `counts` says it is one.
fn read_file(
    host: &dyn Host,
    path: &Path,
    counts: impl Fn(&[u8]) -> bool,
) -> Result<Option<ActiveCredential>> {
    let Some(blob) = host.read(path)? else {
        return Ok(None);
    };
    if !counts(&blob) {
        return Ok(None);
    }
    Ok(Some(ActiveCredential {
        details: AntigravityCli.details(&blob),
        blob,
    }))
}

impl Provider for AntigravityCli {
    fn id(&self) -> ProviderId {
        ProviderId::AntigravityCli
    }

    /// Whatever the file holds is someone's login, known by name or not, so
    /// a switch parks it or asks before it replaces it.
    fn read_active(&self, host: &dyn Host) -> Result<Option<ActiveCredential>> {
        read_file(host, &token_path(host), holds_something)
    }

    /// Only the login file, and only where T3 Code has set Antigravity up. A
    /// parked login goes back as it was read, whatever its shape.
    fn write_active(&self, host: &dyn Host, blob: &[u8]) -> Result<()> {
        if !holds_something(blob) {
            return Err(Error::InvalidData(format!(
                "not an {} login",
                ProviderId::AntigravityCli.display_name()
            )));
        }
        let profile = profile_dir(host);
        if !host.is_dir(&profile) {
            return Err(Error::InvalidData(format!(
                "Antigravity is not set up in T3 Code on this computer ({} is missing); open Antigravity in T3 Code once, then try again",
                profile.display()
            )));
        }
        host.write_atomic(&token_path_in(&profile), blob)
    }

    /// Known by its Google address; the login names no plan.
    fn details(&self, blob: &[u8]) -> Details {
        let email = login(blob).and_then(|all| text(&all, "id_token_email"));
        Details {
            identity: email.as_ref().map(|e| format!("{}:", e.to_lowercase())),
            label: email,
            plan: None,
        }
    }

    /// `agy acp --login` with `dir` as its `--gemini-dir` leaves the login in
    /// the same place under it. Only a login agy can renew is an account
    /// added.
    fn read_signed_in(&self, host: &dyn Host, dir: &Path) -> Result<Option<ActiveCredential>> {
        read_file(host, &token_path_in(dir), |blob| login(blob).is_some())
    }

    /// Nothing is left outside `dir`.
    fn discard_signed_in(&self, _host: &dyn Host, _dir: &Path) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testing::FakeHost;

    /// A login shaped as agy 1.5.25 writes it, every value made up.
    pub fn login(email: &str, refresh: &str) -> String {
        format!(
            r#"{{"token":{{"access_token":"fake-access-{email}","token_type":"Bearer","refresh_token":"{refresh}","expiry":"2099-01-01T00:00:00+07:00","expires_in":3599}},"auth_method":"consumer","id_token_email":"{email}"}}"#
        )
    }

    const PROFILE: &str = "ac0a3dfd6dddb20962cecff6ee5fe65e19d3923be20e52c5ab52ff877f7e4c32";

    #[test]
    fn the_id_is_named_and_parsed_as_ruled() {
        let id = ProviderId::AntigravityCli;
        assert_eq!(id.as_str(), "antigravity-cli");
        assert_eq!(id.display_name(), "Antigravity");
        assert_eq!(ProviderId::parse("antigravity-cli").unwrap(), id);
        assert_eq!(ProviderId::parse("agy").unwrap(), id);
        assert_eq!(serde_json::to_string(&id).unwrap(), r#""antigravity-cli""#);
        let at = ProviderId::ALL.iter().position(|p| *p == id).unwrap();
        assert_eq!(ProviderId::ALL[at - 1], ProviderId::Antigravity);
        assert!(!id.is_editor());
        assert!(!id.signs_in_itself());
        assert_eq!(AntigravityCli.id(), id);
    }

    #[test]
    fn the_profile_is_t3_codes_default_instance() {
        let host = FakeHost::new();
        let profile = Path::new("/fake-home/.t3/userdata/providers/antigravity").join(PROFILE);
        assert_eq!(profile_dir(&host), profile);
        assert_eq!(
            token_path(&host),
            profile
                .join("antigravity-acp")
                .join("antigravity-oauth-token")
        );
    }

    #[test]
    fn the_login_names_its_owner_and_is_kept_verbatim() {
        let host = FakeHost::new();
        let blob = login("A.Person@Gmail.com", "fake-refresh-a");
        host.put_file(token_path(&host), blob.clone());
        let live = AntigravityCli.read_active(&host).unwrap().unwrap();
        assert_eq!(live.blob, blob.as_bytes());
        assert_eq!(
            live.details,
            Details {
                label: Some("A.Person@Gmail.com".into()),
                identity: Some("a.person@gmail.com:".into()),
                plan: None,
            }
        );
    }

    #[test]
    fn a_file_that_holds_nothing_reads_as_signed_out() {
        let host = FakeHost::new();
        assert!(AntigravityCli.read_active(&host).unwrap().is_none());
        for nothing in [
            "".to_owned(),
            "   ".to_owned(),
            "not json".to_owned(),
            "[]".to_owned(),
            "{}".to_owned(),
            "null".to_owned(),
            // agy's own shape with no login agy could renew: signed out
            login("a@x.com", ""),
            login("a@x.com", "   "),
            r#"{"token":{}}"#.to_owned(),
            r#"{"token":{"refresh_token":null}}"#.to_owned(),
            r#"{"token":{"refresh_token":42}}"#.to_owned(),
            r#"{"token":{"access_token":"fake"}}"#.to_owned(),
        ] {
            host.put_file(token_path(&host), nothing.clone());
            assert!(
                AntigravityCli.read_active(&host).unwrap().is_none(),
                "{nothing}"
            );
        }
    }

    /// A newer agy may keep its login in another shape: that is still the
    /// only copy of someone's login, so it is one nobody knows, never nothing.
    #[test]
    fn a_file_in_a_shape_not_known_is_a_login_nobody_knows() {
        let host = FakeHost::new();
        for unknown in [
            r#"{"credentials":"fake-new-shape"}"#.to_owned(),
            r#"{"token":"fake-new-shape","account":"a@x.com"}"#.to_owned(),
        ] {
            host.put_file(token_path(&host), unknown.clone());
            let live = AntigravityCli.read_active(&host).unwrap().unwrap();
            assert_eq!(live.blob, unknown.as_bytes(), "{unknown}");
            assert_eq!(live.details, Details::default(), "{unknown}");
        }
    }

    #[test]
    fn a_parked_login_in_a_shape_not_known_goes_back_as_it_was() {
        let host = FakeHost::new();
        host.put_dir(profile_dir(&host));
        let unknown = r#"{"credentials":"fake-new-shape"}"#;
        AntigravityCli
            .write_active(&host, unknown.as_bytes())
            .unwrap();
        assert_eq!(host.file(&token_path(&host)).unwrap(), unknown.as_bytes());
        for nothing in ["", "not json", "[]", "{}"] {
            assert!(
                AntigravityCli
                    .write_active(&host, nothing.as_bytes())
                    .is_err(),
                "{nothing}"
            );
        }
        assert_eq!(host.file(&token_path(&host)).unwrap(), unknown.as_bytes());
    }

    #[test]
    fn a_private_sign_in_that_left_no_login_agy_could_renew_added_nothing() {
        let host = FakeHost::new();
        let dir = Path::new("/tmp/pitstop-signin-agy");
        host.put_file(
            token_path_in(dir),
            r#"{"token":{"access_token":"fake"}}"#.to_owned(),
        );
        assert!(AntigravityCli.read_signed_in(&host, dir).unwrap().is_none());
    }

    #[test]
    fn only_a_login_is_written_and_only_where_t3_code_set_antigravity_up() {
        let host = FakeHost::new();
        let blob = login("a@x.com", "fake-refresh-a");
        // T3 Code's Antigravity never set up: nothing is created
        assert!(AntigravityCli.write_active(&host, blob.as_bytes()).is_err());
        assert!(host.file(&token_path(&host)).is_none());
        assert!(!host.is_dir(&profile_dir(&host)));

        host.put_dir(profile_dir(&host));
        assert!(AntigravityCli.write_active(&host, b"not a login").is_err());
        assert!(host.file(&token_path(&host)).is_none());

        // T3 Code's own copy for `agy usage` is never touched
        let copy =
            profile_dir(&host).join("usage-home/.gemini/antigravity-cli/antigravity-oauth-token");
        host.put_file(copy.clone(), "t3 code's copy");
        AntigravityCli.write_active(&host, blob.as_bytes()).unwrap();
        assert_eq!(host.file(&token_path(&host)).unwrap(), blob.as_bytes());
        assert_eq!(host.file(&copy).unwrap(), b"t3 code's copy");
    }

    #[test]
    fn a_private_sign_in_leaves_its_login_in_its_own_directory() {
        let host = FakeHost::new();
        let dir = Path::new("/tmp/pitstop-signin-agy");
        assert!(AntigravityCli.read_signed_in(&host, dir).unwrap().is_none());
        let blob = login("b@x.com", "fake-refresh-b");
        host.put_file(
            dir.join("antigravity-acp").join("antigravity-oauth-token"),
            blob.clone(),
        );
        let live = login("a@x.com", "fake-refresh-a");
        host.put_file(token_path(&host), live.clone());
        let signed_in = AntigravityCli.read_signed_in(&host, dir).unwrap().unwrap();
        assert_eq!(signed_in.blob, blob.as_bytes());
        assert_eq!(signed_in.details.label.as_deref(), Some("b@x.com"));
        // nothing outside the directory to discard, and the live login stays
        AntigravityCli.discard_signed_in(&host, dir).unwrap();
        assert_eq!(host.file(&token_path(&host)).unwrap(), live.as_bytes());
    }
}
