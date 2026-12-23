//! The limits of Antigravity as T3 Code runs it, read the way T3 Code reads them: its own
//! `agy` runs `agy usage --json` in a home holding a copy of the login.
//! Piaz Switch never asks Google itself.
//!
//! As measured (agy 1.5.25, 2026-12-08; exit 0 in about 5 seconds):
//! - a private home `<tmp>` holds the login's bytes, verbatim, at
//!   `<tmp>/.gemini/antigravity-cli/antigravity-oauth-token`;
//! - `<agy> usage --json` runs in `<tmp>` with `HOME` and `USERPROFILE` set
//!   to it, `AGY_ACP_FORCE_FILE_STORAGE=1`, `AGY_CLI_DISABLE_AUTO_UPDATE=true`
//!   and an `SSH_CONNECTION` (the one set, else a made-up local one), and
//!   without what would point it at another login or project (see
//!   [`DROPPED`]);
//! - it answers JSON on stdout (see [`crate::usage::parse_agy`]). Signed
//!   out, it says `please sign in` on stderr; an agy older than 1.5.22 says
//!   `unexpected argument "usage"`.
//!
//! agy fills `<tmp>/.gemini/antigravity-cli/` with its own files and may
//! rewrite the token file there when it renews the access token. All of
//! `<tmp>` is deleted when the read ends, however it ends; one a killed
//! process left is removed by a later read once five minutes old (see
//! [`sweep_usage_folders`]), or by [`crate::signin::sweep_leftovers`] when
//! the app starts. A read that takes too long stops agy from being run for
//! ten minutes (see [`PAUSE_AFTER_TIMEOUT`]). The vault's copy and T3 Code's own
//! file are never written. What agy prints never goes into an error or a
//! log: it can carry an email or a token.

use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::provider::ProviderId;
use crate::signin::{self, PrivateDir};
use crate::usage::FetchError;

/// No agy to read with.
pub const NOT_FOUND: &str = "agy not found: open Antigravity in T3 Code once, then try again";
/// agy is older than 1.5.22, which first had `usage`.
pub const TOO_OLD: &str = "this agy can't read limits: update Antigravity in T3 Code";
/// agy ran past [`TIMEOUT`] and was stopped.
pub const TOOK_TOO_LONG: &str = "agy took too long to answer";
/// agy answered, but not with JSON.
pub const UNREADABLE: &str = "agy's answer couldn't be read";
/// A parked login in a shape agy can't use: never handed to it.
pub const UNKNOWN_LOGIN: &str = "not a login agy can read limits with";

/// How long one read may take: agy took about five seconds when measured.
/// The other tools' answers don't wait for it, but the next round of reads
/// does, so this is kept short.
pub const TIMEOUT: Duration = Duration::from_secs(15);
/// How long agy is not run again after a read of it took too long: reads in
/// that time answer [`TOOK_TOO_LONG`] at once, so a hung agy draws one round
/// of reads out, not every one.
pub const PAUSE_AFTER_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How old a usage folder left behind must be before a read removes it: a
/// read under way has one for under a minute.
pub const LEFTOVER_AFTER: Duration = Duration::from_secs(5 * 60);
/// How often, at most, a process looks for usage folders left behind.
pub const SWEEP_EVERY: Duration = Duration::from_secs(3 * 60);
/// How long agy is not looked for again after it wasn't found.
pub const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(5 * 60);
/// What a usage folder is named, then a random suffix.
const FOLDER_PREFIX: &str = "pitstop-usage-";
/// How many reads may run agy at the same moment; the others wait their turn.
pub const AT_ONCE: usize = 2;
const STDOUT_MOST: usize = 256 * 1024;
const STDERR_MOST: usize = 16 * 1024;
/// How long, once agy has ended, what it printed is waited for.
const OUTPUT_WAIT: Duration = Duration::from_secs(2);

