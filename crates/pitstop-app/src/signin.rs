//! A private sign-in run from the window: one at a time, watched on a
//! thread that tells the window what the tool says through `sign-in` events.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pitstop_core::activity;
use pitstop_core::signin::{self, Progress, Session};
use pitstop_core::ProviderId;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_opener::OpenerExt;

use crate::app::{self, AppState};
use crate::model::UiError;
use crate::pacing::Ask;

/// How long a sign-in may wait for the browser before it is given up.
const GIVE_UP_AFTER: Duration = Duration::from_secs(15 * 60);

pub struct SignInJob {
    provider: ProviderId,
    session: Arc<Mutex<Option<Session>>>,
    url: Arc<Mutex<Option<String>>>,
    /// A code was handed to the tool.
    code_sent: Arc<AtomicBool>,
}

impl SignInJob {
    /// The sign-in page the tool printed, for the Open button.
    pub fn url(&self) -> Option<String> {
        self.url.lock().ok()?.clone()
    }

    pub fn send_code(&self, code: &str) -> Result<(), UiError> {
        let mut session = self.session.lock().map_err(|_| gone())?;
        let session = session.as_mut().ok_or_else(gone)?;
        session.send_code(code).map_err(|e| UiError::from(&e))?;
        self.code_sent.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Stop the tool; the watcher reports the sign-in as cancelled.
    pub fn cancel(&self) {
        if let Ok(mut session) = self.session.lock() {
            session.take();
        }
    }

    fn running(&self) -> bool {
        self.session.lock().map(|s| s.is_some()).unwrap_or(false)
    }
}

fn gone() -> UiError {
    UiError::new("signIn", "The sign-in is no longer running.")
}

fn busy() -> UiError {
    UiError::new("signInRunning", "Another sign-in is already running.")
}

/// The sign-in page to open for the person, once: when `now` first names it,
/// for a tool that opens no browser itself. agy (Antigravity as T3 Code runs
/// it) only prints the address; Claude Code and Codex open the browser.
fn page_to_open<'a>(provider: ProviderId, before: &Progress, now: &'a Progress) -> Option<&'a str> {
    if provider != ProviderId::AntigravityCli || before.url.is_some() {
        return None;
    }
    now.url.as_deref().filter(|u| u.starts_with("https://"))
}

const DID_NOT_FINISH: &str = "The sign-in did not finish.";

/// The last line with words in it.
fn last_line(output: &str) -> Option<&str> {
    output.lines().rev().map(str::trim).find(|l| !l.is_empty())
}

/// Why a sign-in whose tool stopped without a login failed: `output` is all
/// the tool printed, `since_code` what it printed after the code. agy ends
/// on any failure after a code and never asks again (agy 1.5.25), so the
/// sign-in has to start over; its answer to the code tells a code Google
/// refused from Google out of reach. Only that answer is read, never the
/// address and prompt printed before it.
fn stopped(provider: ProviderId, code_sent: bool, output: &str, since_code: &str) -> UiError {
    if provider == ProviderId::AntigravityCli && code_sent {
        let Some(why) = agy_reason(since_code).or_else(|| last_line(since_code)) else {
            return UiError::new("signInStopped", DID_NOT_FINISH);
        };
        // As measured: a wrong, used or cut-short code, or one from another
        // sign-in, gets `token exchange failed: oauth2: "invalid_grant" …`.
        let code = if why.contains("invalid_grant") {
            "signInCodeRefused"
        } else if unreachable(why) {
            "signInNetwork"
        } else {
            "signInStopped"
        };
        return UiError::new(code, shown(why));
    }
    UiError::new("signIn", last_line(output).unwrap_or(DID_NOT_FINISH))
}

/// The activity log's line for a sign-in that failed before it gave a
/// login: its code only, as the log keeps no error's own words.
fn failed_entry(what: &str, provider: ProviderId, name: &str, error: &UiError) -> activity::Entry {
    activity::Entry::new(app::now(), what, activity::By::App)
        .provider(provider)
        .account(name)
        .result(error.code)
}

