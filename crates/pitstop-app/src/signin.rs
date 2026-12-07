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

/// Why a sign-in whose tool stopped without a login failed. agy ends on a
/// code it doesn't take and never asks again (agy 1.5.25), so after a code
/// that is the reason, and the sign-in has to start over.
fn stopped(provider: ProviderId, code_sent: bool, output: &str) -> UiError {
    if provider == ProviderId::AntigravityCli && code_sent {
        return UiError::new(
            "signInCodeRefused",
            "Antigravity didn't accept that code, or couldn't finish the sign-in, so it stopped. Start it again and paste the code Google shows.",
        );
    }
    let last = output
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("The sign-in did not finish.");
    UiError::new("signIn", last)
}

/// Whether a sign-in to `provider` is running: Antigravity's runs as a
/// window of Antigravity itself, which closing Antigravity would close too.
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
                let output = running.output();
                guard.take();
                break Err(stopped(provider, code_sent.load(Ordering::SeqCst), &output));
            }
            Err(e) => {
                guard.take();
                break Err(UiError::from(&e));
            }
        }
    };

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
        let what = if again {
            activity::verb::SIGN_IN_AGAIN
        } else {
            activity::verb::SIGN_IN
        };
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
            app::read_usage_now(app);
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

    #[test]
    fn agy_stopping_after_a_code_means_the_code_was_not_taken() {
        let error = stopped(ProviderId::AntigravityCli, true, "error: invalid_grant\n");
        assert_eq!(error.code, "signInCodeRefused");
        assert!(!error.message.contains("invalid_grant"));
    }

    #[test]
    fn a_tool_stopping_otherwise_says_its_last_words() {
        let before_code = stopped(
            ProviderId::AntigravityCli,
            false,
            "starting\nno network\n\n",
        );
        assert_eq!(
            (before_code.code, before_code.message.as_str()),
            ("signIn", "no network")
        );
        let claude = stopped(ProviderId::ClaudeCode, true, "Invalid code\n");
        assert_eq!(
            (claude.code, claude.message.as_str()),
            ("signIn", "Invalid code")
        );
        assert_eq!(
            stopped(ProviderId::Codex, false, "").message,
            "The sign-in did not finish."
        );
    }
}
