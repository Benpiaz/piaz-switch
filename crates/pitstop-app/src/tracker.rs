//! The accounts' usage while the app runs: when each is asked about
//! ([`crate::pacing`]), what is known of it ([`crate::readings`]) and which
//! parked logins couldn't be renewed ([`crate::renew`]), kept in step through
//! passes, switches, new logins, renames and restarts. Asks nobody and reads
//! no clock; `app.rs` makes the passes.

use pitstop_core::claude_live;
use pitstop_core::engine::AccountUsage;
use pitstop_core::usage::{Usage, UsageReport, Window};
use pitstop_core::usage_cache::{status, AccountCache, Cache, TurnedAway};
use pitstop_core::ProviderId;

use crate::pacing::{is_ahead, Account, AccountId, Ask, Pacer, Reads};
use crate::readings::{Readings, Shown, KEEP_FOR};
use crate::renew;

/// One account's usage, as a pass hands it over.
#[derive(Debug, Clone)]
pub struct Answer {
    pub usage: AccountUsage,
    /// Whether anybody was asked, or it was known without.
    pub asked: bool,
    pub at: i64,
}

/// Whom a pass asks about, settled when it is about to read the logins.
pub struct Plan {
    pacer: Pacer,
    in_use: Vec<AccountId>,
    lent: Option<AccountId>,
    ask: Ask,
    at: i64,
}

impl Plan {
    pub fn wants(&self, provider: ProviderId, name: &str) -> bool {
        let id = (provider, name.to_owned());
        self.lent.as_ref() != Some(&id)
            && self
                .pacer
                .wants(&id, self.in_use.contains(&id), self.ask, self.at)
    }
}

/// What became of an account while a pass was under way.
#[derive(Debug, Clone)]
enum Change {
    Renamed(AccountId, AccountId),
    /// Gone, or signed in to again: no answer made with its old login is its
    /// any more.
    NewLogin(AccountId),
    /// Its login was lent out (see [`Tracker::lend`]).
    Lent(AccountId),
    /// See [`Tracker::nudge`].
    Nudged(AccountId),
}

/// The pass under way.
#[derive(Debug, Clone, Default)]
struct Pass {
    /// When it set out to read the logins.
    asked_at: i64,
    /// The accounts it goes over, and whether it means to ask about each.
    over: Vec<(AccountId, bool)>,
    /// Those whose login the app renews once it lapses, when it couldn't
    /// before this pass (see [`Tracker::renewals_put_off`]).
    unrenewed: Vec<AccountId>,
    /// What became of accounts since, in order; first, that one's login was
    /// lent out already.
    since: Vec<Change>,
}

/// What the account that was `id` before the changes `since` goes by now, and
/// whether its login was lent out meanwhile; none once the login it had then
/// is not its own any more.
fn now_called(mut id: AccountId, since: &[Change]) -> Option<(AccountId, bool)> {
    let mut lent = false;
    for change in since {
        match change {
            Change::Renamed(old, new) if *old == id => id = new.clone(),
            Change::NewLogin(of) if *of == id => return None,
            Change::Lent(of) => lent |= *of == id,
            _ => {}
        }
    }
    Some((id, lent))
}

#[derive(Debug, Clone, Default)]
pub struct Tracker {
    pacer: Pacer,
    readings: Readings,
    reads: Reads,
    pass: Pass,
    /// The account whose login a warm-up has.
    lent: Option<AccountId>,
    /// The parked Claude Code logins whose renewal came to nothing.
    pub renewals: renew::Failures,
}

impl Tracker {
    /// What the last run left in `cache` of the accounts `known` now: their
    /// numbers while recent enough to show, asked about again when they
    /// would have been, and one turned away as if the app had never stopped.
    /// So a restart shows numbers at once and asks about nobody for being one.
    pub fn seeded(cache: &Cache, known: &[AccountId], now: i64) -> Self {
        let mut tracker = Tracker::default();
        for tool in &cache.tools {
            let Ok(provider) = ProviderId::parse(&tool.provider) else {
                continue;
            };
            for account in &tool.accounts {
                let id = (provider, account.name.clone());
                if !known.contains(&id) {
                    continue;
                }
                let numbers = numbers_kept(provider, account, cache.read_at, now);
                let turned_away = account.turned_away;
                if numbers.is_none() && turned_away.is_none() {
                    continue;
                }
                let read_at = numbers.as_ref().map(|(_, read_at)| *read_at);
                let resets = numbers
                    .iter()
                    .flat_map(|(usage, _)| &usage.windows)
                    .filter_map(|w| w.resets_at)
                    .collect();
                tracker.pacer.seed(&id, read_at, resets, turned_away, now);
                let refused = turned_away.is_some_and(|t| t.refused);
                if numbers.is_some() || refused {
                    tracker.readings.seed(&id, numbers, refused);
                }
            }
        }
        tracker
    }

    /// Whether a pass is under way.
    pub fn reading(&self) -> bool {
        self.reads.reading()
    }

    /// What to show of `id`; none before its first read.
    pub fn shown(&self, id: &AccountId, now: i64) -> Option<Shown> {
        self.readings.shown(id, now)
    }

    /// When the app next asks about `id` by itself.
    pub fn next_at(&self, id: &AccountId, in_use: bool, now: i64) -> i64 {
        self.pacer.next_at(id, in_use, now)
    }

    /// What to write down of `id` for having been turned away, for
    /// [`Tracker::seeded`] to take up.
    pub fn turned_away(&self, id: &AccountId) -> Option<TurnedAway> {
        self.pacer.turned_away(id)
    }

    /// `ask` for the usage of `accounts`: whether a pass starts now, which
    /// the caller makes and tells the end of. One asked for while another
    /// runs follows it.
    pub fn ask(&mut self, ask: Ask, accounts: &[Account], now: i64) -> bool {
        let (pacer, lent) = (&self.pacer, &self.lent);
        self.reads.ask(ask, now, || {
            accounts
                .iter()
                .filter(|a| lent.as_ref() != Some(&a.id))
                .any(|a| pacer.calls_for(&a.id, a.in_use, ask, now))
        })
    }

    /// The pass is about to read the logins of `accounts`: whom it asks
    /// about, settled now so that no answer that comes meanwhile changes it.
    pub fn plan(&mut self, ask: Ask, accounts: &[Account], now: i64) -> Plan {
        let plan = Plan {
            pacer: self.pacer.clone(),
            in_use: accounts
                .iter()
                .filter(|a| a.in_use)
                .map(|a| a.id.clone())
                .collect(),
            lent: self.lent.clone(),
            ask,
            at: now,
        };
        self.pass = Pass {
            asked_at: now,
            over: accounts
                .iter()
                .map(|a| (a.id.clone(), plan.wants(a.id.0, &a.id.1)))
                .collect(),
            since: self.lent.iter().cloned().map(Change::Lent).collect(),
            ..Pass::default()
        };
        plan
    }

    /// The pass just planned over `accounts` had to go ahead without the
    /// parked Claude Code logins being renewed first, a warm-up or another
    /// change being under way. That one of them has lapsed is then no news:
    /// nobody has tried to renew it.
    pub fn renewals_put_off(&mut self, accounts: &[Account]) {
        self.pass.unrenewed = accounts
            .iter()
            .filter(|a| !a.in_use && a.id.0 == ProviderId::ClaudeCode)
            .map(|a| a.id.clone())
            .collect();
    }

    /// Take in answers of the pass under way, each for the account it was
    /// made with the login of.
    pub fn take_in(&mut self, answers: Vec<Answer>) {
        for Answer { usage, asked, at } in answers {
            let of = (usage.provider, usage.name);
            let unrenewed = self.pass.unrenewed.contains(&of);
            let wanted = self.pass.over.iter().any(|(id, asks)| *asks && *id == of);
            let Some((id, lent)) = now_called(of, &self.pass.since) else {
                continue;
            };
            let report = self.renewals.mark_refused(&id, usage.report);
            // A login renewed since this pass set out is turned down for that
            // alone, and one nobody could renew has lapsed for that alone.
            let no_news = match report {
                UsageReport::Expired => lent || unrenewed,
                UsageReport::Unauthorized => lent,
                _ => false,
            };
            if no_news {
                // What is shown of it stands, and so does its turn where that
                // hasn't come yet: it may well be renewed by then.
                if wanted {
                    self.pacer.put_off(&id, at);
                }
                continue;
            }
            let asked_at = asked.then_some(self.pass.asked_at);
            self.pacer.answered(&id, &report, asked_at, at);
            self.readings.answered(&id, report, at);
        }
    }

