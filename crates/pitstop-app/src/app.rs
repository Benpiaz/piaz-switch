//! The app's running state: what is known of the accounts' usage, the passes
//! that read it, the snapshot built from it, and the one place that rebuilds
//! both the window and the tray menu.

use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use pitstop_core::activity::{self, verb, By, Entry};
use pitstop_core::engine::Renewal;
use pitstop_core::live::Live;
use pitstop_core::usage::Http;
use pitstop_core::{claude_live, signin, usage_cache, Engine, ProviderId, RealHost, State};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_notification::NotificationExt;

use crate::duty::{self, WarmStanding};
use crate::i18n::Lang;
use crate::model::{self, Snapshot, WarmState};
use crate::notified::Notified;
use crate::pacing::{Account, AccountId, Ask};
use crate::toast::{self, Act};
use crate::tracker::{Answer, Tracker};
use crate::{settings, warm};

/// How often the app looks whether a warm-up, switch or notice is due.
const DUTIES_EVERY: Duration = Duration::from_secs(60);
/// How often it looks whether any account's usage is due to be asked for.
/// Judged by the clock on the wall each time: a longer sleep would not count
/// the time a Mac spends asleep.
const TICK_EVERY: Duration = Duration::from_secs(15);
/// The pause between showing one answer of a pass and those that came since.
const SHOW_EVERY: Duration = Duration::from_millis(250);

#[derive(Default)]
pub struct AppState {
    inner: Mutex<Inner>,
    /// One change at a time: a switch from the menu and one from the window
    /// never interleave.
    pub ops: Mutex<()>,
    pub sign_in: Mutex<Option<crate::signin::SignInJob>>,
    /// A round of duties is under way; another is not started over it.
    duties: AtomicBool,
    automatic: Mutex<Automatic>,
}

impl AppState {
    /// `ops`, unless a change is under way. A pass takes it only so: a warm-up
    /// holds it for minutes, and no account would be read until it is over.
    #[must_use = "it is held only as long as this is"]
    fn ops_if_free(&self) -> Option<MutexGuard<'_, ()>> {
        match self.ops.try_lock() {
            Ok(op) => Some(op),
            Err(TryLockError::WouldBlock) => None,
            // Let go by a panic: it guards no state that could be left halfway.
            Err(TryLockError::Poisoned(op)) => Some(op.into_inner()),
        }
    }

    /// Do `work`; a panic in it stops only that, and leaves the state fit to
    /// use.
    fn guarded(&self, work: impl FnOnce()) {
        if catch_unwind(AssertUnwindSafe(work)).is_err() {
            self.inner.clear_poison();
        }
    }

    /// Make the pass that was started, with `make`. However that ends, a
    /// panic included, the pass is over and the next one may start: what was
    /// asked for meanwhile.
    #[must_use = "what was asked for meanwhile is still to be asked"]
    fn pass(&self, make: impl FnOnce()) -> Option<Ask> {
        self.guarded(make);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.tracker.ended()
    }

    /// Do `warm_up` with the login of `id` lent to it (see [`Tracker::lend`]),
    /// for just as long as it takes: handed in, it can't outlast the loan.
    /// The login is back also when the warm-up fell over, or its account would
    /// never be read again.
    fn lend<T>(&self, id: &AccountId, warm_up: impl FnOnce() -> T) -> T {
        struct Loan<'a>(&'a AppState);
        impl Loan<'_> {
            fn tracker(&self, change: impl FnOnce(&mut Tracker)) {
                let mut inner = self.0.inner.lock().unwrap_or_else(|e| e.into_inner());
                change(&mut inner.tracker);
            }
        }
        impl Drop for Loan<'_> {
            fn drop(&mut self) {
                self.tracker(Tracker::returned);
            }
        }
        let loan = Loan(self);
        loan.tracker(|tracker| tracker.lend(id));
        warm_up()
    }
}

/// What the automatic switch and the notices remember while the app runs.
#[derive(Default)]
struct Automatic {
    /// Limits notified, or handled by a switch, until they reset.
    sent: HashSet<String>,
    /// Automatic switches tried per limit until it resets.
    tries: HashMap<String, u32>,
    /// Told once that an unmanaged login stops automatic switching.
    told_unmanaged: bool,
    /// The switches this run made, as logged, newest last: they count with
    /// the log's for the switch before the threshold, even when the log
    /// couldn't be written.
    switches: Vec<Entry>,
    /// The last renewal outcome logged per account: a refusal or failure
    /// retried again and again is logged once, not on every try.
    renewals_logged: HashMap<String, &'static str>,
    /// The notices posted, also before a restart; read on first use.
    notified: Option<Notified>,
}

/// How many of this run's switches [`Automatic::switches`] keeps.
const SWITCHES_KEPT: usize = 100;

impl Automatic {
    /// The notices posted, read from disk the first time, without those
    /// whose time has passed.
    fn notified(&mut self, host: &RealHost, now: i64) -> &mut Notified {
        let notified = self.notified.get_or_insert_with(|| Notified::load(host));
        notified.prune(now);
        notified
    }

    fn switched(&mut self, entry: Entry) {
        if self.switches.len() >= SWITCHES_KEPT {
            self.switches.remove(0);
        }
        self.switches.push(entry);
    }
}

#[derive(Default)]
struct Inner {
    revision: u64,
    tracker: Tracker,
    installed: Vec<(ProviderId, bool)>,
    snapshot: Option<Snapshot>,
    warm: Vec<WarmState>,
}

impl Inner {
    /// The accounts as the last look at them found them.
    fn accounts(&self) -> Vec<Account> {
        self.snapshot
            .as_ref()
            .map(Snapshot::accounts)
            .unwrap_or_default()
    }
}