/// A tool's words as the window shows them: any address without what
/// follows its `?` (a pasted address carries the code), and not too long.
fn shown(why: &str) -> String {
    const MOST: usize = 300;
    let mut out = String::with_capacity(why.len().min(MOST));
    let mut rest = why;
    while let Some(at) = rest.find("http") {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        let end = from
            .find(|c: char| c.is_whitespace() || c == '"')
            .unwrap_or(from.len());
        let address = &from[..end];
        out.push_str(address.split('?').next().unwrap_or(address));
        rest = &from[end..];
    }
    out.push_str(rest);
    if out.chars().count() > MOST {
        out = out.chars().take(MOST).collect::<String>() + "…";
    }
    out
}

/// agy's own words for why it stopped: after `couldn't log in:` (`token
/// exchange failed: …`) or `login cancelled:` (nothing was entered).
fn agy_reason(output: &str) -> Option<&str> {
    output.lines().rev().map(str::trim).find_map(|line| {
        ["couldn't log in:", "login cancelled:"]
            .iter()
            .find_map(|start| line.strip_prefix(start))
            .map(str::trim)
            .filter(|why| !why.is_empty())
    })
}

/// Whether Go's network errors say Google couldn't be reached at all, as
/// agy put it when the name led nowhere: `Post "https://oauth2.googleapis.
/// com/token": dial tcp 10.0.0.1:443: connectex: A connection attempt
/// failed …`.
fn unreachable(why: &str) -> bool {
    [
        "dial tcp",
        "connectex",
        "no such host",
        "i/o timeout",
        "connection refused",
        "connection reset",
        "TLS handshake",
        "proxyconnect",
        "context deadline exceeded",
        "Client.Timeout",
        // HTTPS looked into on the way (antivirus, a company proxy)
        "x509:",
        "certificate",
    ]
    .iter()
    .any(|sign| why.contains(sign))
}

/// Whether a sign-in to `provider` is running: Antigravity IDE's runs as a
/// window of Antigravity IDE itself, which closing it would close too.
pub fn running_for(app: &AppHandle, provider: ProviderId) -> bool {
    let state = app.state::<AppState>();
    let job = state.sign_in.lock();
    job.is_ok_and(|job| {
        job.as_ref()
            .is_some_and(|job| job.provider == provider && job.running())
    })
}

/// Whether a sign-in is running, to any tool: an update waits for it.
pub fn any_running(app: &AppHandle) -> bool {
    let state = app.state::<AppState>();
    let job = state.sign_in.lock();
    job.is_ok_and(|job| job.as_ref().is_some_and(SignInJob::running))
}