/// What agy is not given from Piaz Switch's own environment (compared
/// upper-cased): an API key, a cloud project or an account of another kind
/// would be read instead of the login, and these are set afresh or left to
/// agy's defaults.
pub const DROPPED: [&str; 18] = [
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_CLOUD_QUOTA_PROJECT",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "GCLOUD_PROJECT",
    "CLOUDSDK_CORE_PROJECT",
    "AGY_ACP_CCPA_PROJECT",
    "AGY_ACP_ENABLE_OAUTH",
    "GEMINI_HOME",
    "AGY_ACP_FORCE_FILE_STORAGE",
    "AGY_CLI_DISABLE_AUTO_UPDATE",
    "BROWSER",
    "PYTHONUNBUFFERED",
    "ELECTRON_RUN_AS_NODE",
    "CHROME_CRASHPAD_PIPE_NAME",
];

/// The `SSH_CONNECTION` agy gets when none is set: as T3 Code gives it.
const LOCAL_SSH: &str = "127.0.0.1 0 127.0.0.1 0";

/// Where agy finds the login under its home.
pub fn token_path_in(home: &Path) -> std::path::PathBuf {
    home.join(".gemini")
        .join("antigravity-cli")
        .join("antigravity-oauth-token")
}

/// What `agy usage --json` answers for `login`, run with the agy found from
/// `home` (the real home: T3 Code's own first). Waits for a turn: no more
/// than [`AT_ONCE`] agy run at once.
/// After a read that took too long, none runs agy for
/// [`PAUSE_AFTER_TIMEOUT`]. Usage folders an ended process left behind are
/// removed first (see [`sweep_usage_folders`]).
pub fn read(home: &Path, login: &[u8]) -> Result<Value, FetchError> {
    if SWEEPS.due(Instant::now()) {
        sweep_usage_folders(&std::env::temp_dir(), std::time::SystemTime::now());
    }
    // Looked at before a turn and again once one comes: reads waiting behind
    // one that took too long don't run agy either.
    if PAUSE.on(Instant::now()) {
        return Err(FetchError::Other(TOOK_TOO_LONG.into()));
    }
    let program = LOOKUPS
        .find(Instant::now(), || signin::agy_program(home))
        .ok_or_else(|| FetchError::Other(NOT_FOUND.into()))?;
    let _turn = TURNS.take();
    PAUSE.gate(&Instant::now, || read_with(&program, login, TIMEOUT))
}

/// When agy may be looked for again after it wasn't found. Without T3
/// Code's own, the search path is asked for, which on macOS starts a login
/// shell: once, not once for each account on every read.
struct Lookups {
    missing_until: Mutex<Option<Instant>>,
}

static LOOKUPS: Lookups = Lookups::new();

impl Lookups {
    const fn new() -> Self {
        Self {
            missing_until: Mutex::new(None),
        }
    }

    /// What `look` finds, unless it found nothing less than
    /// [`LOOK_AGAIN_AFTER`] before `now`: then nothing, without looking.
    /// One look at a time, so reads started together share a miss.
    fn find(
        &self,
        now: Instant,
        look: impl FnOnce() -> Option<std::path::PathBuf>,
    ) -> Option<std::path::PathBuf> {
        let mut until = self.missing_until.lock().unwrap_or_else(|e| e.into_inner());
        if until.is_some_and(|until| now < until) {
            return None;
        }
        let found = look();
        *until = found.is_none().then(|| now + LOOK_AGAIN_AFTER);
        found
    }
}

/// When agy may run again after a read of it took too long.
struct Pause {
    until: Mutex<Option<Instant>>,
}

static PAUSE: Pause = Pause::new();

impl Pause {
    const fn new() -> Self {
        Self {
            until: Mutex::new(None),
        }
    }

    /// Whether a pause is on at `now`.
    fn on(&self, now: Instant) -> bool {
        let until = self.until.lock().unwrap_or_else(|e| e.into_inner());
        until.is_some_and(|until| now < until)
    }