/// Where Pitstop keeps its state: the home directory, or `PITSTOP_HOME` to
/// try the app on a sandbox without touching real accounts.
pub fn host() -> RealHost {
    std::env::var_os("PITSTOP_HOME")
        .map(|home| RealHost::with_home(home.into()))
        .unwrap_or_default()
}

/// The real home, where installers put `claude` and `codex`.
pub fn real_home() -> std::path::PathBuf {
    dirs::home_dir().unwrap_or_default()
}

pub fn engine() -> Engine<RealHost> {
    Engine::new(host())
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn snapshot(app: &AppHandle) -> Option<Snapshot> {
    let state = app.state::<AppState>();
    let inner = state.inner.lock().ok()?;
    inner.snapshot.clone()
}

/// Read the accounts again and show them, in the window and the tray menu.
pub fn refresh(app: &AppHandle) {
    let host = host();
    let settings = settings::load(&host);
    let lang = Lang::resolve(settings.language.as_deref());
    let autostart = app.autolaunch().is_enabled().unwrap_or(false);
    let engine = Engine::new(host);

    // Copy what the snapshot needs, then read the accounts (files, and the
    // keychain on macOS) without holding the lock.
    let state = app.state::<AppState>();
    let (revision, tracker, installed, warm) = {
        let Ok(mut inner) = state.inner.lock() else {
            return;
        };
        inner.revision += 1;
        (
            inner.revision,
            inner.tracker.clone(),
            inner.installed.clone(),
            inner.warm.clone(),
        )
    };
    let snapshot = model::build(
        &engine,
        &model::Input {
            revision,
            now: now(),
            tracker: &tracker,
            installed: &installed,
            settings: &settings,
            language: lang,
            autostart,
            warm: &warm,
        },
    );
    {
        let Ok(mut inner) = state.inner.lock() else {
            return;
        };
        // A refresh that started later may have finished first.
        if inner
            .snapshot
            .as_ref()
            .is_some_and(|shown| shown.revision > revision)
        {
            return;
        }
        inner.snapshot = Some(snapshot.clone());
    }
    crate::cli::keep_usage(&snapshot, &tracker);
    let _ = app.emit("snapshot", &snapshot);
    crate::tray::update(app, &snapshot, lang);
}

// ---------- usage: who is asked about, and what came of it

/// Take up what the last run left of the accounts' usage, so the first look
/// at them shows numbers and nobody is asked about before their turn for the
/// app having started. Called once, before that look.
pub fn take_up_usage(app: &AppHandle) {
    let Some(cache) = usage_cache::load(&host()) else {
        return;
    };
    let Ok(known) = engine().state() else {
        return;
    };
    let tracker = Tracker::seeded(&cache, &ids_of(&known), now());
    if let Ok(mut inner) = app.state::<AppState>().inner.lock() {
        inner.tracker = tracker;
    };
}

fn ids_of(state: &State) -> Vec<AccountId> {
    state
        .accounts
        .iter()
        .map(|a| (a.provider, a.name.clone()))
        .collect()
}

/// Change what is known of the accounts' usage. What follows from a change to
/// an account is made while `ops` is still held for it, so a pass that ends
/// meanwhile never sees one without the other.
fn track(app: &AppHandle, change: impl FnOnce(&mut Tracker)) {
    if let Ok(mut inner) = app.state::<AppState>().inner.lock() {
        change(&mut inner.tracker);
    };
}

/// What is known under an account's old name now belongs to its new one.
pub fn renamed(app: &AppHandle, provider: ProviderId, old: &str, new: &str) {
    let (old, new) = ((provider, old.to_owned()), (provider, new.to_owned()));
    track(app, |tracker| tracker.rename(&old, &new));
}

/// The account is gone, or just added and maybe named as an old one was:
/// nothing is known of its usage.
pub fn forget_usage(app: &AppHandle, provider: ProviderId, name: &str) {
    let id = (provider, name.to_owned());
    track(app, |tracker| tracker.forget(&id));
}

/// The account was signed in to again: what its old login came to is over.
pub fn signed_in_again(app: &AppHandle, provider: ProviderId, name: &str) {
    let id = (provider, name.to_owned());
    track(app, |tracker| tracker.new_login(&id));
}

/// Something just happened to these accounts of `provider` that their limits
/// will show: they are asked about ahead of their turn.
pub fn ask_soon<'a>(
    app: &AppHandle,
    provider: ProviderId,
    names: impl IntoIterator<Item = &'a str>,
) {
    track(app, |tracker| {
        for name in names {
            tracker.nudge(&(provider, name.to_owned()));
        }
    });
    ask(app, Ask::Tick);
}

/// The account the last look found `provider` using, without looking again.
pub fn last_in_use(app: &AppHandle, provider: ProviderId) -> Option<String> {
    let state = app.state::<AppState>();
    let inner = state.inner.lock().ok()?;
    inner
        .accounts()
        .into_iter()
        .find(|a| a.in_use && a.id.0 == provider)
        .map(|a| a.id.1)
}

/// Stop a sign-in that is running, then quit.
pub fn quit(app: &AppHandle) {
    crate::signin::cancel(app);
    app.exit(0);
}

/// Ask for the accounts' usage: a pass over those worth asking about starts,
/// off the calling thread, or follows the one under way (see
/// [`crate::pacing`]).
pub fn ask(app: &AppHandle, ask: Ask) {
    let starts = {
        let state = app.state::<AppState>();
        let Ok(mut inner) = state.inner.lock() else {
            return;
        };
        let accounts = inner.accounts();
        inner.tracker.ask(ask, &accounts, now())
    };
    if starts {
        start_pass(app, ask);
    }
}

/// One look at the clock: Claude Code's own figures, what grew too old to be
/// shown as it is, and whoever is due. Made every few seconds, so all of it
/// is in memory but one small file.
fn tick(app: &AppHandle) {
    let figures = take_in(app, Vec::new());
    let outdated = app.state::<AppState>().inner.lock().is_ok_and(|inner| {
        inner
            .snapshot
            .as_ref()
            .is_some_and(|shown| model::is_outdated(shown, now()))
    });
    if figures || outdated {
        refresh(app);
    }
    ask(app, Ask::Tick);
}