    /// Claude Code's own figures, laid over the numbers of its account in use
    /// (see [`Readings::figures`]) and never over another's. Says whether
    /// anything shown changed.
    pub fn figures(&mut self, live: &claude_live::Reading, accounts: &[Account], now: i64) -> bool {
        let in_use = accounts
            .iter()
            .any(|a| a.in_use && a.id.0 == ProviderId::ClaudeCode && a.id.1 == live.account);
        in_use && self.readings.figures(live, now)
    }

    /// The numbers the pass under way has read so far, by the names the
    /// accounts go by now.
    pub fn read_this_pass(&self) -> Vec<AccountUsage> {
        self.readings.read_since(self.pass.asked_at)
    }

    /// The pass is over, however it ended: what was asked for meanwhile, to be
    /// asked again now. An account nothing came about waits its turn like any
    /// other (see [`Pacer::passed`]).
    pub fn ended(&mut self) -> Option<Ask> {
        let pass = std::mem::take(&mut self.pass);
        for (id, wanted) in pass.over {
            if let Some((id, _)) = now_called(id, &pass.since) {
                self.pacer.passed(&id, wanted, pass.asked_at);
            }
        }
        // What an account was nudged for since the pass set out may not show
        // in what it brought: that account is asked about once more.
        for (n, change) in pass.since.iter().enumerate() {
            if let Change::Nudged(id) = change {
                if let Some((id, _)) = now_called(id.clone(), &pass.since[n + 1..]) {
                    self.pacer.nudge(&id);
                }
            }
        }
        self.reads.ended()
    }

    /// Something just happened to `id` that its limits will show (see
    /// [`Pacer::nudge`]). Only an answer asked for after it settles that.
    pub fn nudge(&mut self, id: &AccountId) {
        self.changed(Change::Nudged(id.clone()));
        self.pacer.nudge(id);
    }

    /// A warm-up has the login of `id` until it is [`Tracker::returned`], and
    /// may renew it, which spends the one the vault holds. So nobody is asked
    /// about the account meanwhile, and a pass under way at any time of it
    /// says nothing against its login. One login at a time: whoever lends it
    /// keeps other changes out.
    pub fn lend(&mut self, id: &AccountId) {
        self.changed(Change::Lent(id.clone()));
        self.lent = Some(id.clone());
    }

    /// The login lent is back, renewed or not.
    pub fn returned(&mut self) {
        self.lent = None;
    }

    /// `id` was signed in to again: its login is one never asked about, and
    /// its numbers are still its own.
    pub fn new_login(&mut self, id: &AccountId) {
        self.login_gone(id);
        self.readings.new_login(id);
    }

    /// `id` is gone, or it is a new account that may bear an old one's name.
    pub fn forget(&mut self, id: &AccountId) {
        self.login_gone(id);
        self.readings.forget(id);
    }

    /// The login `id` had is not its own any more, nor what came of it.
    fn login_gone(&mut self, id: &AccountId) {
        self.changed(Change::NewLogin(id.clone()));
        self.lent = self.lent.take().filter(|lent| lent != id);
        self.pacer.forget(id);
        self.renewals.forget(id);
    }

    pub fn rename(&mut self, old: &AccountId, new: &AccountId) {
        self.changed(Change::Renamed(old.clone(), new.clone()));
        if self.lent.as_ref() == Some(old) {
            self.lent = Some(new.clone());
        }
        self.pacer.rename(old, new);
        self.renewals.rename(old, new);
        self.readings.rename(old, new);
    }

    fn changed(&mut self, change: Change) {
        if self.reading() {
            self.pass.since.push(change);
        }
    }

    /// Forget the accounts not in `known`: removed or renamed from the
    /// command line, where nobody tells the app.
    pub fn keep_only(&mut self, known: &[AccountId]) {
        self.pacer.keep_only(known);
        self.renewals.keep_only(known);
        self.readings.keep_only(known);
        self.lent = self.lent.take().filter(|id| known.contains(id));
        let Pass { over, since, .. } = &mut self.pass;
        over.retain(|(id, _)| {
            now_called(id.clone(), since).is_some_and(|(id, _)| known.contains(&id))
        });
    }
}

#[cfg(test)]
impl Tracker {
    /// One that asked about the accounts of `usage` at `at`, and got it.
    pub fn having_read(usage: &[AccountUsage], at: i64) -> Self {
        let mut tracker = Tracker::default();
        tracker.pass.asked_at = at;
        let answers = usage.iter().map(|usage| Answer {
            usage: usage.clone(),
            asked: true,
            at,
        });
        tracker.take_in(answers.collect());
        tracker
    }
}