    /// `run`'s answer, unless a pause is on at `now()`: then
    /// [`TOOK_TOO_LONG`] without running it. An answer of [`TOOK_TOO_LONG`]
    /// starts a pause.
    fn gate(
        &self,
        now: &dyn Fn() -> Instant,
        run: impl FnOnce() -> Result<Value, FetchError>,
    ) -> Result<Value, FetchError> {
        if self.on(now()) {
            return Err(FetchError::Other(TOOK_TOO_LONG.into()));
        }
        let answer = run();
        if matches!(&answer, Err(FetchError::Other(why)) if why == TOOK_TOO_LONG) {
            let mut until = self.until.lock().unwrap_or_else(|e| e.into_inner());
            *until = Some(now() + PAUSE_AFTER_TIMEOUT);
        }
        answer
    }
}

/// When this process last looked for usage folders left behind.
struct SweepTimes {
    last: Mutex<Option<Instant>>,
}

static SWEEPS: SweepTimes = SweepTimes::new();

impl SweepTimes {
    const fn new() -> Self {
        Self {
            last: Mutex::new(None),
        }
    }

    /// Whether a look is due at `now`; if so, it counts as made.
    fn due(&self, now: Instant) -> bool {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|at| now < at + SWEEP_EVERY) {
            return false;
        }
        *last = Some(now);
        true
    }
}

/// Remove the usage folders in `temp` last changed [`LEFTOVER_AFTER`] or
/// more before `now`: what a read killed with its process (the app closed
/// from the Task Manager, the computer turned off) left, with a copy of a
/// login in it. Those younger may be reads under way, in this process or
/// another. Sign-in and warm-up folders are left to
/// [`crate::signin::sweep_leftovers`].
pub fn sweep_usage_folders(temp: &Path, now: std::time::SystemTime) {
    let Ok(entries) = std::fs::read_dir(temp) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with(FOLDER_PREFIX)
        {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age >= LEFTOVER_AFTER);
        if old && entry.path().is_dir() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// [`read`] with `program` as agy, stopped after `timeout`.
pub fn read_with(program: &Path, login: &[u8], timeout: Duration) -> Result<Value, FetchError> {
    // Declared first, so it goes last: after agy has ended.
    let dir = PrivateDir::create_for(ProviderId::AntigravityCli, "usage")
        .map_err(|_| FetchError::Other("couldn't make a private folder for agy".into()))?;
    let token = token_path_in(dir.path());
    let written = token
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&token, login));
    if written.is_err() {
        return Err(FetchError::Other(
            "couldn't hand the login to agy in its private folder".into(),
        ));
    }

    let mut cmd = Command::new(program);
    cmd.args(["usage", "--json"])
        .current_dir(dir.path())
        .env_clear()
        .envs(environment(std::env::vars_os(), dir.path()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    signin::no_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|_| FetchError::Other("could not start agy".into()))?;
    let stdout = drain(child.stdout.take(), STDOUT_MOST);
    let stderr = drain(child.stderr.take(), STDERR_MOST);

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            ended => {
                signin::kill_tree(&mut child);
                let _ = child.wait();
                return Err(FetchError::Other(match ended {
                    Ok(_) => TOOK_TOO_LONG.into(),
                    Err(_) => "lost track of agy".into(),
                }));
            }
        }
    };
    let said = stdout.recv_timeout(OUTPUT_WAIT).unwrap_or_default();
    let complained = stderr.recv_timeout(OUTPUT_WAIT).unwrap_or_default();
    judge(status.success(), status.code(), &said, &complained)
}