/// Take in what a pass brought, and Claude Code's own figures for its account
/// in use, which are looked up before the state is locked. True when those
/// changed what is shown.
fn take_in(app: &AppHandle, answers: Vec<Answer>) -> bool {
    let at = now();
    let figures = claude_live::load(&host(), at);
    let state = app.state::<AppState>();
    let Ok(mut inner) = state.inner.lock() else {
        return false;
    };
    inner.tracker.take_in(answers);
    let accounts = inner.accounts();
    figures.is_some_and(|figures| inner.tracker.figures(&figures, &accounts, at))
}

/// Renew the parked Claude Code logins whose token has lapsed, so the read
/// that follows can read them; switches wait meanwhile. False when that is
/// put off, something else having hold of the logins: the read doesn't wait.
fn renew_parked(app: &AppHandle) -> bool {
    // The daily renewal is running: it renews them this time.
    if !crate::cli::hold_presence() {
        return false;
    }
    let state = app.state::<AppState>();
    let at = now();
    let renewed = {
        let Some(_op) = state.ops_if_free() else {
            return false;
        };
        // Never `inner` held while they are renewed.
        let failures = match state.inner.lock() {
            Ok(inner) => inner.tracker.renewals.clone(),
            Err(_) => return true,
        };
        let renewed = engine().renew_parked(&Http::new(), &|name| failures.due(name, at));
        // Before anybody can sign in to one of them again: what became of
        // its old login is not the new one's.
        if let Ok(renewed) = &renewed {
            track(app, |tracker| tracker.renewals.note(renewed, now()));
        }
        renewed
    };
    let Ok(renewed) = renewed else {
        return true;
    };
    let host = host();
    for (name, renewal) in &renewed {
        let result = match renewal {
            Renewal::Renewed => activity::DONE,
            Renewal::Refused => "refused",
            Renewal::Failed(_) => "failed",
        };
        let repeated = state.automatic.lock().is_ok_and(|mut auto| {
            auto.renewals_logged.insert(name.clone(), result) == Some(result)
                && result != activity::DONE
        });
        if !repeated {
            log(
                &host,
                Entry::new(now(), verb::RENEW, By::App)
                    .provider(ProviderId::ClaudeCode)
                    .account(name)
                    .result(result),
            );
        }
    }
    true
}

/// Add a change to the activity log; one that can't be written stops nothing.
/// With statistics on, the change is also counted (never the account's name).
pub fn log(host: &RealHost, entry: Entry) {
    let _ = activity::record(host, &entry);
    crate::telemetry::on_activity(host, &entry);
}

/// The account `provider` is using now: its login's owner, or the record
/// when the login can't be read. Not the window's last look, which a switch
/// from the command line may have made out of date.
pub fn in_use_name(provider: ProviderId) -> Option<String> {
    match engine().live(provider) {
        Ok(Live::Account(name)) => Some(name),
        Ok(_) => None,
        Err(_) => engine()
            .state()
            .ok()
            .and_then(|s| s.active_name(provider).cloned()),
    }
}

/// A switch the user made from `from` to `to`: it goes in the log (so `from`
/// isn't switched back to before the threshold this week, nor `to` left
/// before it), and the limits `to` was already at the threshold of are held:
/// the automatic switch doesn't take Claude Code away from it for them, and
/// their notices are moot, until each resets. A Switch back stays put.
pub fn switched_by_hand(app: &AppHandle, provider: ProviderId, from: Option<&str>, to: &str) {
    let host = host();
    let at = now();
    let entry = Entry::new(at, verb::USE, By::App)
        .provider(provider)
        .account(to)
        .from(from);
    log(&host, entry.clone());
    let threshold = settings::load(&host).auto_switch_at;
    let held = snapshot(app)
        .and_then(|snapshot| {
            let tool = snapshot.tools.iter().find(|t| t.id == provider.as_str())?;
            let account = tool.accounts.iter().find(|a| a.name == to)?;
            Some(duty::held_limits(tool.id, account, threshold, at))
        })
        .unwrap_or_default();
    let state = app.state::<AppState>();
    if let Ok(mut auto) = state.automatic.lock() {
        auto.switched(entry);
        if !held.is_empty() {
            let notified = auto.notified(&host, at);
            for limit in &held {
                let until = Notified::until(limit.resets_at, at);
                notified.insert(format!("{}{}", duty::HELD, limit.key), until);
                // The run-out notice goes by the same key, the near one by its own.
                notified.insert(limit.key.clone(), until);
                notified.insert(
                    duty::near_key(provider.as_str(), to, &limit.label, limit.resets_at),
                    until,
                );
            }
            notified.save(&host);
        }
    };
}

/// Make a pass, off the calling thread.
fn start_pass(app: &AppHandle, ask: Ask) {
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let again = state.pass(|| {
            refresh(&app);
            // Whatever becomes of a renewal, who can be read is.
            let mut renewed = true;
            state.guarded(|| renewed = renew_parked(&app));
            read_each(&app, ask, renewed);
            settle(&app);
        });
        end_pass(&app, again);
    });
}