/// The numbers `account` was left with and when they were read, while they
/// may still be shown; `newest` is when the newest of the file was, for an
/// account with no time of its own.
fn numbers_kept(
    provider: ProviderId,
    account: &AccountCache,
    newest: Option<i64>,
    now: i64,
) -> Option<(Usage, i64)> {
    // The file has a balance without its amount, which would read as spent.
    if account.status != status::OK || provider == ProviderId::DeepSeek {
        return None;
    }
    let read_at = account.read_at.or(newest)?;
    if is_ahead(read_at, now) || now.saturating_sub(read_at) > KEEP_FOR {
        return None;
    }
    let windows = account
        .windows
        .iter()
        .map(|w| Window {
            label: w.label.clone(),
            percent: w.percent,
            resets_at: w.resets_at,
            length_secs: w.length_secs,
            quiet: false,
            idle: w.idle,
        })
        .collect();
    let usage = Usage {
        windows,
        ..Usage::default()
    };
    Some((usage, read_at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model;
    use crate::pacing::CLOCK_SLACK;
    use pitstop_core::state::AccountMeta;
    use pitstop_core::testing::FakeHost;
    use pitstop_core::usage::NETWORK;
    use pitstop_core::usage_cache::{self, ToolCache, WindowCache};
    use pitstop_core::{Engine, State};

    const NOW: i64 = 1_800_000_000;
    const MIN: i64 = 60;
    const HOUR: i64 = 3600;
    /// How often the app looks whether anybody is due.
    const TICK: i64 = 15;

    fn ben(n: u32) -> AccountId {
        (ProviderId::ClaudeCode, format!("ben{n}"))
    }

    fn window(percent: f64, resets_at: Option<i64>) -> Window {
        Window {
            label: "5h".into(),
            percent,
            resets_at,
            length_secs: None,
            quiet: false,
            idle: false,
        }
    }

    fn read(percent: f64) -> UsageReport {
        UsageReport::Ok(Usage {
            windows: vec![window(percent, None)],
            ..Usage::default()
        })
    }

    fn turned_away(retry_after: Option<i64>) -> UsageReport {
        UsageReport::RateLimited { retry_after }
    }

    fn offline() -> UsageReport {
        UsageReport::Failed(format!("{NETWORK}timeout: global"))
    }

    fn answer(id: &AccountId, report: UsageReport, at: i64) -> Answer {
        Answer {
            usage: AccountUsage {
                provider: id.0,
                name: id.1.clone(),
                report,
            },
            asked: true,
            at,
        }
    }

    /// What is known of a login whose token lapsed, without asking anybody.
    fn lapsed(id: &AccountId, at: i64) -> Answer {
        Answer {
            asked: false,
            ..answer(id, UsageReport::Expired, at)
        }
    }

    /// What a made-up service answers about an account at a time.
    type Service = Box<dyn Fn(&AccountId, i64) -> UsageReport>;

    /// The app as it runs, against such a service, on a clock of its own.
    struct Run {
        tracker: Tracker,
        accounts: Vec<Account>,
        now: i64,
        service: Service,
        /// Every request made, by whose and when.
        asked: Vec<(AccountId, i64)>,
        /// When each pass was made.
        passes: Vec<i64>,
        /// The parked accounts whose token lapsed, until a pass renews them.
        lapsed: Vec<AccountId>,
        /// A warm-up runs until then, and no pass renews anybody meanwhile.
        warming_until: i64,
    }

    impl Run {
        /// ben1, in use, to ben`n`, parked, none read yet.
        fn of(n: u32, service: impl Fn(&AccountId, i64) -> UsageReport + 'static) -> Self {
            Run {
                tracker: Tracker::default(),
                accounts: (1..=n)
                    .map(|n| Account {
                        id: ben(n),
                        in_use: n == 1,
                    })
                    .collect(),
                now: NOW,
                service: Box::new(service),
                asked: Vec::new(),
                passes: Vec::new(),
                lapsed: Vec::new(),
                warming_until: 0,
            }
        }

        fn ask(&mut self, ask: Ask) {
            let mut next = Some(ask);
            while let Some(ask) = next.take() {
                if self.tracker.ask(ask, &self.accounts, self.now) {
                    self.passes.push(self.now - NOW);
                    let plan = self.tracker.plan(ask, &self.accounts, self.now);
                    if self.now < self.warming_until {
                        self.tracker.renewals_put_off(&self.accounts);
                    } else {
                        self.lapsed.clear();
                    }
                    for account in &self.accounts {
                        if self.lapsed.contains(&account.id) {
                            self.tracker.take_in(vec![lapsed(&account.id, self.now)]);
                        } else if plan.wants(account.id.0, &account.id.1) {
                            self.asked.push((account.id.clone(), self.now));
                            let report = (self.service)(&account.id, self.now);
                            self.tracker
                                .take_in(vec![answer(&account.id, report, self.now)]);
                        }
                    }
                    next = self.tracker.ended();
                }
            }
        }

        /// Let `secs` pass, a tick at a time, with `each` in between.
        fn run(&mut self, secs: i64, mut each: impl FnMut(&mut Run)) {
            let end = self.now + secs;
            while self.now < end {
                self.now += TICK;
                self.ask(Ask::Tick);
                each(self);
            }
        }

        /// When ben`n` was asked about, in seconds since [`NOW`].
        fn times(&self, n: u32) -> Vec<i64> {
            self.asked
                .iter()
                .filter(|(id, _)| *id == ben(n))
                .map(|(_, at)| at - NOW)
                .collect()
        }

        fn shown(&self, n: u32) -> Shown {
            self.tracker
                .shown(&ben(n), self.now)
                .expect("something to show")
        }

        fn read_at(&self, n: u32) -> i64 {
            self.shown(n).read_at.expect("numbers")
        }

        /// Stop the app and start it again: all it goes on with is what it
        /// wrote down, read back from the file it writes.
        fn restart(&mut self) {
            let known: Vec<_> = self.accounts.iter().map(|a| a.id.clone()).collect();
            let engine = Engine::new(FakeHost::new());
            let mut state = State::default();
            state.accounts = known.iter().map(meta).collect();
            state.save(engine.host()).unwrap();
            let input = model::Input {
                revision: 1,
                now: self.now,
                tracker: &self.tracker,
                installed: &[],
                settings: &Default::default(),
                language: crate::i18n::Lang::En,
                autostart: false,
                warm: &[],
            };
            let snapshot = model::build(&engine, &input);
            let cache = crate::cli::cache_of(&snapshot, &self.tracker);
            usage_cache::save(engine.host(), &cache).unwrap();
            let kept = usage_cache::load(engine.host()).unwrap();
            self.tracker = Tracker::seeded(&kept, &known, self.now);
        }
    }

    fn meta(id: &AccountId) -> AccountMeta {
        AccountMeta {
            name: id.1.clone(),
            provider: id.0,
            label: None,
            parked_at: None,
            identity: None,
            plan: None,
        }
    }

    // ---- a day in the life

    /// What sent people here: five accounts, and Anthropic turns away the
    /// one in use for an hour, saying nothing of how long.
    fn an_hour_turned_away(looks: bool) -> Run {
        let from = NOW + 1;
        let mut run = Run::of(5, move |id, at| {
            if *id == ben(1) && (from..from + HOUR).contains(&at) {
                turned_away(None)
            } else {
                read(40.0)
            }
        });
        run.ask(Ask::Tick);
        let mut looked_at = NOW;
        run.run(HOUR, |run| {
            if looks && run.now - looked_at >= MIN {
                looked_at = run.now;
                run.ask(Ask::Look);
            }
            // Its numbers stay on screen the whole hour, with their own time.
            let ben1 = run.shown(1);
            assert_eq!(ben1.report, read(40.0));
            assert_eq!(ben1.read_at, Some(NOW));
            // And the others go on as if nothing happened.
            for n in 2..=5 {
                assert!(run.now - run.read_at(n) <= 10 * MIN, "ben{n}");
                assert_eq!(run.shown(n).late, None);
            }
        });
        run
    }

    #[test]
    fn an_account_turned_away_for_an_hour_keeps_its_numbers_and_is_left_alone() {
        let run = an_hour_turned_away(false);
        assert_eq!(run.shown(1).late, Some(turned_away(None)));
        // The first after three minutes, then after 6, 12, 15 and 15 more: six
        // requests in the hour, the good one included, where every five
        // minutes made thirteen.
        assert_eq!(run.times(1), [0, 3, 9, 21, 36, 51].map(|m| m * MIN));
        for n in 2..=5 {
            let every_ten: Vec<_> = (0..=6).map(|i| i * 10 * MIN).collect();
            assert_eq!(run.times(n), every_ten, "ben{n}");
        }
    }

    #[test]
    fn looking_at_the_window_every_minute_meanwhile_makes_nothing_worse() {
        let run = an_hour_turned_away(true);
        // The one turned away is asked about no more often for it.
        let mut asked = run.times(1);
        assert_eq!(asked.remove(1), MIN, "the first look, before any refusal");
        assert_eq!(asked, [0, 7, 19, 34, 49].map(|m| m * MIN));
        // Nor are the others asked about on every look because of it.
        for n in 2..=5 {
            let times = run.times(n);
            assert!(
                times.windows(2).all(|t| t[1] - t[0] >= 5 * MIN),
                "{times:?}"
            );
        }
    }

    #[test]
    fn the_time_a_service_names_is_kept_to_however_often_refresh_is_pressed() {
        let mut run = Run::of(1, |_, at| {
            if at < NOW + 600 {
                turned_away(Some(600))
            } else {
                read(12.0)
            }
        });
        run.ask(Ask::Tick);
        run.run(600 - TICK, |run| {
            run.ask(Ask::Hand);
            run.ask(Ask::Look);
        });
        assert_eq!(run.times(1), [0]);
        assert_eq!(run.shown(1).report, turned_away(Some(600)));
        run.now += TICK;
        run.ask(Ask::Hand);
        assert_eq!(run.times(1), [0, 600]);
        assert_eq!(run.shown(1).report, read(12.0));
    }

    #[test]
    fn once_let_in_again_an_account_is_back_on_its_pace_a_step_at_a_time() {
        // Turned away again and again.
        let mut run = Run::of(1, |_, at| {
            if at < NOW + 45 * MIN {
                turned_away(None)
            } else {
                read(12.0)
            }
        });
        run.ask(Ask::Tick);
        run.run(6 * HOUR, |_| {});
        let times = run.times(1);
        let waits: Vec<_> = times.windows(2).map(|t| (t[1] - t[0]) / MIN).collect();
        assert_eq!(
            waits[..14],
            [6, 12, 15, 15, 15, 15, 12, 12, 12, 6, 6, 6, 3, 3]
        );
    }

    #[test]
    fn a_computer_waking_up_asks_about_everybody_at_once_and_only_once() {
        let mut run = Run::of(5, |_, _| read(40.0));
        run.ask(Ask::Tick);
        run.asked.clear();
        run.now += 3 * HOUR;
        run.ask(Ask::Tick);
        assert_eq!(run.asked.len(), 5);
        run.ask(Ask::Tick);
        run.now += TICK;
        run.ask(Ask::Tick);
        assert_eq!(run.asked.len(), 5);
    }

    #[test]
    fn a_limit_past_its_reset_has_only_its_own_account_asked_about() {
        let reset = NOW + 4 * MIN;
        let mut run = Run::of(3, move |id, _| {
            let resets_at = (*id == ben(2)).then_some(reset);
            UsageReport::Ok(Usage {
                windows: vec![window(100.0, resets_at)],
                ..Usage::default()
            })
        });
        run.ask(Ask::Tick);
        run.run(9 * MIN, |_| {});
        assert_eq!(run.times(2), [0, 4 * MIN + 30]);
        assert_eq!(run.times(3), [0]);
        assert_eq!(run.times(1), [0, 3 * MIN, 6 * MIN, 9 * MIN]);
    }

    #[test]
    fn without_a_network_everybody_is_tried_again_soon_and_then_less_often() {
        let back = NOW + 16 * MIN;
        let mut run = Run::of(
            2,
            move |_, at| if at < back { offline() } else { read(40.0) },
        );
        run.ask(Ask::Tick);
        run.run(40 * MIN, |_| {});
        // The parked one: after 1, 2, 4 and 8 minutes, then not at all until
        // its ordinary turn, which is every ten.
        assert_eq!(run.times(2), [0, 1, 3, 7, 15, 25, 35].map(|m| m * MIN));
        // The one in use never waits longer than its three.
        assert_eq!(
            run.times(1)[..8],
            [0, 1, 3, 6, 9, 12, 15, 18].map(|m| m * MIN)
        );
        assert_eq!((run.shown(1).late, run.shown(2).late), (None, None));
    }

    // ---- passes made while a warm-up keeps parked logins from being renewed

    #[test]
    fn a_login_that_lapsed_keeps_its_numbers_until_the_warm_up_is_over_and_is_then_read() {
        let mut run = Run::of(2, |_, _| read(40.0));
        run.ask(Ask::Tick);
        run.run(9 * MIN, |_| {});
        run.passes.clear();
        run.lapsed.push(ben(2));
        run.warming_until = NOW + 12 * MIN;
        run.run(3 * MIN, |run| {
            let ben2 = run.shown(2);
            assert_eq!((ben2.report, ben2.late), (read(40.0), None));
        });
        // Its turn came after ten minutes, and then every half a minute: not
        // on every tick, and not ten minutes later.
        assert_eq!(run.passes, [600, 630, 660, 690, 720]);
        assert_eq!(run.times(2), [0, 720]);
        assert_eq!(run.read_at(2), NOW + 720);
        // Read, it is back on its pace.
        assert_eq!(run.tracker.next_at(&ben(2), false, run.now), NOW + 1320);
    }

    #[test]
    fn a_login_that_lapsed_before_its_turn_makes_no_pass_of_its_own() {
        let mut run = Run::of(2, |_, _| read(40.0));
        run.ask(Ask::Tick);
        run.lapsed.push(ben(2));
        run.warming_until = NOW + 4 * MIN;
        run.run(10 * MIN, |run| {
            assert_eq!(run.shown(2).report, read(40.0));
        });
        // Those of the one in use, and one when its own turn came.
        assert_eq!(run.passes, [0, 180, 360, 540, 600]);
        assert_eq!(run.times(2), [0, 600]);
    }

    #[test]
    fn refresh_pressed_during_a_warm_up_reads_a_lapsed_login_soon_after() {
        let mut run = Run::of(2, |_, _| read(40.0));
        run.ask(Ask::Tick);
        run.now += MIN;
        run.lapsed.push(ben(2));
        run.warming_until = run.now + 40;
        run.ask(Ask::Hand);
        assert_eq!(run.shown(2).report, read(40.0));
        assert_eq!(run.tracker.next_at(&ben(2), false, run.now), NOW + 90);
        run.run(MIN, |_| {});
        assert_eq!(run.passes, [0, 60, 90, 120]);
        assert_eq!(run.times(2), [0, 120]);
    }

    #[test]
    fn a_lapsed_login_never_read_before_is_tried_again_soon_and_not_left_unread() {
        let mut run = Run::of(2, |_, _| read(40.0));
        run.lapsed.push(ben(2));
        run.warming_until = NOW + 50;
        run.ask(Ask::Tick);
        assert_eq!(run.tracker.shown(&ben(2), NOW), None);
        assert_eq!(run.tracker.next_at(&ben(2), false, NOW), NOW + 30);
        run.run(MIN, |_| {});
        assert_eq!(run.passes, [0, 30, 60]);
        assert_eq!(run.times(2), [60]);
        assert_eq!(run.shown(2).report, read(40.0));
    }

    #[test]
    fn only_a_parked_claude_code_login_found_lapsed_is_no_news() {
        let mut run = Run::of(4, |_, _| read(40.0));
        let codex = (ProviderId::Codex, "ben2".to_owned());
        run.accounts.push(Account {
            id: codex.clone(),
            in_use: false,
        });
        run.ask(Ask::Tick);
        run.now += 10 * MIN;
        // ben4's could not be renewed when that was last tried.
        run.tracker.renewals.note(
            &[("ben4".into(), pitstop_core::engine::Renewal::Refused)],
            NOW,
        );
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, run.now));
        run.tracker.plan(Ask::Tick, &run.accounts, run.now);
        run.tracker.renewals_put_off(&run.accounts);
        run.tracker.take_in(vec![
            lapsed(&ben(1), run.now),
            answer(&ben(2), read(50.0), run.now),
            answer(&ben(3), turned_away(None), run.now),
            lapsed(&ben(4), run.now),
            lapsed(&codex, run.now),
        ]);
        run.tracker.ended();
        // The one in use is Claude Code's to renew, and nobody renews Codex's.
        assert_eq!(run.shown(1).report, UsageReport::Expired);
        let of_codex = run.tracker.shown(&codex, run.now).unwrap();
        assert_eq!(of_codex.report, UsageReport::Expired);
        assert_eq!(run.shown(2).report, read(50.0));
        assert_eq!(run.shown(3).late, Some(turned_away(None)));
        assert_eq!(run.shown(4).report, UsageReport::Unauthorized);
        let next_at = |id: &AccountId, in_use| run.tracker.next_at(id, in_use, run.now) - run.now;
        assert_eq!(next_at(&ben(1), true), 5 * MIN);
        assert_eq!(next_at(&codex, false), 5 * MIN);
        assert_eq!(next_at(&ben(3), false), 20 * MIN);
    }

    #[test]
    fn once_logins_can_be_renewed_again_one_still_lapsed_is_news() {
        let (mut run, _) = mid_pass();
        run.tracker.renewals_put_off(&run.accounts);
        run.tracker.take_in(vec![lapsed(&ben(2), run.now)]);
        run.tracker.ended();
        assert_eq!(run.shown(2).report, read(40.0));
        run.now += 30;
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, run.now));
        run.tracker.plan(Ask::Tick, &run.accounts, run.now);
        run.tracker.take_in(vec![lapsed(&ben(2), run.now)]);
        run.tracker.ended();
        assert_eq!(run.shown(2).report, UsageReport::Expired);
        assert_eq!(
            run.tracker.next_at(&ben(2), false, run.now),
            run.now + 5 * MIN
        );
    }

    #[test]
    fn a_lapsed_login_left_for_later_goes_by_what_became_of_it_meanwhile() {
        // Renamed, it is the same login.
        let (mut run, _) = mid_pass();
        run.tracker.renewals_put_off(&run.accounts);
        run.tracker.rename(&ben(2), &ben(7));
        run.tracker.take_in(vec![lapsed(&ben(2), run.now)]);
        run.tracker.ended();
        assert_eq!(run.shown(7).report, read(40.0));
        assert_eq!(run.tracker.next_at(&ben(7), false, run.now), run.now + 30);
        // Signed in to again, there is nothing to wait for.
        let (mut run, _) = mid_pass();
        run.tracker.renewals_put_off(&run.accounts);
        run.tracker.new_login(&ben(2));
        run.tracker.take_in(vec![lapsed(&ben(2), run.now)]);
        run.tracker.ended();
        assert_eq!(run.tracker.next_at(&ben(2), false, run.now), run.now);
    }

    // ---- a parked login lent to a warm-up, which may renew it

    #[test]
    fn an_account_whose_login_is_lent_is_left_alone_until_it_is_back() {
        let mut run = Run::of(3, |_, _| read(40.0));
        run.ask(Ask::Tick);
        run.passes.clear();
        run.now += 9 * MIN;
        run.tracker.lend(&ben(2));
        run.run(2 * MIN, |run| run.ask(Ask::Hand));
        assert_eq!(run.times(2), [0], "nor by hand");
        assert_eq!(run.shown(2).report, read(40.0));
        assert_eq!(run.times(3)[..2], [0, 9 * MIN + TICK], "the others are not");
        // Its turn came meanwhile: that is no reason for a pass on every tick.
        let mut run = Run::of(1, |_, _| read(40.0));
        run.accounts[0].in_use = false;
        run.ask(Ask::Tick);
        run.tracker.lend(&ben(1));
        run.run(12 * MIN, |_| {});
        assert_eq!(run.passes, [0]);
        // Back, it is read at the next look.
        run.tracker.returned();
        run.run(MIN, |_| {});
        assert_eq!(run.times(1), [0, 12 * MIN + TICK]);
    }

    #[test]
    fn a_login_turned_down_after_it_was_lent_is_no_news() {
        for turned_down in [UsageReport::Unauthorized, UsageReport::Expired] {
            for back_before_the_answer in [false, true] {
                // The pass had asked before it was lent.
                let (mut run, _) = mid_pass();
                run.tracker.lend(&ben(2));
                if back_before_the_answer {
                    run.tracker.returned();
                }
                run.tracker
                    .take_in(vec![answer(&ben(2), turned_down.clone(), run.now)]);
                assert_eq!(run.tracker.ended(), None);
                let ben2 = run.shown(2);
                assert_eq!((ben2.report, ben2.late), (read(40.0), None));
                run.tracker.returned();
                // Asked again soon, with the login it has by then.
                assert_eq!(run.tracker.next_at(&ben(2), false, run.now), run.now + 30);
                run.now += 30;
                assert!(run.tracker.ask(Ask::Tick, &run.accounts, run.now));
                run.tracker.plan(Ask::Tick, &run.accounts, run.now);
                run.tracker
                    .take_in(vec![answer(&ben(2), turned_down.clone(), run.now)]);
                assert_eq!(run.shown(2).report, turned_down, "and that is news");
            }
        }
    }

    #[test]
    fn a_login_found_lapsed_while_it_was_lent_is_no_news_even_once_it_is_back() {
        let mut run = Run::of(2, |_, _| read(40.0));
        run.ask(Ask::Tick);
        run.now += 10 * MIN;
        // Lent before the pass, back while it is under way.
        run.tracker.lend(&ben(2));
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, run.now));
        run.tracker.plan(Ask::Tick, &run.accounts, run.now);
        run.tracker.returned();
        run.tracker.take_in(vec![lapsed(&ben(2), run.now)]);
        run.tracker.ended();
        assert_eq!(run.shown(2).report, read(40.0));
        // Its turn had come, and it still has it.
        assert!(run.tracker.next_at(&ben(2), false, run.now) <= run.now);
    }

    #[test]
    fn anything_else_that_comes_of_a_lent_login_counts_as_usual() {
        let (mut run, _) = mid_pass();
        run.tracker.lend(&ben(2));
        // The one in use has its own login.
        run.tracker.take_in(vec![
            answer(&ben(1), UsageReport::Unauthorized, run.now),
            answer(&ben(2), read(50.0), run.now),
        ]);
        run.tracker.ended();
        assert_eq!(run.shown(1).report, UsageReport::Unauthorized);
        assert_eq!(run.shown(2).report, read(50.0));

        let (mut run, _) = mid_pass();
        run.tracker.lend(&ben(2));
        run.tracker
            .take_in(vec![answer(&ben(2), turned_away(None), run.now)]);
        run.tracker.ended();
        assert_eq!(run.shown(2).late, Some(turned_away(None)));
        run.tracker.returned();
        assert_eq!(
            run.tracker.next_at(&ben(2), false, run.now),
            run.now + 20 * MIN
        );
    }

    #[test]
    fn a_loan_goes_by_what_becomes_of_its_account_meanwhile() {
        // Renamed, it is the same login, and so is the one asked about.
        let (mut run, _) = mid_pass();
        run.tracker.lend(&ben(2));
        run.tracker.rename(&ben(2), &ben(7));
        run.tracker
            .take_in(vec![answer(&ben(2), UsageReport::Unauthorized, run.now)]);
        run.tracker.ended();
        assert_eq!(run.shown(7).report, read(40.0));
        run.accounts[1].id = ben(7);
        run.run(5 * MIN, |_| {});
        assert!(run.times(7).is_empty());
        run.tracker.returned();
        run.run(TICK, |_| {});
        assert_eq!(run.times(7), [15 * MIN + TICK]);

        // Signed in to again, removed, or gone from the command line, what
        // bears its name has another login, and that isn't lent.
        let gone: [fn(&mut Tracker); 3] = [
            |tracker| tracker.new_login(&ben(2)),
            |tracker| tracker.forget(&ben(2)),
            |tracker| tracker.keep_only(&[ben(1)]),
        ];
        for gone in gone {
            let mut run = Run::of(2, |_, _| read(40.0));
            run.ask(Ask::Tick);
            run.tracker.lend(&ben(2));
            gone(&mut run.tracker);
            run.run(TICK, |_| {});
            assert_eq!(run.times(2), [0, TICK]);
        }
    }

    // ---- a switch or a warm-up while a pass is under way

    #[test]
    fn an_account_switched_to_during_a_pass_is_asked_about_once_more_after_it() {
        let mut run = mid_pass().0;
        let asked_at = run.now;
        run.now += 2;
        run.tracker.nudge(&ben(2));
        // The answer to a request from before the switch.
        run.tracker
            .take_in(vec![answer(&ben(2), read(50.0), run.now)]);
        run.tracker.ended();
        assert_eq!(run.shown(2).report, read(50.0));
        assert_eq!(run.tracker.next_at(&ben(2), false, run.now), asked_at + 30);
        run.asked.clear();
        run.run(9 * MIN, |_| {});
        assert_eq!(run.times(2), [asked_at - NOW + 30 + 2], "once, and no more");
    }

    #[test]
    fn a_nudge_goes_by_what_becomes_of_its_account_during_the_pass() {
        // Renamed since.
        let mut run = mid_pass().0;
        run.tracker.nudge(&ben(2));
        run.tracker.rename(&ben(2), &ben(7));
        run.tracker
            .take_in(vec![answer(&ben(2), read(50.0), run.now)]);
        run.tracker.ended();
        assert_eq!(run.tracker.next_at(&ben(7), false, run.now), run.now + 30);
        // Never asked about before this pass, or with nothing come of it.
        for answers in [vec![answer(&ben(2), read(50.0), NOW)], vec![]] {
            let mut run = Run::of(2, |_, _| read(40.0));
            assert!(run.tracker.ask(Ask::Tick, &run.accounts, NOW));
            run.tracker.plan(Ask::Tick, &run.accounts, NOW);
            run.tracker.nudge(&ben(2));
            run.tracker.take_in(answers);
            run.tracker.ended();
            assert_eq!(run.tracker.next_at(&ben(2), false, NOW), NOW + 30);
        }
    }

    #[test]
    fn a_nudge_outlives_what_was_known_without_asking_before_it_and_not_after() {
        // Its login had lapsed when the pass looked, and Claude Code renews
        // it once it is switched to.
        let (mut run, _) = mid_pass();
        run.tracker.nudge(&ben(2));
        run.tracker.take_in(vec![lapsed(&ben(2), run.now)]);
        run.tracker.ended();
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, run.now + TICK));
        // Looked at since, there is nothing more to look for, not on every
        // tick at any rate.
        run.now += TICK;
        run.tracker.plan(Ask::Tick, &run.accounts, run.now);
        run.tracker.take_in(vec![
            lapsed(&ben(2), run.now),
            answer(&ben(1), read(1.0), run.now),
        ]);
        run.tracker.ended();
        assert!(!run.tracker.ask(Ask::Tick, &run.accounts, run.now + TICK));
        assert_eq!(
            run.tracker.next_at(&ben(2), false, run.now),
            run.now + 5 * MIN
        );
    }

    // ---- what happens to an account while a pass is under way

    /// ben1 read at [`NOW`], and a pass over ben1 and ben2 under way.
    fn mid_pass() -> (Run, Plan) {
        let mut run = Run::of(2, |_, _| read(40.0));
        run.ask(Ask::Tick);
        run.now += 10 * MIN;
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, run.now));
        let plan = run.tracker.plan(Ask::Tick, &run.accounts, run.now);
        assert!(plan.wants(ProviderId::ClaudeCode, "ben1"));
        (run, plan)
    }

    fn wants(tracker: &mut Tracker, id: &AccountId, now: i64) -> bool {
        tracker.pacer.wants(id, false, Ask::Tick, now)
    }

    #[test]
    fn an_account_forgotten_during_a_pass_does_not_come_back_with_its_answer() {
        let (mut run, _) = mid_pass();
        run.tracker.forget(&ben(1));
        run.tracker.take_in(vec![
            answer(&ben(1), read(77.0), run.now),
            answer(&ben(2), read(50.0), run.now),
        ]);
        assert_eq!(run.tracker.shown(&ben(1), run.now), None);
        assert_eq!(run.shown(2).report, read(50.0));
        run.tracker.ended();
        // Another account of that name is one never asked about.
        assert!(wants(&mut run.tracker, &ben(1), run.now + 1));
    }

    #[test]
    fn an_answer_made_with_the_old_login_is_not_the_new_one_s() {
        let (mut run, _) = mid_pass();
        run.tracker.new_login(&ben(1));
        // The new login is asked about after this pass, not left for later.
        assert!(!run.tracker.ask(Ask::Tick, &run.accounts, run.now));
        run.tracker
            .take_in(vec![answer(&ben(1), UsageReport::Unauthorized, run.now)]);
        assert_eq!(run.shown(1).report, read(40.0));
        assert_eq!(run.tracker.ended(), Some(Ask::Tick));
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, run.now));
        let plan = run.tracker.plan(Ask::Tick, &run.accounts, run.now);
        assert!(plan.wants(ProviderId::ClaudeCode, "ben1"));
        // And that answer is its own.
        run.tracker
            .take_in(vec![answer(&ben(1), read(3.0), run.now)]);
        assert_eq!(run.shown(1).report, read(3.0));
    }

    #[test]
    fn an_account_just_added_is_asked_about_right_after_the_pass_under_way() {
        let (mut run, _) = mid_pass();
        run.tracker.forget(&ben(3));
        run.accounts.push(Account {
            id: ben(3),
            in_use: false,
        });
        assert!(!run.tracker.ask(Ask::Tick, &run.accounts, run.now + 1));
        run.tracker.take_in(vec![
            answer(&ben(1), read(77.0), run.now + 2),
            answer(&ben(2), read(50.0), run.now + 2),
        ]);
        assert_eq!(run.tracker.ended(), Some(Ask::Tick));
        // Without waiting for a turn, and it alone.
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, run.now + 2));
        let plan = run.tracker.plan(Ask::Tick, &run.accounts, run.now + 2);
        let wanted = [1, 2, 3].map(|n| plan.wants(ProviderId::ClaudeCode, &ben(n).1));
        assert_eq!(wanted, [false, false, true]);
    }

    #[test]
    fn an_account_renamed_during_a_pass_gets_its_answer_under_its_new_name() {
        let (mut run, _) = mid_pass();
        run.tracker.rename(&ben(1), &ben(7));
        run.tracker.rename(&ben(7), &ben(8));
        // Its old name goes to another account before the answers are in.
        run.tracker.forget(&ben(1));
        run.tracker
            .take_in(vec![answer(&ben(1), read(77.0), run.now)]);
        assert_eq!(run.tracker.shown(&ben(1), run.now), None);
        assert_eq!(run.tracker.shown(&ben(7), run.now), None);
        assert_eq!(run.shown(8).report, read(77.0));
        assert!(!wants(&mut run.tracker, &ben(8), run.now + 1));
    }

    #[test]
    fn a_login_that_cannot_be_renewed_asks_for_a_sign_in_as_its_answer_comes() {
        use pitstop_core::engine::Renewal;
        let (mut run, _) = mid_pass();
        run.tracker
            .renewals
            .note(&[("ben1".into(), Renewal::Refused)], run.now);
        // Renamed before its answer is in, it is the same login still.
        run.tracker.rename(&ben(1), &ben(7));
        let lapsed = |n| Answer {
            asked: false,
            ..answer(&ben(n), UsageReport::Expired, NOW + 10 * MIN)
        };
        run.tracker.take_in(vec![lapsed(1), lapsed(2)]);
        assert_eq!(run.shown(7).report, UsageReport::Unauthorized);
        assert_eq!(run.shown(2).report, UsageReport::Expired);
        // Signed in to again, it only lapsed the next time it does.
        run.tracker.new_login(&ben(7));
        run.tracker.ended();
        assert_eq!(run.tracker.shown(&ben(7), run.now), None);
        run.tracker.take_in(vec![lapsed(7)]);
        assert_eq!(run.shown(7).report, UsageReport::Expired);
    }

    #[test]
    fn an_account_removed_from_the_command_line_leaves_nothing_behind() {
        let (mut run, _) = mid_pass();
        run.tracker.take_in(vec![
            answer(&ben(1), read(77.0), run.now),
            answer(&ben(2), read(50.0), run.now),
        ]);
        let refused = [("ben1".to_owned(), pitstop_core::engine::Renewal::Refused)];
        run.tracker.renewals.note(&refused, run.now);
        run.tracker.keep_only(&[ben(2)]);
        run.tracker.ended();
        assert!(run.tracker.renewals.due("ben1", run.now + 1));
        assert_eq!(run.tracker.shown(&ben(1), run.now), None);
        assert!(wants(&mut run.tracker, &ben(1), run.now + 1));
        assert!(!wants(&mut run.tracker, &ben(2), run.now + 1));
    }

    #[test]
    fn a_pass_that_ended_without_its_answers_is_not_made_again_at_once() {
        let (mut run, _) = mid_pass();
        run.tracker
            .take_in(vec![answer(&ben(2), read(50.0), run.now)]);
        run.tracker.ended();
        assert!(!run.tracker.reading());
        // ben1's numbers stand, and its turn comes round as usual.
        assert_eq!(run.shown(1).report, read(40.0));
        assert!(!run.tracker.ask(Ask::Tick, &run.accounts, run.now + TICK));
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, run.now + 3 * MIN));
        // One given a new login meanwhile is not taken for asked about.
        let (mut run, _) = mid_pass();
        run.tracker.new_login(&ben(1));
        run.tracker.ended();
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, run.now + 1));
    }

    #[test]
    fn an_account_known_without_asking_starts_no_pass_of_its_own_on_every_tick() {
        let mut run = Run::of(1, |_, _| UsageReport::Expired);
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, NOW));
        run.tracker.plan(Ask::Tick, &run.accounts, NOW);
        run.tracker.take_in(vec![Answer {
            asked: false,
            ..answer(&ben(1), UsageReport::Expired, NOW)
        }]);
        run.tracker.ended();
        assert!(!run.tracker.ask(Ask::Tick, &run.accounts, NOW + TICK));
        assert!(!run.tracker.ask(Ask::Tick, &run.accounts, NOW + 5 * MIN - 1));
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, NOW + 5 * MIN));
    }

    #[test]
    fn a_login_good_again_before_its_turn_starts_no_pass_on_every_tick() {
        // Turned away, then lapsed, then renewed while it still has to wait.
        let mut run = Run::of(1, |_, _| turned_away(None));
        run.accounts[0].in_use = false;
        run.ask(Ask::Tick);
        run.tracker.ask(Ask::Hand, &run.accounts, NOW + MIN);
        run.tracker.plan(Ask::Hand, &run.accounts, NOW + MIN);
        run.tracker.take_in(vec![Answer {
            asked: false,
            ..answer(&ben(1), UsageReport::Expired, NOW + MIN)
        }]);
        run.tracker.ended();
        // Looked at again after five minutes, it is no longer known without
        // asking, and not its turn to be asked about: nothing comes of it.
        let at = NOW + 6 * MIN;
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, at));
        let plan = run.tracker.plan(Ask::Tick, &run.accounts, at);
        assert!(!plan.wants(ProviderId::ClaudeCode, "ben1"));
        run.tracker.ended();
        assert!(!run.tracker.ask(Ask::Tick, &run.accounts, at + TICK));
        assert_eq!(run.tracker.next_at(&ben(1), false, at), NOW + 20 * MIN);
    }

    #[test]
    fn only_what_this_pass_read_is_given_for_its_plans() {
        let (mut run, _) = mid_pass();
        run.tracker
            .take_in(vec![answer(&ben(2), read(50.0), run.now)]);
        let names: Vec<_> = run
            .tracker
            .read_this_pass()
            .into_iter()
            .map(|u| u.name)
            .collect();
        assert_eq!(names, ["ben2"]);
    }

    #[test]
    fn claude_code_s_figures_are_only_for_the_account_it_is_using() {
        let mut run = Run::of(2, |_, _| read(40.0));
        run.ask(Ask::Tick);
        let of = |account: &str| claude_live::Reading {
            account: account.into(),
            saved_at: NOW + 5,
            limits: vec![claude_live::Limit {
                label: "5h".into(),
                percent: 60.0,
                resets_at: Some(NOW + HOUR),
            }],
        };
        let accounts = run.accounts.clone();
        // ben2 was switched away from since they were written down.
        assert!(!run.tracker.figures(&of("ben2"), &accounts, NOW + 6));
        assert_eq!(run.shown(2).report, read(40.0));
        assert!(run.tracker.figures(&of("ben1"), &accounts, NOW + 6));
        assert_eq!(run.read_at(1), NOW + 5);
        // They come at no cost, and leave the reads as they were.
        assert_eq!(run.tracker.next_at(&ben(1), true, NOW + 6), NOW + 3 * MIN);
    }

    // ---- a restart

    /// Every question about ben1's turn over the seven hours from `now` on:
    /// when it is, and whether each ask at each moment asks about it.
    fn turns(tracker: &Tracker, now: i64) -> Vec<(i64, i64, [bool; 3])> {
        (now..now + 7 * HOUR)
            .step_by(20)
            .flat_map(|at| [true, false].map(|in_use| (at, in_use)))
            .map(|(at, in_use)| {
                let wants = |ask| tracker.pacer.wants(&ben(1), in_use, ask, at);
                let asks = [Ask::Tick, Ask::Look, Ask::Hand].map(wants);
                (at, tracker.next_at(&ben(1), in_use, at), asks)
            })
            .collect()
    }

    /// ben1, in use, asked about each time its turn comes and answered with
    /// `reports`, one after the other.
    fn answered_with(reports: &[UsageReport]) -> Run {
        let mut run = Run::of(1, |_, _| UsageReport::Expired);
        for (n, report) in reports.iter().enumerate() {
            if n > 0 {
                run.now = run.tracker.next_at(&ben(1), true, run.now);
            }
            let report = report.clone();
            run.service = Box::new(move |_, _| report.clone());
            run.ask(Ask::Tick);
        }
        assert_eq!(run.asked.len(), reports.len());
        run
    }

    #[test]
    fn an_account_turned_away_has_its_turns_after_a_restart_as_if_there_had_been_none() {
        let away = turned_away;
        let histories = [
            // Turned away once, again, and more often than makes a difference.
            vec![read(40.0), away(None)],
            vec![read(40.0), away(None), away(None)],
            vec![read(40.0), away(None), away(None), away(None), away(None)],
            // Told when to come back: sooner than its own wait, later, and
            // later than anybody is taken at their word.
            vec![read(40.0), away(Some(60))],
            vec![read(40.0), away(Some(3 * HOUR))],
            vec![read(40.0), away(None), away(Some(9 * HOUR))],
            // Never read at all.
            vec![away(None)],
            // Let in again, and on its way back to its ordinary pace.
            vec![away(None), away(None), read(40.0)],
            vec![away(None), away(None), read(40.0), read(41.0)],
            vec![away(None), away(None), read(1.0), read(2.0), read(3.0)],
            // Back on it.
            vec![away(None), read(1.0), read(2.0), read(3.0)],
        ];
        for history in histories {
            for wait in [0, 30, 90, 10 * MIN] {
                let mut run = answered_with(&history);
                run.now += wait;
                let (turns_before, before) = (turns(&run.tracker, run.now), run.shown(1));
                run.restart();
                let (turns_after, after) = (turns(&run.tracker, run.now), run.shown(1));
                assert!(turns_after == turns_before, "{wait} s after {history:?}");
                // Its numbers and their time, and that it was turned away.
                assert_eq!(after.read_at, before.read_at);
                assert_eq!(after.late.is_some(), before.late.is_some());
                assert_eq!(after.read_at.is_none(), after.report == away(None));
            }
        }
    }

    #[test]
    fn refresh_after_a_restart_waits_no_longer_than_before_it_for_one_turned_away() {
        let mut run = answered_with(&[read(40.0), turned_away(None), turned_away(None)]);
        let refused_at = run.now;
        run.restart();
        assert_eq!(run.shown(1).late, Some(turned_away(None)));
        assert_eq!(
            run.tracker.next_at(&ben(1), true, run.now),
            refused_at + 12 * MIN
        );
        run.asked.clear();
        run.now = refused_at + MIN;
        run.ask(Ask::Hand);
        assert!(run.asked.is_empty());
        run.now = refused_at + 2 * MIN;
        run.ask(Ask::Hand);
        assert_eq!(run.asked, [(ben(1), refused_at + 2 * MIN)]);

        // Only a time the service named holds it back for longer.
        let mut run = answered_with(&[read(40.0), turned_away(Some(HOUR))]);
        let refused_at = run.now;
        run.restart();
        run.asked.clear();
        run.now = refused_at + HOUR - 1;
        run.ask(Ask::Hand);
        assert!(run.asked.is_empty());
        run.now = refused_at + HOUR;
        run.ask(Ask::Hand);
        assert_eq!(run.asked, [(ben(1), refused_at + HOUR)]);
    }

    #[test]
    fn however_often_the_app_is_restarted_nobody_is_asked_about_more_or_less_often() {
        // ben1 turned away for the first hour, and then let in again.
        let service = |id: &AccountId, at: i64| {
            if *id == ben(1) && at < NOW + HOUR {
                turned_away(None)
            } else {
                read(40.0)
            }
        };
        let mut never = Run::of(3, service);
        never.ask(Ask::Tick);
        never.run(5 * HOUR, |_| {});
        let mut often = Run::of(3, service);
        often.ask(Ask::Tick);
        often.run(5 * HOUR, |run| {
            if (run.now - NOW) % (4 * MIN) == 0 {
                run.restart();
            }
        });
        assert_eq!(often.asked, never.asked);
        assert_eq!(often.times(1)[..5], [0, 6, 18, 33, 48].map(|m| m * MIN));
    }

    #[test]
    fn claude_code_s_figures_shown_since_put_off_nobody_s_turn_after_a_restart() {
        for history in [
            [turned_away(None), turned_away(None)],
            [turned_away(None), read(40.0)],
        ] {
            let mut run = answered_with(&history);
            run.now += 5 * MIN;
            let live = claude_live::Reading {
                account: "ben1".into(),
                saved_at: run.now,
                limits: vec![claude_live::Limit {
                    label: "5h".into(),
                    percent: 60.0,
                    resets_at: Some(NOW + 9 * HOUR),
                }],
            };
            assert!(run.tracker.figures(&live, &run.accounts, run.now));
            let before = turns(&run.tracker, run.now);
            run.restart();
            assert_eq!(run.read_at(1), run.now);
            assert!(turns(&run.tracker, run.now) == before, "{history:?}");
        }
    }

    #[test]
    fn one_let_in_again_whose_last_read_failed_is_read_at_once_after_a_restart() {
        // As any account whose last read failed: nothing says any more why
        // its numbers are not newer. How it is eased back stands.
        for failed in [offline(), UsageReport::Failed("500".into())] {
            let mut run = answered_with(&[
                read(40.0),
                turned_away(None),
                turned_away(None),
                failed.clone(),
            ]);
            run.restart();
            assert_eq!((run.read_at(1), run.shown(1).late), (NOW, None));
            assert!(run.tracker.next_at(&ben(1), true, run.now) <= run.now);
            run.service = Box::new(|_, _| read(41.0));
            run.ask(Ask::Tick);
            assert_eq!(run.shown(1).report, read(41.0));
            let next_at = run.tracker.next_at(&ben(1), true, run.now);
            assert_eq!(next_at, run.now + 12 * MIN);
        }
    }

    #[test]
    fn a_login_that_lapsed_since_it_was_turned_away_is_found_out_at_once_after_a_restart() {
        let mut run = Run::of(1, |_, _| turned_away(Some(HOUR)));
        run.accounts[0].in_use = false;
        run.ask(Ask::Tick);
        run.now += 5 * MIN;
        run.lapsed.push(ben(1));
        // A pass that finds it lapsed, by hand as its turn is far off.
        assert!(run.tracker.ask(Ask::Hand, &run.accounts, run.now));
        run.tracker.plan(Ask::Hand, &run.accounts, run.now);
        run.tracker.take_in(vec![lapsed(&ben(1), run.now)]);
        run.tracker.ended();
        assert_eq!(run.shown(1).report, UsageReport::Expired);
        run.restart();
        // One look at the logins now, which asks nobody before its time.
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, run.now));
        let plan = run.tracker.plan(Ask::Tick, &run.accounts, run.now);
        assert!(!plan.wants(ProviderId::ClaudeCode, "ben1"));
        run.tracker.ended();
        assert!(!run.tracker.ask(Ask::Tick, &run.accounts, run.now + TICK));
        let next_at = run.tracker.next_at(&ben(1), false, run.now);
        assert_eq!(next_at, NOW + HOUR);
    }

    #[test]
    fn a_turn_put_off_when_the_app_stopped_is_had_as_soon_as_it_is_back() {
        let mut run = Run::of(2, |_, _| turned_away(None));
        run.ask(Ask::Tick);
        run.now += 20 * MIN;
        assert!(run.tracker.ask(Ask::Tick, &run.accounts, run.now));
        run.tracker.plan(Ask::Tick, &run.accounts, run.now);
        run.tracker.renewals_put_off(&run.accounts);
        run.tracker.take_in(vec![lapsed(&ben(2), run.now)]);
        run.tracker.ended();
        assert_eq!(run.tracker.next_at(&ben(2), false, run.now), run.now + 30);
        run.restart();
        assert_eq!(run.tracker.next_at(&ben(2), false, run.now), run.now);
        // Had it, it waits as long as it would have.
        run.ask(Ask::Tick);
        assert_eq!(
            run.tracker.next_at(&ben(2), false, run.now),
            run.now + 30 * MIN
        );
    }

    fn kept(n: u32, read_at: Option<i64>, turned_away: Option<TurnedAway>) -> AccountCache {
        AccountCache {
            name: format!("ben{n}"),
            status: status::OK.into(),
            windows: vec![WindowCache {
                label: "5h".into(),
                percent: 40.0,
                resets_at: Some(NOW + HOUR),
                length_secs: Some(18_000),
                idle: false,
            }],
            read_at,
            turned_away,
            ..AccountCache::default()
        }
    }

    fn cache(provider: ProviderId, accounts: Vec<AccountCache>) -> Cache {
        Cache {
            read_at: Some(NOW - 5 * MIN),
            tools: vec![ToolCache {
                provider: provider.as_str().into(),
                accounts,
            }],
        }
    }

    #[test]
    fn the_last_run_s_numbers_are_taken_up_with_their_times() {
        let accounts = vec![
            kept(1, Some(NOW - 2 * MIN), None),
            // as a version before 0.9.0 left it: the file's time stands for it
            kept(2, None, None),
        ];
        let known = [ben(1), ben(2)];
        let tracker = Tracker::seeded(&cache(ProviderId::ClaudeCode, accounts), &known, NOW);
        let ben1 = tracker.shown(&ben(1), NOW).unwrap();
        assert_eq!((ben1.read_at, ben1.late), (Some(NOW - 2 * MIN), None));
        let UsageReport::Ok(usage) = ben1.report else {
            panic!("numbers");
        };
        assert_eq!(usage.windows[0].percent, 40.0);
        assert_eq!(usage.windows[0].length_secs, Some(18_000));
        assert_eq!(
            tracker.shown(&ben(2), NOW).unwrap().read_at,
            Some(NOW - 5 * MIN)
        );
        // Nobody is asked about before their turn for the restart.
        assert_eq!(tracker.next_at(&ben(1), true, NOW), NOW + MIN);
        assert_eq!(tracker.next_at(&ben(2), false, NOW), NOW + 5 * MIN);
        assert!(!tracker.reading());
    }

    #[test]
    fn numbers_too_old_to_trust_their_date_or_nobody_s_are_not_taken_up() {
        let mut refused = kept(4, Some(NOW - MIN), None);
        refused.status = status::REFUSED.into();
        let accounts = vec![
            kept(1, Some(NOW - 24 * HOUR - 1), None),
            kept(2, Some(NOW + HOUR), None),
            kept(3, Some(NOW - MIN), None),
            refused,
        ];
        // ben3 was removed from the command line while the app was closed.
        let known = [ben(1), ben(2), ben(4)];
        let tracker = Tracker::seeded(&cache(ProviderId::ClaudeCode, accounts), &known, NOW);
        for n in 1..=4 {
            assert_eq!(tracker.shown(&ben(n), NOW), None, "ben{n}");
            assert_eq!(tracker.next_at(&ben(n), true, NOW), NOW, "ben{n}");
        }
        // A DeepSeek balance is kept without its amount.
        let prepaid = (ProviderId::DeepSeek, "ben1".to_owned());
        let tracker = Tracker::seeded(
            &cache(ProviderId::DeepSeek, vec![kept(1, Some(NOW), None)]),
            std::slice::from_ref(&prepaid),
            NOW,
        );
        assert_eq!(tracker.shown(&prepaid, NOW), None);
    }

    /// Turned away at `asked_at`, told to come back at `until`.
    fn away(asked_at: Option<i64>, until: Option<i64>) -> Option<TurnedAway> {
        Some(TurnedAway {
            asked_at,
            refused: true,
            until,
            strain: 1,
            ..TurnedAway::default()
        })
    }

    #[test]
    fn times_written_down_while_the_clock_was_ahead_hold_nobody_up() {
        let accounts = vec![
            // Asked about a day from now; told to come back in a month.
            kept(1, Some(NOW - MIN), away(Some(NOW + 24 * HOUR), None)),
            kept(
                2,
                Some(NOW - MIN),
                away(Some(NOW - MIN), Some(NOW + 720 * HOUR)),
            ),
            // Both, and no time at all.
            kept(3, None, away(Some(NOW + 9 * HOUR), Some(NOW + 10 * HOUR))),
            kept(4, Some(NOW - MIN), away(None, None)),
            // The longest a service is taken at its word for.
            kept(
                5,
                Some(NOW - MIN),
                away(Some(NOW - MIN), Some(NOW + 6 * HOUR)),
            ),
        ];
        let known = [1, 2, 3, 4, 5].map(ben);
        let tracker = Tracker::seeded(&cache(ProviderId::ClaudeCode, accounts), &known, NOW);
        let next_in = [1, 2, 3, 4, 5].map(|n| tracker.next_at(&ben(n), true, NOW) - NOW);
        assert_eq!(next_in, [0, 5 * MIN, 0, 0, 6 * HOUR]);
        let by_hand = |n| tracker.pacer.wants(&ben(n), true, Ask::Hand, NOW + MIN);
        assert_eq!(
            [1, 2, 3, 4, 5].map(by_hand),
            [true, true, true, true, false]
        );
    }

    #[test]
    fn whatever_the_file_says_of_one_turned_away_it_is_asked_about_within_its_longest_wait() {
        let times = [None, Some(i64::MIN), Some(-1), Some(0), Some(i64::MAX)];
        let times = times
            .into_iter()
            .chain([-1, 1, 180].map(|n| Some(NOW + n * MIN)));
        let times: Vec<_> = times.collect();
        for (&read_at, &asked_at) in times.iter().flat_map(|r| times.iter().map(move |a| (r, a))) {
            for &until in &times {
                for (refused, looked) in [(true, false), (false, false), (true, true)] {
                    let odd = TurnedAway {
                        asked_at,
                        refused,
                        until,
                        strain: u32::MAX,
                        good: u32::MAX,
                        looked,
                    };
                    let accounts = vec![kept(1, read_at, Some(odd))];
                    let cache = cache(ProviderId::ClaudeCode, accounts);
                    let mut tracker = Tracker::seeded(&cache, &[ben(1)], NOW);
                    // Only one turned away was told anything, and the clock
                    // may be a minute off.
                    let told = until.filter(|&at| refused && at == NOW + 3 * HOUR);
                    let longest = told.unwrap_or(NOW + 15 * MIN + CLOCK_SLACK);
                    let next_at = tracker.next_at(&ben(1), true, NOW).max(NOW);
                    assert!(next_at <= longest, "{odd:?}");
                    // One known without asking is only looked at then.
                    assert!(looked || tracker.pacer.wants(&ben(1), true, Ask::Tick, next_at));
                    tracker.shown(&ben(1), NOW);
                    // Read again, it is on its way back from the most there is.
                    tracker.plan(Ask::Hand, &[], NOW);
                    tracker.take_in(vec![answer(&ben(1), read(1.0), NOW)]);
                    assert_eq!(tracker.next_at(&ben(1), true, NOW), NOW + 12 * MIN);
                }
            }
        }
    }
}