/// What agy's run came to: its answer on exit 0, else why not. Nothing it
/// printed goes into an error.
fn judge(
    success: bool,
    code: Option<i32>,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<Value, FetchError> {
    if success {
        return serde_json::from_slice(stdout).map_err(|_| FetchError::Other(UNREADABLE.into()));
    }
    let complaint = String::from_utf8_lossy(stderr).to_lowercase();
    if complaint.contains("please sign in") {
        return Err(FetchError::Unauthorized);
    }
    if complaint.contains("unexpected argument \"usage\"") {
        return Err(FetchError::Other(TOO_OLD.into()));
    }
    Err(FetchError::Other(match code {
        Some(code) => format!("agy stopped with exit code {code}"),
        None => "agy was stopped".into(),
    }))
}

/// The environment agy runs with: `parent`'s, less [`DROPPED`] and the
/// homes, with `home` as its home and file storage for the login.
fn environment(
    parent: impl IntoIterator<Item = (OsString, OsString)>,
    home: &Path,
) -> Vec<(OsString, OsString)> {
    let mut ssh: Option<OsString> = None;
    let mut env = Vec::new();
    for (key, value) in parent {
        let upper = key.to_string_lossy().to_uppercase();
        if upper == "SSH_CONNECTION" {
            if !value.is_empty() {
                ssh = Some(value);
            }
            continue;
        }
        if upper == "HOME" || upper == "USERPROFILE" || DROPPED.contains(&upper.as_str()) {
            continue;
        }
        env.push((key, value));
    }
    env.extend([
        ("HOME".into(), home.as_os_str().to_owned()),
        ("USERPROFILE".into(), home.as_os_str().to_owned()),
        (
            "SSH_CONNECTION".into(),
            ssh.unwrap_or_else(|| LOCAL_SSH.into()),
        ),
        ("AGY_ACP_FORCE_FILE_STORAGE".into(), "1".into()),
        ("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into()),
    ]);
    env
}

/// Read `pipe` to its end on a thread of its own, keeping at most `most`
/// bytes; what was kept comes once the pipe closes.
fn drain(pipe: Option<impl Read + Send + 'static>, most: usize) -> mpsc::Receiver<Vec<u8>> {
    let (send, kept) = mpsc::channel();
    let Some(mut pipe) = pipe else {
        let _ = send.send(Vec::new());
        return kept;
    };
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let room = most.saturating_sub(out.len());
                    out.extend_from_slice(&buf[..n.min(room)]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = send.send(out);
    });
    kept
}

/// Turns at running agy: no more than `most` at once.
struct Turns {
    taken: Mutex<usize>,
    freed: Condvar,
    most: usize,
}

static TURNS: Turns = Turns::new(AT_ONCE);

impl Turns {
    const fn new(most: usize) -> Self {
        Self {
            taken: Mutex::new(0),
            freed: Condvar::new(),
            most,
        }
    }

    /// Wait for a turn; it ends when what this gives back is dropped.
    fn take(&self) -> Turn<'_> {
        let mut taken = self.taken.lock().unwrap_or_else(|e| e.into_inner());
        while *taken >= self.most {
            taken = self.freed.wait(taken).unwrap_or_else(|e| e.into_inner());
        }
        *taken += 1;
        Turn(self)
    }
}