/// Ask about every account it is worth asking about, and show each answer as
/// it comes: the first at once, the others a few at a time. `renewed` is
/// false when renewing the parked logins first had to be put off.
fn read_each(app: &AppHandle, ask: Ask, renewed: bool) {
    let plan = {
        let state = app.state::<AppState>();
        let Ok(mut inner) = state.inner.lock() else {
            return;
        };
        let accounts = inner.accounts();
        let plan = inner.tracker.plan(ask, &accounts, now());
        if !renewed {
            inner.tracker.renewals_put_off(&accounts);
        }
        plan
    };
    std::thread::scope(|scope| {
        // Told by the requests' own threads, which never wait on the state.
        // `tell` goes when the last has answered, and the showing with it.
        let (tell, told) = mpsc::channel();
        scope.spawn(move || {
            in_batches(&told, SHOW_EVERY, |answers| {
                take_in(app, answers);
                refresh(app);
            });
        });
        let _ = engine().usage_each(
            &Http::new(),
            &|provider, name| plan.wants(provider, name),
            &|usage, asked| {
                let at = now();
                let _ = tell.send(Answer { usage, asked, at });
            },
        );
    });
}

/// Hand what comes through `told` to `show` until it closes: the first as
/// soon as it comes, and what came meanwhile together, once `pause` has
/// passed.
fn in_batches<T>(told: &Receiver<T>, pause: Duration, mut show: impl FnMut(Vec<T>)) {
    let mut shown: Option<Instant> = None;
    while let Ok(first) = told.recv() {
        if let Some(at) = shown {
            std::thread::sleep(pause.saturating_sub(at.elapsed()));
        }
        show(std::iter::once(first).chain(told.try_iter()).collect());
        shown = Some(Instant::now());
    }
}

/// What a pass leaves once its answers are in: the plans they name are
/// recorded, and accounts removed from the command line are forgotten. With a
/// change under way both are left to the next pass, whose answers name the
/// plans again.
fn settle(app: &AppHandle) {
    let state = app.state::<AppState>();
    // Recording a plan is a change like any other, and none by the app comes
    // between the look at who there is and forgetting who isn't.
    let Some(_op) = state.ops_if_free() else {
        return;
    };
    let read = match state.inner.lock() {
        Ok(inner) => inner.tracker.read_this_pass(),
        Err(_) => return,
    };
    let engine = engine();
    engine.record_plans(&read);
    if let Ok(known) = engine.state() {
        track(app, |tracker| tracker.keep_only(&ids_of(&known)));
    }
}

/// A pass is over: does what it was made for. Shows it, follows it with the
/// one asked for meanwhile, `again`, and acts on it.
fn end_pass(app: &AppHandle, again: Option<Ask>) {
    refresh(app);
    crate::telemetry::after_read(app);
    if let Some(again) = again {
        ask(app, again);
    }
    run_duties(app);
}

// ---------- duties: automatic switch, run-out notices, warm-ups ----------

pub fn notify(app: &AppHandle, title: &str, body: &str) {
    let _ = app.notification().builder().title(title).body(body).show();
}

/// One round: decide from the last snapshot, act, and show what came of it.
/// Never two rounds at once; a warm-up can take a while.
pub fn run_duties(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.duties.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let finished =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| duties(&app))).is_ok();
        end_round(&app, finished);
    });
}

/// Whether a round of duties (automatic switch, notices, warm-ups) is under
/// way: an update waits for it.
pub fn duties_running(app: &AppHandle) -> bool {
    app.state::<AppState>().duties.load(Ordering::SeqCst)
}

/// Ends a round of duties however it ended, a panic included: the next round
/// may start, and no account stays shown as warming up (which keeps it from
/// being switched to); the window is told at once.
fn end_round(app: &AppHandle, finished: bool) {
    let state = app.state::<AppState>();
    let mut stuck = false;
    if !finished {
        // A panic while the state was held must not stop the app updating.
        state.inner.clear_poison();
    }
    {
        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
        for w in &mut inner.warm {
            if w.standing == WarmStanding::Warming {
                w.standing = WarmStanding::Due;
                stuck = true;
            }
        }
    }
    state.duties.store(false, Ordering::SeqCst);
    if stuck || !finished {
        refresh(app);
    }
}

/// Whether `name`'s login is lent to a warm-up right now: a switch to it
/// would put in use a login being renewed.
pub fn warming(app: &AppHandle, provider: ProviderId, name: &str) -> bool {
    provider == ProviderId::ClaudeCode
        && app.state::<AppState>().inner.lock().is_ok_and(|inner| {
            inner
                .warm
                .iter()
                .any(|w| w.name == name && w.standing == WarmStanding::Warming)
        })
}

fn duties(app: &AppHandle) {
    let Some(snapshot) = snapshot(app) else {
        return;
    };
    let Some(trusted) = model::to_act_on(&snapshot, now()) else {
        return;
    };
    let host = host();
    let settings = settings::load(&host);
    let lang = Lang::resolve(settings.language.as_deref());

    if settings.auto_switch {
        // Limits the user switched to an account at, by hand: left alone.
        let held: HashSet<String> = {
            let state = app.state::<AppState>();
            let held = state.automatic.lock().map(|mut auto| {
                auto.notified(&host, now())
                    .keys()
                    .iter()
                    .filter_map(|k| k.strip_prefix(duty::HELD).map(str::to_owned))
                    .collect()
            });
            held.unwrap_or_default()
        };
        let plan = claude_in(&trusted).and_then(|tool| {
            duty::switch_target_holding(
                tool,
                settings.auto_switch_at,
                settings.use_first,
                &held,
                now(),
            )
            .or_else(|| early_plan(app, &host, &settings, tool))
        });
        if let Some(plan) = plan {
            auto_switch(app, &host, lang, &plan);
        }
    }
    notices(app, &host, &trusted, &settings, lang);
    // A warm-up goes by the numbers shown, however old: a period that was
    // still running is still running, and one past its reset is over.
    if let Some(shown) = claude_in(&snapshot.tools) {
        warm_ups(app, &host, &settings, shown);
    }
}

fn claude_in(tools: &[model::ToolView]) -> Option<&model::ToolView> {
    tools
        .iter()
        .find(|t| t.id == ProviderId::ClaudeCode.as_str())
}