/// Stop the sign-in that is running, if any; its watcher reports it cancelled.
pub fn cancel(app: &AppHandle) {
    let state = app.state::<AppState>();
    let job = state.sign_in.lock();
    if let Ok(job) = job {
        if let Some(job) = job.as_ref() {
            job.cancel();
        }
    };
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct SignInEvent {
    /// `running`, `done`, `failed` or `cancelled`.
    phase: &'static str,
    provider: &'static str,
    name: String,
    again: bool,
    url: Option<String>,
    wants_code: bool,
    refused_code: bool,
    error: Option<UiError>,
}

/// Start `provider`'s sign-in for the account `name`: a new account, or
/// `again` for one whose parked login no longer works.
pub fn start(
    app: &AppHandle,
    provider: ProviderId,
    name: String,
    again: bool,
) -> Result<(), UiError> {
    let state = app.state::<AppState>();
    if state
        .sign_in
        .lock()
        .map_err(|_| gone())?
        .as_ref()
        .is_some_and(SignInJob::running)
    {
        return Err(busy());
    }

    // Refuse a name before anyone signs in, not after.
    let engine = app::engine();
    if again {
        let known = engine
            .state()
            .map_err(|e| UiError::from(&e))?
            .accounts
            .iter()
            .any(|a| a.provider == provider && a.name == name);
        if !known {
            return Err(UiError::from(&pitstop_core::Error::UnknownAccount(name)));
        }
    } else {
        engine
            .check_new_name(provider, &name)
            .map_err(|e| UiError::from(&e))?;
    }

    // Started without holding the slot: finding the tool can take seconds.
    let session = Session::start(provider, &app::real_home()).map_err(|e| UiError::from(&e))?;
    let mut slot = state.sign_in.lock().map_err(|_| gone())?;
    if slot.as_ref().is_some_and(SignInJob::running) {
        // Another one started meanwhile; dropping this one stops its tool.
        return Err(busy());
    }
    let job = SignInJob {
        provider,
        session: Arc::new(Mutex::new(Some(session))),
        url: Arc::new(Mutex::new(None)),
        code_sent: Arc::new(AtomicBool::new(false)),
    };
    let shared = Shared {
        session: Arc::clone(&job.session),
        url: Arc::clone(&job.url),
        code_sent: Arc::clone(&job.code_sent),
    };
    *slot = Some(job);
    drop(slot);

    let app = app.clone();
    std::thread::spawn(move || watch(&app, shared, provider, name, again));
    Ok(())
}

/// What the watcher shares with the job the window talks to.
struct Shared {
    session: Arc<Mutex<Option<Session>>>,
    url: Arc<Mutex<Option<String>>>,
    code_sent: Arc<AtomicBool>,
}

fn watch(app: &AppHandle, shared: Shared, provider: ProviderId, name: String, again: bool) {
    let Shared {
        session,
        url,
        code_sent,
    } = shared;
    let event = |phase, progress: &Progress, error: Option<UiError>| SignInEvent {
        phase,
        provider: provider.as_str(),
        name: name.clone(),
        again,
        url: progress.url.clone(),
        wants_code: progress.wants_code,
        refused_code: progress.refused_code,
        error,
    };
    let started = Instant::now();
    let mut said = Progress::default();
    let _ = app.emit("sign-in", event("running", &said, None));

    let outcome = loop {
        std::thread::sleep(Duration::from_millis(250));
        let Ok(mut guard) = session.lock() else {
            break Err(gone());
        };
        let Some(running) = guard.as_mut() else {
            let _ = app.emit("sign-in", event("cancelled", &said, None));
            return;
        };
        let progress = running.progress();
        if progress != said {
            if let Some(page) = page_to_open(provider, &said, &progress) {
                // Off the session's lock. Failing to open leaves the address
                // in the window, to open or copy.
                let (app, page) = (app.clone(), page.to_owned());
                std::thread::spawn(move || {
                    let _ = app.opener().open_url(page, None::<&str>);
                });
            }
            said = progress;
            if let Ok(mut url) = url.lock() {
                url.clone_from(&said.url);
            }
            let _ = app.emit("sign-in", event("running", &said, None));
        }
        match running.try_finish() {
            Ok(None) if started.elapsed() < GIVE_UP_AFTER => continue,
            Ok(None) => {
                guard.take();
                break Err(UiError::new(
                    "signInTimedOut",
                    "The sign-in waited too long for the browser and was stopped.",
                ));
            }
            Ok(Some(true)) => {
                let login = signin::take_login(&app::host(), provider, running.dir());
                // Dropping the session deletes its directory.
                guard.take();
                break login.map_err(|e| UiError::from(&e));
            }
            Ok(Some(false)) => {
                let (output, since_code) = (running.output(), running.output_since_code());
                guard.take();
                break Err(stopped(
                    provider,
                    code_sent.load(Ordering::SeqCst),
                    &output,
                    &since_code,
                ));
            }
            Err(e) => {
                guard.take();
                break Err(UiError::from(&e));
            }
        }
    };

    let what = if again {
        activity::verb::SIGN_IN_AGAIN
    } else {
        activity::verb::SIGN_IN
    };
    if let Err(error) = &outcome {
        // In the log by its code (never the tool's own words), to tell
        // later a refused code from Google out of reach.
        app::log(&app::host(), failed_entry(what, provider, &name, error));
    }
    let result = outcome.and_then(|login| {
        let state = app.state::<AppState>();
        let _op = state.ops.lock();
        let engine = app::engine();
        let parked = if again {
            engine
                .sign_in_again(&name, Some(provider), &login)
                .map(|_| ())
        } else {
            engine.add_signed_in(provider, &name, &login).map(|_| ())
        };
        // No answer still to come was made with this login.
        match &parked {
            Ok(()) if again => app::signed_in_again(app, provider, &name),
            Ok(()) => app::forget_usage(app, provider, &name),
            Err(_) => {}
        }
        app::log(
            &app::host(),
            activity::Entry::new(app::now(), what, activity::By::App)
                .provider(provider)
                .account(&name)
                .outcome(&parked),
        );
        parked.map_err(|e| UiError::from(&e))
    });
    match result {
        Ok(()) => {
            let _ = app.emit("sign-in", event("done", &said, None));
            app::refresh(app);
            app::ask(app, Ask::Tick);
        }
        Err(error) => {
            let _ = app.emit("sign-in", event("failed", &said, Some(error)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOGLE: &str = "https://accounts.google.com/o/oauth2/auth?client_id=made-up&state=s";

    fn said(url: Option<&str>) -> Progress {
        Progress {
            url: url.map(str::to_owned),
            wants_code: url.is_some(),
            refused_code: false,
        }
    }

    #[test]
    fn agy_s_page_is_opened_once_when_it_first_names_it() {
        let p = ProviderId::AntigravityCli;
        assert_eq!(page_to_open(p, &said(None), &said(None)), None);
        assert_eq!(
            page_to_open(p, &said(None), &said(Some(GOOGLE))),
            Some(GOOGLE)
        );
        // Named already: not opened again on later news.
        assert_eq!(
            page_to_open(p, &said(Some(GOOGLE)), &said(Some(GOOGLE))),
            None
        );
        // Nothing but a web page is opened.
        assert_eq!(
            page_to_open(p, &said(None), &said(Some("file:///c:/x"))),
            None
        );
    }

    #[test]
    fn tools_that_open_the_browser_themselves_are_left_to_it() {
        for p in [
            ProviderId::ClaudeCode,
            ProviderId::Codex,
            ProviderId::Cursor,
        ] {
            assert_eq!(
                page_to_open(p, &said(None), &said(Some(GOOGLE))),
                None,
                "{p}"
            );
        }
    }

    /// What agy 1.5.25 printed before the code was sent, address cut short.
    const AGY_ASKED: &str = "Open this link in a browser to log in with Google:\n\n  \
        https://accounts.google.com/o/oauth2/auth?access_type=offline&state=s\n\n\
        Then paste the authorization code, or the full URL of the page you land on, and press Enter:\n\n";

    /// agy stopped after a code, having answered it with `answer`.
    fn agy_stopped(answer: &str) -> UiError {
        let answer = format!("{answer}\n");
        stopped(
            ProviderId::AntigravityCli,
            true,
            &format!("{AGY_ASKED}{answer}"),
            &answer,
        )
    }

    #[test]
    fn a_code_google_refuses_is_told_apart_with_agys_words() {
        // As agy 1.5.25 said for a made-up code and for a whole address.
        let error = agy_stopped(
            r#"couldn't log in: token exchange failed: oauth2: "invalid_grant" "Bad Request""#,
        );
        assert_eq!(
            (error.code, error.message.as_str()),
            (
                "signInCodeRefused",
                r#"token exchange failed: oauth2: "invalid_grant" "Bad Request""#
            )
        );
    }

    #[test]
    fn google_out_of_reach_is_not_blamed_on_the_code() {
        // As agy 1.5.25 said where the name led to an address that answered nothing.
        let why = r#"token exchange failed: Post "https://oauth2.googleapis.com/token": dial tcp 10.0.0.1:443: connectex: A connection attempt failed because the connected party did not properly respond after a period of time."#;
        let error = agy_stopped(&format!("couldn't log in: {why}"));
        assert_eq!((error.code, error.message.as_str()), ("signInNetwork", why));
        for why in [
            "token exchange failed: Post \"https://oauth2.googleapis.com/token\": dial tcp: lookup oauth2.googleapis.com: no such host",
            "token exchange failed: Post \"https://oauth2.googleapis.com/token\": net/http: TLS handshake timeout",
            "token exchange failed: Post \"https://oauth2.googleapis.com/token\": tls: failed to verify certificate: x509: certificate signed by unknown authority",
        ] {
            assert_eq!(agy_stopped(&format!("couldn't log in: {why}")).code, "signInNetwork", "{why}");
        }
    }

    #[test]
    fn any_other_stop_after_a_code_says_agys_own_words() {
        let blank = agy_stopped("login cancelled: no authorization code was entered");
        assert_eq!(
            (blank.code, blank.message.as_str()),
            ("signInStopped", "no authorization code was entered")
        );
        // Words agy has not been seen to say: its last line.
        let other = agy_stopped("something new went wrong");
        assert_eq!(
            (other.code, other.message.as_str()),
            ("signInStopped", "something new went wrong")
        );
    }

    #[test]
    fn agys_address_and_prompt_are_never_taken_for_its_answer() {
        // It ended after the code without a word.
        let silent = stopped(ProviderId::AntigravityCli, true, AGY_ASKED, "\n");
        assert_eq!(
            (silent.code, silent.message.as_str()),
            ("signInStopped", "The sign-in did not finish.")
        );
        assert!(!silent.message.contains("accounts.google.com"));
    }

    #[test]
    fn an_address_in_agys_words_is_shown_without_what_follows_its_question_mark() {
        let error = agy_stopped(
            "couldn't log in: parse \"https://antigravity.google/oauth-callback?code=4/0Ab&state=s\": invalid",
        );
        assert_eq!(
            error.message,
            "parse \"https://antigravity.google/oauth-callback\": invalid"
        );
        let long = agy_stopped(&format!("couldn't log in: {}", "x".repeat(500)));
        assert_eq!(long.message.chars().count(), 301);
    }

    #[test]
    fn a_failed_sign_in_is_logged_by_its_code_only() {
        let error = agy_stopped(
            r#"couldn't log in: token exchange failed: oauth2: "invalid_grant" "Bad Request""#,
        );
        let entry = failed_entry(
            activity::verb::SIGN_IN,
            ProviderId::AntigravityCli,
            "ben2",
            &error,
        );
        assert_eq!(entry.result, "signInCodeRefused");
        assert_eq!(entry.account.as_deref(), Some("ben2"));
        assert_eq!(entry.provider.as_deref(), Some("antigravity-cli"));
        assert_eq!(entry.detail, None);
    }

    #[test]
    fn a_tool_stopping_otherwise_says_its_last_words() {
        let said = "starting\nno network\n\n";
        let before_code = stopped(ProviderId::AntigravityCli, false, said, "");
        assert_eq!(
            (before_code.code, before_code.message.as_str()),
            ("signIn", "no network")
        );
        let claude = stopped(
            ProviderId::ClaudeCode,
            true,
            "Invalid code\n",
            "Invalid code\n",
        );
        assert_eq!(
            (claude.code, claude.message.as_str()),
            ("signIn", "Invalid code")
        );
        assert_eq!(
            stopped(ProviderId::Codex, false, "", "").message,
            "The sign-in did not finish."
        );
    }
}