struct Turn<'a>(&'a Turns);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut taken = self.0.taken.lock().unwrap_or_else(|e| e.into_inner());
        *taken = taken.saturating_sub(1);
        self.0.freed.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;

    /// A login shaped as agy writes it, every value made up.
    const LOGIN: &str = r#"{"token":{"access_token":"fake-access","token_type":"Bearer","refresh_token":"fake-refresh","expiry":"2099-01-01T00:00:00Z","expires_in":3599},"auth_method":"consumer","id_token_email":"a@x.com"}"#;

    const ANSWER: &str = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.5}]}]}}}"#;

    #[test]
    fn an_answer_on_exit_0_is_read_and_nothing_printed_goes_into_an_error() {
        let answer = judge(true, Some(0), ANSWER.as_bytes(), b"").unwrap();
        assert_eq!(answer["status"], "SUCCESS");

        let leaky = b"fake-secret-token a@x.com";
        let unreadable = judge(true, Some(0), leaky, b"").unwrap_err();
        assert!(matches!(&unreadable, FetchError::Other(why) if why == UNREADABLE));

        let other = judge(false, Some(3), leaky, leaky).unwrap_err();
        let FetchError::Other(why) = other else {
            panic!("a failed read");
        };
        assert_eq!(why, "agy stopped with exit code 3");
        let killed = judge(false, None, b"", leaky).unwrap_err();
        assert!(matches!(killed, FetchError::Other(why) if why == "agy was stopped"));
    }

    #[test]
    fn agy_asking_to_sign_in_is_a_login_no_longer_accepted() {
        for said in [
            "Error: Please sign in to use Antigravity.\n",
            "please sign in\n",
            "PLEASE SIGN IN",
        ] {
            assert!(
                matches!(
                    judge(false, Some(1), b"", said.as_bytes()),
                    Err(FetchError::Unauthorized)
                ),
                "{said}"
            );
        }
        // only when agy failed: a successful answer is read as one
        assert!(judge(true, Some(0), ANSWER.as_bytes(), b"please sign in").is_ok());
    }

    #[test]
    fn an_agy_without_usage_says_to_update_it() {
        let said = b"error: unexpected argument \"usage\" found\n\nUsage: agy [OPTIONS]\n";
        assert!(matches!(
            judge(false, Some(2), b"", said),
            Err(FetchError::Other(why)) if why == TOO_OLD
        ));
    }

    fn env_of(parent: &[(&str, &str)], home: &Path) -> Vec<(String, String)> {
        let parent = parent
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        environment(parent, home)
            .into_iter()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn agy_runs_with_its_private_home_and_without_another_login_or_project() {
        let home = Path::new("/tmp/pitstop-usage-1");
        let mut parent: Vec<(&str, &str)> = DROPPED.iter().map(|k| (*k, "fake")).collect();
        parent.extend([
            ("gemini_api_key", "fake-lower"),
            ("Google_Cloud_Project", "fake-mixed"),
            ("HOME", "/home/real"),
            ("UserProfile", "C:\\Users\\real"),
            ("PATH", "/bin"),
            ("LANG", "en_US.UTF-8"),
        ]);
        let env = env_of(&parent, home);
        let home = home.to_string_lossy().into_owned();
        let expected: Vec<(String, String)> = [
            ("PATH", "/bin"),
            ("LANG", "en_US.UTF-8"),
            ("HOME", home.as_str()),
            ("USERPROFILE", home.as_str()),
            ("SSH_CONNECTION", LOCAL_SSH),
            ("AGY_ACP_FORCE_FILE_STORAGE", "1"),
            ("AGY_CLI_DISABLE_AUTO_UPDATE", "true"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        assert_eq!(env, expected);
    }

    #[test]
    fn an_ssh_connection_already_set_is_kept_and_an_empty_one_is_not() {
        let home = Path::new("/tmp/pitstop-usage-2");
        let ssh = |parent: &[(&str, &str)]| {
            env_of(parent, home)
                .into_iter()
                .filter(|(k, _)| k == "SSH_CONNECTION")
                .map(|(_, v)| v)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ssh(&[("SSH_CONNECTION", "10.0.0.1 22 10.0.0.2 22")]),
            ["10.0.0.1 22 10.0.0.2 22"]
        );
        assert_eq!(ssh(&[("ssh_connection", "")]), [LOCAL_SSH]);
        assert_eq!(ssh(&[]), [LOCAL_SSH]);
    }

    /// A clock a test moves by hand.
    struct Clock(std::cell::Cell<Instant>);

    impl Clock {
        fn now(&self) -> Instant {
            self.0.get()
        }
        fn pass(&self, by: Duration) {
            self.0.set(self.0.get() + by);
        }
    }

    #[test]
    fn after_agy_took_too_long_it_is_not_run_again_for_a_while() {
        let pause = Pause::new();
        let clock = Clock(std::cell::Cell::new(Instant::now()));
        let runs = std::cell::Cell::new(0);
        let read = |answer: Result<Value, FetchError>| {
            pause.gate(&|| clock.now(), || {
                runs.set(runs.get() + 1);
                answer
            })
        };
        let slow = || Err(FetchError::Other(TOOK_TOO_LONG.into()));
        let fine = || Ok(serde_json::json!({"status": "SUCCESS"}));

        // a read that worked starts no pause
        assert!(read(fine()).is_ok());
        assert!(read(fine()).is_ok());
        assert_eq!(runs.get(), 2);
        // one that took too long does: agy isn't run, the answer is the same at once
        assert!(read(slow()).is_err());
        assert_eq!(runs.get(), 3);
        clock.pass(PAUSE_AFTER_TIMEOUT - Duration::from_secs(1));
        assert!(matches!(read(fine()), Err(FetchError::Other(why)) if why == TOOK_TOO_LONG));
        assert_eq!(runs.get(), 3, "agy ran during the pause");
        // once the pause is over, agy runs again
        clock.pass(Duration::from_secs(1));
        assert!(read(fine()).is_ok());
        assert_eq!(runs.get(), 4);
        // other failures start no pause
        assert!(read(Err(FetchError::Unauthorized)).is_err());
        assert!(read(Err(FetchError::Other(TOO_OLD.into()))).is_err());
        assert!(read(fine()).is_ok());
        assert_eq!(runs.get(), 7);
        assert_eq!(PAUSE_AFTER_TIMEOUT, Duration::from_secs(600));
        assert_eq!(TIMEOUT, Duration::from_secs(15));
    }

    #[test]
    fn usage_folders_left_over_are_removed_once_a_few_minutes_old() {
        let temp = tempfile::tempdir().unwrap();
        let made = std::time::SystemTime::now();
        for name in [
            "pitstop-usage-1a2b",
            "pitstop-signin-1a2b",
            "pitstop-warm-1a2b",
            "other",
        ] {
            let dir = temp.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("antigravity-oauth-token"), "fake").unwrap();
        }
        // a file of that name is not a folder of ours
        std::fs::write(temp.path().join("pitstop-usage-file"), "fake").unwrap();
        let left = || {
            let mut names: Vec<String> = std::fs::read_dir(temp.path())
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        let all = left();

        // younger than five minutes: may be a read under way
        sweep_usage_folders(temp.path(), made + Duration::from_secs(4 * 60));
        assert_eq!(left(), all);
        sweep_usage_folders(temp.path(), made + Duration::from_secs(6 * 60));
        assert_eq!(
            left(),
            [
                "other",
                "pitstop-signin-1a2b",
                "pitstop-usage-file",
                "pitstop-warm-1a2b"
            ]
        );
    }

    /// A pipe whose reads are each a step: data, an interruption, or the end.
    struct Steps(Vec<std::io::Result<&'static [u8]>>);

    impl Read for Steps {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0.is_empty() {
                return Ok(0);
            }
            let step = self.0.remove(0)?;
            buf[..step.len()].copy_from_slice(step);
            Ok(step.len())
        }
    }

    #[test]
    fn an_interrupted_read_of_agys_output_goes_on_and_any_other_error_ends_it() {
        use std::io::{Error, ErrorKind};
        let interrupted = Steps(vec![
            Ok(b"{\"sta"),
            Err(Error::from(ErrorKind::Interrupted)),
            Ok(b"tus\"}"),
        ]);
        let kept = drain(Some(interrupted), 1024).recv().unwrap();
        assert_eq!(kept, b"{\"status\"}");
        let broken = Steps(vec![
            Ok(b"part"),
            Err(Error::from(ErrorKind::BrokenPipe)),
            Ok(b"never"),
        ]);
        assert_eq!(drain(Some(broken), 1024).recv().unwrap(), b"part");
        // and no more than asked for is kept
        let long = Steps(vec![Ok(b"0123456789")]);
        assert_eq!(drain(Some(long), 4).recv().unwrap(), b"0123");
    }

    #[test]
    fn an_agy_not_found_is_not_looked_for_again_for_a_while() {
        let lookups = Lookups::new();
        let start = Instant::now();
        let looks = std::cell::Cell::new(0);
        let miss = || {
            looks.set(looks.get() + 1);
            None
        };
        assert_eq!(lookups.find(start, miss), None);
        // Reads of the other accounts, and the next rounds: no second look.
        let soon = start + LOOK_AGAIN_AFTER - Duration::from_secs(1);
        assert_eq!(lookups.find(soon, miss), None);
        assert_eq!(looks.get(), 1);

        // Looked for again once the while is over, and found from then on.
        let later = start + LOOK_AGAIN_AFTER;
        let agy = PathBuf::from("agy");
        assert_eq!(lookups.find(later, || Some(agy.clone())), Some(agy.clone()));
        assert_eq!(lookups.find(later, || Some(agy.clone())), Some(agy));
        // A miss after a find starts the wait anew.
        assert_eq!(lookups.find(later, miss), None);
        assert_eq!(lookups.find(later + Duration::from_secs(1), miss), None);
        assert_eq!(looks.get(), 2);
    }

    #[test]
    fn the_sweep_runs_at_most_once_every_few_minutes() {
        let sweeps = SweepTimes::new();
        let start = Instant::now();
        assert!(sweeps.due(start));
        assert!(!sweeps.due(start + Duration::from_secs(60)));
        assert!(sweeps.due(start + SWEEP_EVERY));
        assert!(!sweeps.due(start + SWEEP_EVERY + Duration::from_secs(1)));
    }

    #[test]
    fn no_more_than_the_turns_there_are_run_at_once() {
        let turns = Arc::new(Turns::new(1));
        let first = turns.take();
        let (started, waited) = mpsc::channel();
        let other = Arc::clone(&turns);
        let second = std::thread::spawn(move || {
            let _turn = other.take();
            started.send(()).unwrap();
        });
        // the second waits while the first holds the only turn
        assert!(waited.recv_timeout(Duration::from_millis(300)).is_err());
        drop(first);
        waited.recv_timeout(Duration::from_secs(5)).unwrap();
        second.join().unwrap();
    }

    // ---- a made-up agy, a script in place of the program

    /// A script standing in for agy, named `name`: each case its own file,
    /// since Linux refuses to run a script being rewritten ("Text file busy").
    fn fake_agy(dir: &Path, name: &str, body_windows: &str, body_unix: &str) -> PathBuf {
        if cfg!(windows) {
            let path = dir.join(format!("{name}.cmd"));
            std::fs::write(&path, format!("@echo off\r\n{body_windows}\r\n")).unwrap();
            path
        } else {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body_unix}\n")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            path
        }
    }

    fn noted(out: &Path, name: &str) -> String {
        std::fs::read_to_string(out.join(name))
            .unwrap_or_default()
            .trim()
            .to_owned()
    }

    #[test]
    fn a_read_hands_agy_the_login_in_a_private_home_that_is_gone_after() {
        let out = tempfile::tempdir().unwrap();
        let o = out.path().display();
        let agy = fake_agy(
            out.path(),
            "agy-answers",
            &format!(
                "copy /y \"%USERPROFILE%\\.gemini\\antigravity-cli\\antigravity-oauth-token\" \"{o}\\seen-token\" >nul\r\n\
                 >\"{o}\\seen-home\" echo %USERPROFILE%\r\n\
                 >\"{o}\\seen-unix-home\" echo %HOME%\r\n\
                 >\"{o}\\seen-cwd\" cd\r\n\
                 >\"{o}\\seen-env\" echo %AGY_ACP_FORCE_FILE_STORAGE% %AGY_CLI_DISABLE_AUTO_UPDATE% %*\r\n\
                 echo {ANSWER}"
            ),
            &format!(
                "cp \"$HOME/.gemini/antigravity-cli/antigravity-oauth-token\" \"{o}/seen-token\"\n\
                 printf '%s' \"$HOME\" > \"{o}/seen-home\"\n\
                 printf '%s' \"$HOME\" > \"{o}/seen-unix-home\"\n\
                 pwd > \"{o}/seen-cwd\"\n\
                 printf '%s %s %s' \"$AGY_ACP_FORCE_FILE_STORAGE\" \"$AGY_CLI_DISABLE_AUTO_UPDATE\" \"$*\" > \"{o}/seen-env\"\n\
                 printf '%s' '{ANSWER}'"
            ),
        );
        let answer = read_with(&agy, LOGIN.as_bytes(), Duration::from_secs(20)).unwrap();
        assert_eq!(answer["status"], "SUCCESS");

        // the login went in verbatim, where agy looks for it
        assert_eq!(
            std::fs::read(out.path().join("seen-token")).unwrap(),
            LOGIN.as_bytes()
        );
        let home = noted(out.path(), "seen-home");
        assert!(home.contains("pitstop-usage-"), "{home}");
        assert_eq!(noted(out.path(), "seen-unix-home"), home);
        assert_eq!(
            noted(out.path(), "seen-cwd").to_lowercase(),
            home.to_lowercase()
        );
        assert_eq!(noted(out.path(), "seen-env"), "1 true usage --json");
        // and the private home, login and all, is gone
        assert!(!Path::new(&home).exists(), "{home} left behind");
    }

    #[test]
    fn a_failed_read_is_told_apart_and_leaves_no_home_behind() {
        let out = tempfile::tempdir().unwrap();
        let o = out.path().display();
        type Expected = fn(&FetchError) -> bool;
        let cases: [(&str, &str, Expected); 3] = [
            ("Error: Please sign in to continue", "1", |e| {
                matches!(e, FetchError::Unauthorized)
            }),
            (
                "error: unexpected argument \"usage\" found",
                "2",
                |e| matches!(e, FetchError::Other(why) if why == TOO_OLD),
            ),
            (
                "boom fake-secret-token a@x.com",
                "3",
                |e| matches!(e, FetchError::Other(why) if why == "agy stopped with exit code 3"),
            ),
        ];
        for (said, code, expected) in cases {
            let agy = fake_agy(
                out.path(),
                &format!("agy-exits-{code}"),
                &format!(
                    ">\"{o}\\seen-home\" echo %USERPROFILE%\r\n>&2 echo {said}\r\nexit /b {code}"
                ),
                &format!(
                    "printf '%s' \"$HOME\" > \"{o}/seen-home\"\necho '{said}' >&2\nexit {code}"
                ),
            );
            let error = read_with(&agy, LOGIN.as_bytes(), Duration::from_secs(20)).unwrap_err();
            assert!(expected(&error), "{said}: {error:?}");
            let home = noted(out.path(), "seen-home");
            assert!(home.contains("pitstop-usage-"), "{home}");
            assert!(!Path::new(&home).exists(), "{home} left behind");
        }
    }

    #[test]
    fn an_agy_that_does_not_answer_in_time_is_stopped_and_its_home_removed() {
        let out = tempfile::tempdir().unwrap();
        let o = out.path().display();
        let agy = fake_agy(
            out.path(),
            "agy-hangs",
            &format!(">\"{o}\\seen-home\" echo %USERPROFILE%\r\nping -n 30 127.0.0.1 >nul\r\necho {ANSWER}"),
            &format!("printf '%s' \"$HOME\" > \"{o}/seen-home\"\nsleep 30\nprintf '%s' '{ANSWER}'"),
        );
        let started = Instant::now();
        let error = read_with(&agy, LOGIN.as_bytes(), Duration::from_secs(2)).unwrap_err();
        assert!(
            matches!(&error, FetchError::Other(why) if why == TOOK_TOO_LONG),
            "{error:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(20));
        let home = noted(out.path(), "seen-home");
        assert!(home.contains("pitstop-usage-"), "{home}");
        assert!(!Path::new(&home).exists(), "{home} left behind");
    }

    #[test]
    fn a_program_that_cannot_start_is_a_failed_read() {
        let error = read_with(
            Path::new("/nowhere/agy-that-is-not-there"),
            LOGIN.as_bytes(),
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(matches!(error, FetchError::Other(why) if why == "could not start agy"));
    }
}