/// One notification to post, and the key that keeps it from coming again.
struct Post {
    key: String,
    /// When the key may be forgotten; none keeps it until told otherwise.
    until: Option<i64>,
    title: String,
    body: String,
    button: Option<(String, Act)>,
    tap: Act,
}

/// The notifications `tools`, as far as they are trusted, call for, each
/// posted once, also across restarts: an account in use out of a limit, or at
/// the share of one for a tool not switched by itself, another account whose
/// week resets first, and a login the service no longer takes.
fn notices(
    app: &AppHandle,
    host: &RealHost,
    tools: &[model::ToolView],
    settings: &settings::Settings,
    lang: Lang,
) {
    let at = now();
    let suggestions = model::suggestions(tools, settings.use_first, at);
    let state = app.state::<AppState>();
    // What was posted is read under the lock; the rest is judged without it.
    let (sent, notified) = {
        let Ok(mut auto) = state.automatic.lock() else {
            return;
        };
        let notified = auto.notified(host, at).keys();
        let mut sent = auto.sent.clone();
        sent.extend(notified.iter().cloned());
        (sent, notified)
    };
    let tool_name = |id: &str| {
        ProviderId::parse(id)
            .map(|p| p.display_name())
            .unwrap_or_default()
    };
    let mut posts = Vec::new();

    if settings.notify_run_out {
        for notice in duty::run_out_notices(tools, &suggestions, &sent, at) {
            let Ok(provider) = ProviderId::parse(notice.provider) else {
                continue;
            };
            posts.push(Post {
                until: Notified::until(duty::key_resets(&notice.key), at),
                key: notice.key,
                title: lang.ran_out(&notice.from, &lang.window(&notice.window)),
                body: lang.still_has_room(&notice.to),
                button: Some((
                    lang.switch_to(&notice.to),
                    Act::Switch {
                        provider,
                        name: notice.to,
                    },
                )),
                tap: Act::Open,
            });
        }
    }

    if settings.notify_near {
        for notice in duty::near_notices(
            tools,
            &suggestions,
            settings.auto_switch_at,
            settings.use_first,
            settings.auto_switch,
            settings.notify_run_out,
            &sent,
            at,
        ) {
            let Ok(provider) = ProviderId::parse(notice.provider) else {
                continue;
            };
            let window = lang.window(&notice.window);
            let resets_in = notice
                .resets_at
                .filter(|&r| r > at)
                .map(|r| crate::i18n::duration(r - at));
            posts.push(Post {
                until: Notified::until(notice.resets_at, at),
                title: lang.near_title(
                    tool_name(notice.provider),
                    &window,
                    notice.percent >= 100.0,
                ),
                body: lang.near_body(
                    &notice.from,
                    notice.percent,
                    &window,
                    notice.to.as_deref(),
                    resets_in.as_deref(),
                ),
                button: notice
                    .to
                    .map(|to| (lang.switch_to(&to), Act::Switch { provider, name: to })),
                key: notice.key,
                tap: Act::Open,
            });
        }
        // Under "week that resets first" with no automatic switch, the
        // switch it would have made before the share is offered instead,
        // once per account and week.
        if !settings.auto_switch && settings.use_first == duty::UseFirst::ResetsSoonest {
            // Only the account that comes first; once offered, not again
            // (its key is in `sent`), and no other in its place.
            let plan = claude_in(tools).and_then(|tool| early_plan(app, host, settings, tool));
            if let Some((plan, early)) = plan.and_then(|p| p.early.map(|e| (p, e))) {
                let key = duty::resets_first_key(&plan.to, early.to_resets);
                if !sent.contains(&key) {
                    posts.push(Post {
                        key,
                        until: Some(early.to_resets.unwrap_or(at + duty::PERIOD)),
                        title: lang.resets_first_title().into(),
                        body: lang.resets_first_body(
                            &plan.from,
                            &plan.to,
                            early.to_resets.map(|r| week_clock(lang, r)).as_deref(),
                            early.from_resets.map(|r| week_clock(lang, r)).as_deref(),
                        ),
                        button: Some((
                            lang.switch_to(&plan.to),
                            Act::Switch {
                                provider: ProviderId::ClaudeCode,
                                name: plan.to,
                            },
                        )),
                        tap: Act::Open,
                    });
                }
            }
        }
    }

    // A refused login is news whatever else is chosen: until it is signed
    // in again, the account can't be switched to.
    let (refused, mut mended) = duty::sign_in_notices(tools, &notified);
    // A balance topped up since it ran out may run out again.
    let refilled = duty::refilled(tools, &sent, settings.auto_switch_at);
    mended.extend(refilled.iter().cloned());
    for (provider, name) in refused {
        let Ok(pid) = ProviderId::parse(provider) else {
            continue;
        };
        let again = Act::SignInAgain {
            provider: pid,
            name: name.clone(),
        };
        posts.push(Post {
            key: duty::sign_in_key(provider, &name),
            until: None,
            title: lang.sign_in_lost_title().into(),
            body: lang.sign_in_lost_body(pid.display_name(), &name),
            button: Some((lang.sign_in_again().into(), again.clone())),
            tap: again,
        });
    }

    if posts.is_empty() && mended.is_empty() {
        return;
    }
    {
        let Ok(mut auto) = state.automatic.lock() else {
            return;
        };
        for post in &posts {
            auto.sent.insert(post.key.clone());
        }
        for key in &refilled {
            auto.sent.remove(key);
        }
        let notified = auto.notified(host, at);
        for key in &mended {
            notified.remove(key);
        }
        for post in &posts {
            notified.insert(post.key.clone(), post.until);
        }
        notified.save(host);
    }
    for post in posts {
        let button = post
            .button
            .as_ref()
            .map(|(label, act)| (label.as_str(), act.clone()));
        toast::post(app, &post.title, &post.body, button, post.tap);
    }
}

/// A switch before the threshold to the account whose week resets first,
/// when that order is chosen: only on a reading of the account in use still
/// trusted in `tool`, not within a few minutes of any switch, from here or
/// from the command line, and never away from an account the user switched to
/// by hand this week.
fn early_plan(
    app: &AppHandle,
    host: &RealHost,
    settings: &settings::Settings,
    tool: &model::ToolView,
) -> Option<duty::SwitchPlan> {
    if settings.use_first != duty::UseFirst::ResetsSoonest {
        return None;
    }
    let at = now();
    // The log, and this run's switches should the log have missed any.
    let mut log = activity::recent(host, activity::KEEP).unwrap_or_default();
    {
        let state = app.state::<AppState>();
        let auto = state.automatic.lock().ok()?;
        let missed: Vec<Entry> = auto
            .switches
            .iter()
            .filter(|s| !log.contains(s))
            .cloned()
            .collect();
        log.extend(missed);
    }
    log.sort_by_key(|e| std::cmp::Reverse(e.at));
    if activity::last_switch_at(&log).is_some_and(|last| at - last < duty::EARLY_QUIET) {
        return None;
    }
    if duty::chosen_by_hand(&log, tool, at) {
        return None;
    }
    let spent = duty::early_spent(&log, tool, at);
    duty::early_target(tool, settings.auto_switch_at, &spent, at)
}

/// Why an automatic switch was made, for the log: `limit|5h|92`, or
/// `resetsFirst|<to's reset>|<from's reset>`.
fn switch_detail(plan: &duty::SwitchPlan) -> String {
    match plan.early {
        Some(early) => format!(
            "resetsFirst|{}|{}",
            early.to_resets.unwrap_or(0),
            early.from_resets.unwrap_or(0)
        ),
        None => format!("limit|{}|{:.0}", plan.limit, plan.percent.floor()),
    }
}

fn auto_switch(app: &AppHandle, host: &RealHost, lang: Lang, plan: &duty::SwitchPlan) {
    let key = plan.key(ProviderId::ClaudeCode.as_str());
    let state = app.state::<AppState>();
    {
        let Ok(mut auto) = state.automatic.lock() else {
            return;
        };
        let tries = auto.tries.entry(key.clone()).or_default();
        if *tries >= duty::SWITCH_TRIES {
            return;
        }
        *tries += 1;
    }
    let tool = ProviderId::ClaudeCode.display_name();
    let entry = Entry::new(now(), verb::AUTO_SWITCH, By::App)
        .provider(ProviderId::ClaudeCode)
        .account(&plan.to)
        .from(Some(&plan.from))
        .detail(switch_detail(plan));
    let switched = crate::commands::switch(app, ProviderId::ClaudeCode, &plan.to, false, false);
    match &switched {
        Ok(done) if done.switched => log(host, entry.clone()),
        Err(error) => log(host, entry.clone().result(error.code)),
        Ok(_) => {}
    }
    match switched {
        Ok(done) if done.switched => {
            if let Ok(mut auto) = state.automatic.lock() {
                auto.sent.insert(key);
                auto.told_unmanaged = false;
                // Counted, with the log, by `duty::early_spent`.
                auto.switched(entry);
            }
            let title = lang.auto_switched(tool, &plan.to);
            let why = match plan.early {
                Some(early) => lang.auto_switched_early_why(
                    &plan.from,
                    &plan.to,
                    early.to_resets.map(|at| week_clock(lang, at)).as_deref(),
                    early.from_resets.map(|at| week_clock(lang, at)).as_deref(),
                ),
                None => lang.auto_switched_why(&plan.from, plan.percent, &lang.window(&plan.limit)),
            };
            // Undoes this switch only while the account switched to is in use.
            let back = Act::SwitchBack {
                provider: ProviderId::ClaudeCode,
                from: plan.to.clone(),
                to: plan.from.clone(),
            };
            toast::post(
                app,
                &title,
                &why,
                Some((lang.switch_back(), back)),
                Act::Open,
            );
            let _ = app.emit(
                "auto-switched",
                serde_json::json!({ "provider": done.provider, "name": done.name, "title": title, "why": why }),
            );
        }
        Ok(done) if done.needs_confirmation => {
            let first = state
                .automatic
                .lock()
                .map(|mut auto| !std::mem::replace(&mut auto.told_unmanaged, true))
                .unwrap_or(false);
            if first {
                notify(app, lang.cant_auto_switch(), lang.cant_auto_switch_why());
            }
        }
        _ => {}
    }
}

/// A week's reset as the notification says it, local time: `Tue 21:00`,
/// `21:00 06/11`.
fn week_clock(lang: Lang, at: i64) -> String {
    let format = if lang.code() == "vi" {
        "%H:%M %d/%m"
    } else {
        "%a %H:%M"
    };
    chrono::DateTime::from_timestamp(at, 0)
        .map(|t| t.with_timezone(&chrono::Local).format(format).to_string())
        .unwrap_or_default()
}

/// Today in this machine's time zone, and minutes since its midnight.
fn local_day() -> (String, u32) {
    use chrono::Timelike;
    let now = chrono::Local::now();
    (
        now.format("%Y-%m-%d").to_string(),
        now.hour() * 60 + now.minute(),
    )
}

/// Show where one account's warm-up stands as soon as it changes: warming
/// up while it runs (a parked account can't be switched to meanwhile, and the
/// window says why), what came of it right after.
fn show_warm(app: &AppHandle, judged: WarmState) {
    {
        let state = app.state::<AppState>();
        if let Ok(mut inner) = state.inner.lock() {
            match inner.warm.iter_mut().find(|w| w.name == judged.name) {
                Some(w) => *w = judged,
                None => inner.warm.push(judged),
            }
        };
    }
    refresh(app);
}

fn warm_ups(
    app: &AppHandle,
    host: &RealHost,
    settings: &settings::Settings,
    tool: &model::ToolView,
) {
    let (today, minute) = local_day();
    let in_span = duty::in_span(minute, &settings.warm_from, &settings.warm_to);
    let mut ledger = warm::load(host, &today);
    // Found only when an account is due: on macOS a look starts a login shell.
    let mut tools: Option<(Option<std::path::PathBuf>, Vec<std::path::PathBuf>)> = None;
    let mut judged = Vec::new();
    // Those whose limits a warm-up may have changed.
    let mut warmed_up = Vec::new();
    for account in &tool.accounts {
        if !settings.warm_up.contains(&account.name) {
            continue;
        }
        // Asked again, not taken from the snapshot: an automatic switch this
        // round, or the user, may have changed the login in use since. The
        // live login decides, as in the window; the record only when the
        // login can't be read.
        let in_use = match engine().live(ProviderId::ClaudeCode) {
            Ok(Live::Account(name)) => name == account.name,
            Ok(_) => false,
            Err(_) => engine().state().is_ok_and(|s| {
                s.active.get(ProviderId::ClaudeCode.as_str()) == Some(&account.name)
            }),
        };
        let account = &model::AccountView {
            in_use,
            ..account.clone()
        };
        let token = warm::token_for(host, &account.name, in_use);
        let at = now();
        // The account in use lends its token as it is; a parked one lends its
        // whole login, which the warm-up renews when it can.
        let expired = match &token {
            None => true,
            Some(t) if in_use => t.lapsed(at),
            Some(t) => t.lapsed(at) && !t.renewable,
        };
        let warmed = ledger.get(&account.name).cloned().unwrap_or_default();
        let mut standing = duty::warm_standing(account, &warmed, expired, in_span, at);
        if standing == WarmStanding::Due {
            let (program, search) = tools.get_or_insert_with(|| {
                let home = real_home();
                (
                    signin::find_program(ProviderId::ClaudeCode, &home),
                    signin::search_path(&home),
                )
            });
            if let (Some(program), Some(token)) = (program.as_ref(), token.as_ref()) {
                show_warm(
                    app,
                    WarmState {
                        name: account.name.clone(),
                        standing: WarmStanding::Warming,
                        warmed_at: warmed.started,
                    },
                );
                let outcome = if in_use {
                    Some(warm::run(program, &token.access, search))
                } else {
                    // No switch while the parked login is lent out: one to
                    // this account would put in use a login being renewed.
                    let state = app.state::<AppState>();
                    let _op = state.ops.lock();
                    let still_parked = engine().state().is_ok_and(|s| {
                        s.active.get(ProviderId::ClaudeCode.as_str()) != Some(&account.name)
                    });
                    let id = (ProviderId::ClaudeCode, account.name.clone());
                    still_parked.then(|| {
                        state.lend(&id, || {
                            warm::run_parked(host, &account.name, program, search)
                        })
                    })
                };
                let Some(outcome) = outcome else {
                    let unchanged = WarmState {
                        name: account.name.clone(),
                        standing,
                        warmed_at: warmed.started,
                    };
                    show_warm(app, unchanged.clone());
                    judged.push(unchanged);
                    continue;
                };
                // A parked login may be renewed even when the warm-up failed.
                if outcome.is_ok() || !in_use {
                    warmed_up.push(account.name.clone());
                }
                log(
                    host,
                    Entry::new(now(), verb::WARM_UP, By::App)
                        .provider(ProviderId::ClaudeCode)
                        .account(&account.name)
                        .result(match &outcome {
                            Ok(()) => activity::DONE,
                            Err(failure) => failure.code(),
                        }),
                );
                let name = account.name.clone();
                let warmed = warm::update_if(
                    host,
                    &account.name,
                    &today,
                    now(),
                    outcome.as_ref().copied(),
                    || {
                        engine().state().is_ok_and(|state| {
                            state
                                .accounts
                                .iter()
                                .any(|a| a.provider == ProviderId::ClaudeCode && a.name == name)
                        })
                    },
                );
                ledger.insert(account.name.clone(), warmed.clone());
                standing = duty::warm_standing(account, &warmed, expired, in_span, now());
                show_warm(
                    app,
                    WarmState {
                        name: account.name.clone(),
                        standing: standing.clone(),
                        warmed_at: warmed.started,
                    },
                );
            }
        }
        judged.push(WarmState {
            name: account.name.clone(),
            standing,
            warmed_at: ledger.get(&account.name).and_then(|w| w.started),
        });
    }
    {
        let state = app.state::<AppState>();
        if let Ok(mut inner) = state.inner.lock() {
            inner.warm = judged;
        };
    }
    refresh(app);
    if !warmed_up.is_empty() {
        let names = warmed_up.iter().map(String::as_str);
        ask_soon(app, ProviderId::ClaudeCode, names);
    }
}

/// Look for each tool not found yet (all of them the first time), so one
/// installed while the app runs can be added without a restart; `now` skips
/// the pause between looks. True when one turned up.
pub fn look_for_tools(app: &AppHandle, now: bool) -> bool {
    let state = app.state::<AppState>();
    let missing: Vec<ProviderId> = match state.inner.lock() {
        Ok(inner) => ProviderId::ALL
            .iter()
            .copied()
            .filter(|p| !inner.installed.iter().any(|(q, found)| q == p && *found))
            .collect(),
        Err(_) => return false,
    };
    if missing.is_empty() {
        return false;
    }
    // On macOS a look starts a login shell: not more than twice a minute.
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if let Ok(mut last) = LAST.lock() {
        if !now && last.is_some_and(|at| at.elapsed() < Duration::from_secs(30)) {
            return false;
        }
        *last = Some(Instant::now());
    }
    let home = real_home();
    let found: Vec<(ProviderId, bool)> = missing
        .into_iter()
        .map(|p| (p, signin::find_program(p, &home).is_some()))
        .collect();
    let Ok(mut inner) = state.inner.lock() else {
        return false;
    };
    let mut turned_up = false;
    for (p, there) in found {
        match inner.installed.iter_mut().find(|(q, _)| *q == p) {
            Some(entry) => {
                turned_up |= there && !entry.1;
                entry.1 = there;
            }
            None => inner.installed.push((p, there)),
        }
    }
    turned_up
}

/// Look for the tools once, and from then on ask for each account's usage as
/// its turn comes and do what the app does by itself.
pub fn start_background(app: &AppHandle) {
    let handle = app.clone();
    std::thread::spawn(move || {
        // Tells the daily renewal the app is open, for as long as it is.
        crate::cli::hold_presence();
        // What a sign-in left when the app or the computer stopped under it.
        pitstop_core::signin::sweep_leftovers();
        // Web profiles of accounts that are gone.
        crate::webwin::sweep(&handle);
        refresh(&handle);
        look_for_tools(&handle, true);
        refresh(&handle);
    });

    let handle = app.clone();
    std::thread::spawn(move || loop {
        handle.state::<AppState>().guarded(|| tick(&handle));
        std::thread::sleep(TICK_EVERY);
    });

    let handle = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(DUTIES_EVERY);
        run_duties(&handle);
    });
}

/// The title bar is drawn by the system, not the page, so it follows the
/// chosen theme here; none hands it back to the system's.
pub fn apply_window_theme(app: &AppHandle, choice: Option<&str>) {
    let theme = match choice {
        Some("light") => Some(tauri::Theme::Light),
        Some("dark") => Some(tauri::Theme::Dark),
        _ => None,
    };
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_theme(theme);
    }
}

pub fn show_window(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    // An update waits for a whole minute without a window from now on, even
    // if this one goes again before the update looks.
    crate::updates::window_came_up(app);
    // Before any dialog asked for with it, so the page can tell the two apart.
    let _ = app.emit("window-shown", ());
}

/// The window goes, the app stays in the tray; on macOS the Dock icon goes
/// with the window.
pub fn hide_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
}

/// Bring the window up with one of its dialogs open, for the tray menu.
pub fn open_dialog(app: &AppHandle, kind: &str, provider: Option<&str>, name: Option<&str>) {
    show_window(app);
    let _ = app.emit(
        "open-dialog",
        serde_json::json!({ "kind": kind, "provider": provider, "name": name }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_takes_its_turn_at_the_logins_only_when_no_change_is_under_way() {
        let state = AppState::default();
        let warm_up = state.ops.lock();
        assert!(state.ops_if_free().is_none(), "it goes on without waiting");
        drop(warm_up);
        let op = state.ops_if_free();
        assert!(op.is_some());
        assert!(
            state.ops_if_free().is_none(),
            "and keeps changes out itself"
        );
        drop(op);
        // One that fell over is not taken for one still under way.
        let fell_over = catch_unwind(AssertUnwindSafe(|| {
            let _op = state.ops.lock();
            panic!("a warm-up fell over");
        }));
        assert!(fell_over.is_err() && state.ops.is_poisoned());
        assert!(state.ops_if_free().is_some());
    }

    fn ben1() -> Account {
        Account {
            id: (ProviderId::ClaudeCode, "ben1".into()),
            in_use: true,
        }
    }

    #[test]
    fn a_pass_is_over_however_it_ended_and_what_was_asked_for_meanwhile_follows() {
        let state = AppState::default();
        let ask = |ask| state.inner.lock().unwrap().tracker.ask(ask, &[ben1()], 1);
        let reading = || state.inner.lock().unwrap().tracker.reading();
        assert!(ask(Ask::Tick));
        assert_eq!(state.pass(|| assert!(reading())), None);
        assert!(!reading());

        // One that falls over, even with the state in its hands.
        assert!(ask(Ask::Hand));
        let again = state.pass(|| {
            assert!(!ask(Ask::Look));
            let _inner = state.inner.lock();
            panic!("a pass fell over");
        });
        assert_eq!(again, Some(Ask::Look));
        assert!(!reading(), "or the window says so for ever");
        assert!(ask(Ask::Hand));
    }

    #[test]
    fn a_login_is_lent_for_as_long_as_its_warm_up_takes_however_that_ends() {
        let state = AppState::default();
        // Never read, so it is worth a pass unless its login is lent.
        let worth_a_pass = || {
            let mut tracker = state.inner.lock().unwrap().tracker.clone();
            tracker.ask(Ask::Tick, &[ben1()], 1)
        };
        assert!(worth_a_pass());
        let while_lent = state.lend(&ben1().id, worth_a_pass);
        assert!(!while_lent);
        assert!(worth_a_pass());

        state.guarded(|| {
            state.lend(&ben1().id, || {
                let _inner = state.inner.lock();
                panic!("a warm-up fell over");
            })
        });
        assert!(worth_a_pass());
    }

    #[test]
    fn answers_show_as_they_come_the_first_at_once_and_the_rest_a_few_at_a_time() {
        let (tell, told) = mpsc::channel();
        let mut batches: Vec<(Duration, Vec<i32>)> = Vec::new();
        let pause = Duration::from_millis(80);
        let start = Instant::now();
        tell.send(1).unwrap();
        // The sender goes with the last of them, and the showing with it.
        let mut tell = Some(tell);
        in_batches(&told, pause, |answers| {
            batches.push((start.elapsed(), answers));
            // Four more come while the first is being shown.
            if let Some(tell) = tell.take() {
                (2..=5).for_each(|n| tell.send(n).unwrap());
            }
        });
        let shown: Vec<_> = batches.iter().map(|(_, b)| b.clone()).collect();
        assert_eq!(shown, [vec![1], vec![2, 3, 4, 5]]);
        assert!(batches[0].0 < pause, "the first waits for nothing");
        assert!(batches[1].0 >= pause);
    }
}
