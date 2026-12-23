//! When each account's usage is asked for. Every account has a clock of its
//! own: the one in use is asked about more often than the parked ones, one a
//! service turned away less and less often, and none before the time the
//! service named. Asks nobody and reads no clock: what time it is, which
//! account is in use and what came back are handed in.

use std::collections::BTreeMap;

use pitstop_core::usage::{UsageReport, NETWORK};
use pitstop_core::usage_cache::TurnedAway;
use pitstop_core::ProviderId;

/// How often the account in use is asked about.
pub const IN_USE_EVERY: i64 = 3 * 60;
/// How often a parked account is asked about: nobody on this computer spends
/// from it.
pub const PARKED_EVERY: i64 = 10 * 60;
/// The slowest an account turned away again and again is asked about: the
/// one in use as often as the app needs its numbers to act on them
/// (`model::TRUST_IN_USE`), and a parked one.
pub const SLOWEST_IN_USE: i64 = 15 * 60;
pub const SLOWEST_PARKED: i64 = 30 * 60;
/// The most times being turned away doubles an account's wait. One more would
/// lengthen neither, only the way back.
pub const MOST_STRAIN: u32 = 3;
/// Good answers in a row before an account turned away is asked about more
/// often again, a step at a time.
pub const GOOD_TO_EASE: u32 = 3;
/// The longest a service is taken at its word when it asks to be left alone.
pub const SERVICE_WAIT_MOST: i64 = 6 * 3600;
/// How soon an account no answer came for, for want of a network, is asked
/// about again; doubled each time in a row, up to its ordinary wait.
pub const OFFLINE_FIRST: i64 = 60;
/// How soon an account known without asking anybody is looked at again.
pub const LOOK_AGAIN: i64 = 5 * 60;
/// How long after a limit resets its fresh reading is asked for.
pub const AFTER_RESET: i64 = 30;
/// The soonest an account just switched to or from, or just warmed up, is
/// asked about again, and one whose turn had to be put off.
pub const NUDGE_AFTER: i64 = 30;
/// How old an answer has to be for the window coming up to ask again: the
/// account in use, and a parked one.
pub const LOOK_IN_USE: i64 = 60;
pub const LOOK_PARKED: i64 = 5 * 60;
/// The same for the refresh button, and for it on an account just turned away.
pub const HAND_AFTER: i64 = 30;
pub const HAND_AFTER_REFUSAL: i64 = 2 * 60;
/// How soon after a pass started the window coming up starts another.
pub const LOOK_PAUSE: i64 = 60;
/// A time this far ahead of the clock was written down before the clock was
/// set back.
pub const CLOCK_SLACK: i64 = 60;

/// An account of a tool: two tools may each have one of the same name.
pub type AccountId = (ProviderId, String);

/// An account as the last look at them found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: AccountId,
    pub in_use: bool,
}

/// Who asks for usage, the more insistent the later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ask {
    /// The app by itself.
    Tick,
    /// The window came up.
    Look,
    /// The user: the refresh button, its keys, the tray's Refresh.
    Hand,
}

/// Whether `at` can only have been written down before the clock was set back.
pub fn is_ahead(at: i64, now: i64) -> bool {
    at.saturating_sub(now) > CLOCK_SLACK
}

/// What an account's next ask is judged by.
#[derive(Debug, Clone, Default, PartialEq)]
struct Track {
    /// When a request about it was last sent, or its turn last put off.
    asked_at: Option<i64>,
    /// When it was last found that nobody needed asking; none once somebody
    /// was asked since.
    looked_at: Option<i64>,
    /// The last answer turned it away for coming too often.
    refused: bool,
    /// How many times over its wait is doubled.
    strain: u32,
    /// Good answers in a row while strained.
    good: u32,
    /// Asks in a row no answer came to, for want of a network.
    unreachable: u32,
    /// When to try again after the last of those, or a turn put off.
    retry_at: Option<i64>,
    /// When the service said to come back.
    service_until: Option<i64>,
    /// Something happened to it that its limits will show, and nothing came
    /// about it since.
    nudged: bool,
    /// When its limits reset, as last read.
    resets: Vec<i64>,
}

impl Track {
    /// Its ordinary wait from one ask to the next.
    fn pace(&self, in_use: bool) -> i64 {
        let (every, slowest) = if in_use {
            (IN_USE_EVERY, SLOWEST_IN_USE)
        } else {
            (PARKED_EVERY, SLOWEST_PARKED)
        };
        (every << self.strain).min(slowest)
    }

    /// The time the service named, unless it is one no service was ever
    /// taken at its word for: the clock was set back since.
    fn service_until(&self, now: i64) -> Option<i64> {
        self.service_until
            .filter(|until| until.saturating_sub(now) <= SERVICE_WAIT_MOST)
    }

    /// When a request about it is next due by itself; `now` or earlier is
    /// due already.
    fn ask_at(&self, in_use: bool, now: i64) -> i64 {
        let Some(asked_at) = self.asked_at else {
            return self.service_until(now).unwrap_or(now);
        };
        if is_ahead(asked_at, now) {
            return now;
        }
        let ordinary = asked_at + self.pace(in_use);
        let mut at = self.retry_at.map_or(ordinary, |retry| retry.min(ordinary));
        // One that is turned away has no request to spare on a reset.
        if self.strain == 0 {
            let fresh = self.resets.iter().map(|reset| reset + AFTER_RESET);
            at = fresh.filter(|&f| f > asked_at).fold(at, i64::min);
        }
        if self.nudged && !self.refused {
            at = at.min(asked_at + NUDGE_AFTER);
        }
        self.service_until(now).map_or(at, |until| at.max(until))
    }

    fn next_at(&self, in_use: bool, now: i64) -> i64 {
        match self.looked_at {
            Some(looked_at) if !self.nudged => {
                if is_ahead(looked_at, now) {
                    now
                } else {
                    looked_at + LOOK_AGAIN
                }
            }
            _ => self.ask_at(in_use, now),
        }
    }

    fn wanted(&self, in_use: bool, ask: Ask, now: i64) -> bool {
        if self.ask_at(in_use, now) <= now {
            return true;
        }
        if self.service_until(now).is_some_and(|until| until > now) {
            return false;
        }
        // What is on screen came without asking anybody, and now somebody can
        // be: its login is good again.
        if self.looked_at.is_some() && self.strain == 0 {
            return true;
        }
        let soonest = match ask {
            Ask::Tick => return false,
            Ask::Look if self.strain > 0 => return false,
            Ask::Look if in_use => LOOK_IN_USE,
            Ask::Look => LOOK_PARKED,
            Ask::Hand if self.refused => HAND_AFTER_REFUSAL,
            Ask::Hand => HAND_AFTER,
        };
        self.asked_at.is_none_or(|at| now - at >= soonest)
    }

    /// The request sent at `asked_at` came to `report`, at `now`.
    fn answered(&mut self, report: &UsageReport, asked_at: i64, now: i64) {
        self.asked_at = Some(asked_at);
        self.looked_at = None;
        self.refused = false;
        self.service_until = None;
        self.retry_at = None;
        let good = std::mem::take(&mut self.good);
        let unreachable = std::mem::take(&mut self.unreachable);
        match report {
            UsageReport::Ok(_) if self.strain > 0 => {
                if good + 1 < GOOD_TO_EASE {
                    self.good = good + 1;
                } else {
                    self.strain -= 1;
                }
            }
            UsageReport::RateLimited { retry_after } => {
                self.refused = true;
                self.strain = (self.strain + 1).min(MOST_STRAIN);
                self.service_until = retry_after.map(|secs| now + secs.clamp(0, SERVICE_WAIT_MOST));
            }
            UsageReport::Failed(why) if why.starts_with(NETWORK) => {
                // Past a few doublings the ordinary wait is the shorter.
                self.retry_at = Some(now + (OFFLINE_FIRST << unreachable.min(10)));
                self.unreachable = unreachable + 1;
            }
            _ => {}
        }
    }
}

/// Where every account stands.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pacer(BTreeMap<AccountId, Track>);

impl Pacer {
    /// Whether `ask` at `now` is worth a request about `id`. One never asked
    /// about always is.
    pub fn wants(&self, id: &AccountId, in_use: bool, ask: Ask, now: i64) -> bool {
        self.0.get(id).is_none_or(|t| t.wanted(in_use, ask, now))
    }

    /// Whether `ask` at `now` is worth a pass over the accounts for `id`'s
    /// sake. The app by itself starts none for one known without asking a
    /// moment ago, though a pass that finds its login good for a request
    /// again makes it.
    pub fn calls_for(&self, id: &AccountId, in_use: bool, ask: Ask, now: i64) -> bool {
        match ask {
            Ask::Tick => self.next_at(id, in_use, now) <= now,
            Ask::Look | Ask::Hand => self.wants(id, in_use, ask, now),
        }
    }

    /// When the app next asks about `id` by itself, if nothing happens before.
    pub fn next_at(&self, id: &AccountId, in_use: bool, now: i64) -> i64 {
        self.0.get(id).map_or(now, |t| t.next_at(in_use, now))
    }

    /// `report` came at `now`: the answer to the request sent at `asked_at`,
    /// or what was known without sending any.
    pub fn answered(
        &mut self,
        id: &AccountId,
        report: &UsageReport,
        asked_at: Option<i64>,
        now: i64,
    ) {
        let track = self.0.entry(id.clone()).or_default();
        track.nudged = false;
        match report {
            UsageReport::Ok(usage) => {
                track.resets = usage.windows.iter().filter_map(|w| w.resets_at).collect();
            }
            // Its limits may never have been its own.
            UsageReport::Unauthorized => track.resets.clear(),
            _ => {}
        }
        match asked_at {
            Some(asked_at) => track.answered(report, asked_at, now),
            None => track.looked_at = Some(now),
        }
    }

    /// The pass that set out at `asked_at` is over. If nothing came of it
    /// about `id`, it waits its turn all the same, rather than have a pass
    /// made for it on every tick: where it was `wanted`, as if a request had
    /// failed, and where it wasn't, as one somebody has to be asked about
    /// again.
    pub fn passed(&mut self, id: &AccountId, wanted: bool, asked_at: i64) {
        let heard = |t: &Track| t.asked_at.max(t.looked_at) >= Some(asked_at);
        if self.0.get(id).is_some_and(heard) {
            return;
        }
        if wanted {
            let nothing = UsageReport::Failed("no answer".into());
            self.answered(id, &nothing, Some(asked_at), asked_at);
        } else if let Some(track) = self.0.get_mut(id) {
            track.looked_at = None;
        }
    }

    /// `id`'s turn had come, but at `now` something that is soon over kept
    /// anybody from being asked: it has its turn a little later instead, and
    /// all else known of it stands.
    pub fn put_off(&mut self, id: &AccountId, now: i64) {
        let track = self.0.entry(id.clone()).or_default();
        let retry_at = now + NUDGE_AFTER;
        track.asked_at = Some(now);
        track.looked_at = None;
        track.retry_at = Some(retry_at);
        // No limit resetting by then is worth a pass before it.
        track.resets.retain(|reset| reset + AFTER_RESET > retry_at);
    }

    /// Something just happened to `id` that its limits will show: a switch to
    /// it or away from it, a warm-up. The next answer settles it, unless it was
    /// asked for before; `Tracker::ended` sees to that.
    pub fn nudge(&mut self, id: &AccountId) {
        if let Some(track) = self.0.get_mut(id) {
            track.nudged = true;
        }
    }

    /// Everything about `id` starts over: it is gone, or its login is a new
    /// one.
    pub fn forget(&mut self, id: &AccountId) {
        self.0.remove(id);
    }

    pub fn rename(&mut self, old: &AccountId, new: &AccountId) {
        if let Some(track) = self.0.remove(old) {
            self.0.insert(new.clone(), track);
        }
    }

    /// Forget the accounts not in `known`.
    pub fn keep_only(&mut self, known: &[AccountId]) {
        self.0.retain(|id, _| known.contains(id));
    }

    /// What the next run has to know of `id` for having been turned away; none
    /// once it is back on its ordinary pace.
    pub fn turned_away(&self, id: &AccountId) -> Option<TurnedAway> {
        let track = self.0.get(id).filter(|t| t.strain > 0)?;
        Some(TurnedAway {
            // One to be tried again soon, its turn put off or no answer come,
            // is tried by the next run at once.
            asked_at: track.asked_at.filter(|_| track.retry_at.is_none()),
            refused: track.refused,
            until: track.service_until,
            strain: track.strain,
            good: track.good,
            looked: track.looked_at.is_some(),
        })
    }

    /// Take up at `now` where the last run left off: `id`'s numbers were read
    /// at `read_at`, with limits resetting at `resets`, and it stood as
    /// `turned_away` says for having been.
    pub fn seed(
        &mut self,
        id: &AccountId,
        read_at: Option<i64>,
        resets: Vec<i64>,
        turned_away: Option<TurnedAway>,
        now: i64,
    ) {
        let left = turned_away.unwrap_or_default();
        let asked_at = if left.refused {
            left.asked_at
        } else {
            // Its numbers may be from before its last ask, and nothing says
            // any more why that one brought none: it goes by their age.
            read_at.map(|read| left.asked_at.map_or(read, |asked| asked.min(read)))
        };
        let track = Track {
            asked_at,
            // What was known of it without asking is found out again at once.
            looked_at: left.looked.then_some(now - LOOK_AGAIN),
            refused: left.refused,
            strain: left.strain.min(MOST_STRAIN),
            good: left.good.min(GOOD_TO_EASE - 1),
            service_until: left.until.filter(|_| left.refused),
            resets,
            ..Track::default()
        };
        self.0.insert(id.clone(), track);
    }
}

/// Passes over the accounts, one at a time: each asks about the accounts it
/// is worth asking about, and is over once they have all answered. What is
/// asked for meanwhile is one pass that follows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reads {
    reading: bool,
    /// When the last pass started.
    started_at: Option<i64>,
    /// The most insistent ask made while one runs.
    again: Option<Ask>,
}

impl Reads {
    /// Whether a pass is under way.
    pub fn reading(&self) -> bool {
        self.reading
    }

    /// `ask` at `now`, with `due` to say whether any account is worth a pass:
    /// whether one starts, which the caller then makes. One by hand always
    /// does, though it may find nobody to ask.
    pub fn ask(&mut self, ask: Ask, now: i64, due: impl FnOnce() -> bool) -> bool {
        if self.reading {
            self.again = self.again.max(Some(ask));
            return false;
        }
        let just_started = self
            .started_at
            .is_some_and(|at| (0..LOOK_PAUSE).contains(&(now - at)));
        self.reading = match ask {
            Ask::Tick => due(),
            Ask::Look => !just_started && due(),
            Ask::Hand => true,
        };
        if self.reading {
            self.started_at = Some(now);
        }
        self.reading
    }

    /// The pass is over, however it ended: what was asked for meanwhile, to
    /// be asked again now.
    pub fn ended(&mut self) -> Option<Ask> {
        self.reading = false;
        self.again.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pitstop_core::usage::{Usage, Window};

    const NOW: i64 = 1_800_000_000;
    const MIN: i64 = 60;
    const HOUR: i64 = 3600;

    fn ben(n: u32) -> AccountId {
        (ProviderId::ClaudeCode, format!("ben{n}"))
    }

    fn good() -> UsageReport {
        UsageReport::Ok(Usage::default())
    }

    /// A reading whose five hours reset `resets_in` seconds from [`NOW`].
    fn resetting(resets_in: i64) -> UsageReport {
        UsageReport::Ok(Usage {
            windows: vec![Window {
                label: "5h".into(),
                percent: 40.0,
                resets_at: Some(NOW + resets_in),
                length_secs: None,
                quiet: false,
                idle: false,
            }],
            ..Usage::default()
        })
    }

    fn turned_away(retry_after: Option<i64>) -> UsageReport {
        UsageReport::RateLimited { retry_after }
    }

    fn offline() -> UsageReport {
        UsageReport::Failed(format!("{NETWORK}timeout: global"))
    }

    /// A pacer that asked about ben1 at [`NOW`] and got `report` at once.
    fn after(report: &UsageReport) -> Pacer {
        let mut pacer = Pacer::default();
        pacer.answered(&ben(1), report, Some(NOW), NOW);
        pacer
    }

    /// How long after [`NOW`] ben1 is asked about by itself.
    fn waits(pacer: &Pacer, in_use: bool) -> i64 {
        pacer.next_at(&ben(1), in_use, NOW) - NOW
    }

    fn wants(pacer: &Pacer, in_use: bool, ask: Ask, after: i64) -> bool {
        pacer.wants(&ben(1), in_use, ask, NOW + after)
    }

    #[test]
    fn the_account_in_use_is_asked_about_every_three_minutes_and_a_parked_one_every_ten() {
        let pacer = after(&good());
        assert_eq!(waits(&pacer, true), 3 * MIN);
        assert_eq!(waits(&pacer, false), 10 * MIN);
        assert!(!wants(&pacer, true, Ask::Tick, 3 * MIN - 1));
        assert!(wants(&pacer, true, Ask::Tick, 3 * MIN));
        // Whose turn it is goes by who is in use now, not when it was asked.
        assert!(!wants(&pacer, false, Ask::Tick, 3 * MIN));
        assert!(wants(&pacer, false, Ask::Tick, 10 * MIN));
    }

    #[test]
    fn an_account_never_asked_about_is_asked_about_at_once() {
        let pacer = Pacer::default();
        for ask in [Ask::Tick, Ask::Look, Ask::Hand] {
            assert!(pacer.wants(&ben(1), false, ask, NOW));
            assert!(pacer.calls_for(&ben(1), false, ask, NOW));
        }
        assert_eq!(pacer.next_at(&ben(1), false, NOW), NOW);
    }

    #[test]
    fn each_time_it_is_turned_away_an_account_waits_twice_as_long_up_to_a_point() {
        let mut pacer = Pacer::default();
        let mut waited = Vec::new();
        for _ in 0..6 {
            pacer.answered(&ben(1), &turned_away(None), Some(NOW), NOW);
            waited.push((waits(&pacer, true) / MIN, waits(&pacer, false) / MIN));
        }
        assert_eq!(
            waited,
            [(6, 20), (12, 30), (15, 30), (15, 30), (15, 30), (15, 30)]
        );
        // The automatic switch goes by numbers as old as that, and no older.
        assert_eq!(waits(&pacer, true), crate::model::TRUST_IN_USE);
    }

    #[test]
    fn three_good_answers_in_a_row_ease_the_pace_by_one_step() {
        let mut pacer = Pacer::default();
        for _ in 0..6 {
            pacer.answered(&ben(1), &turned_away(None), Some(NOW), NOW);
        }
        let mut waited = Vec::new();
        for _ in 0..12 {
            pacer.answered(&ben(1), &good(), Some(NOW), NOW);
            waited.push(waits(&pacer, true) / MIN);
        }
        // No further back than it took to get there.
        assert_eq!(waited, [15, 15, 12, 12, 12, 6, 6, 6, 3, 3, 3, 3]);

        // A failure in between starts the count over.
        let mut pacer = after(&turned_away(None));
        for report in [&good(), &good(), &UsageReport::Failed("500".into())] {
            pacer.answered(&ben(1), report, Some(NOW), NOW);
        }
        for expected in [6, 6, 3] {
            pacer.answered(&ben(1), &good(), Some(NOW), NOW);
            assert_eq!(waits(&pacer, true) / MIN, expected);
        }
    }

    #[test]
    fn nobody_asks_before_the_time_the_service_named_not_even_by_hand() {
        let pacer = after(&turned_away(Some(20 * MIN)));
        for ask in [Ask::Tick, Ask::Look, Ask::Hand] {
            assert!(!wants(&pacer, true, ask, 20 * MIN - 1), "{ask:?}");
            assert!(wants(&pacer, true, ask, 20 * MIN), "{ask:?}");
        }
        assert_eq!(waits(&pacer, true), 20 * MIN);
        // A floor, not a promise: a longer wait of its own still stands.
        let pacer = after(&turned_away(Some(1)));
        assert_eq!(waits(&pacer, true), 6 * MIN);
        // A service that names next year is taken at its word for six hours.
        let pacer = after(&turned_away(Some(i64::MAX)));
        assert_eq!(waits(&pacer, true), SERVICE_WAIT_MOST);
        // Counted from its answer, which may be long in coming.
        let mut pacer = Pacer::default();
        pacer.answered(&ben(1), &turned_away(Some(20 * MIN)), Some(NOW), NOW + 40);
        assert_eq!(waits(&pacer, true), 20 * MIN + 40);
    }

    #[test]
    fn without_a_network_it_tries_again_after_one_two_and_four_minutes_up_to_its_turn() {
        let mut pacer = Pacer::default();
        let mut waited = Vec::new();
        for _ in 0..6 {
            pacer.answered(&ben(1), &offline(), Some(NOW), NOW);
            waited.push((waits(&pacer, true) / MIN, waits(&pacer, false) / MIN));
        }
        assert_eq!(waited, [(1, 1), (2, 2), (3, 4), (3, 8), (3, 10), (3, 10)]);
        // The first answer puts it back on its ordinary pace, and the next
        // time the network goes starts over.
        pacer.answered(&ben(1), &good(), Some(NOW), NOW);
        assert_eq!(waits(&pacer, true), 3 * MIN);
        pacer.answered(&ben(1), &offline(), Some(NOW), NOW);
        assert_eq!(waits(&pacer, true), MIN);
        // Counted from when it was given up on, not from when it was sent.
        let mut pacer = Pacer::default();
        pacer.answered(&ben(1), &offline(), Some(NOW), NOW + 62);
        assert_eq!(waits(&pacer, true), 62 + MIN);
    }

    #[test]
    fn any_other_failure_waits_its_ordinary_turn() {
        for report in [
            UsageReport::Failed("Anthropic answered 500".into()),
            UsageReport::Unauthorized,
        ] {
            let pacer = after(&report);
            assert_eq!(waits(&pacer, true), 3 * MIN, "{report:?}");
            assert_eq!(waits(&pacer, false), 10 * MIN, "{report:?}");
        }
    }

    #[test]
    fn an_account_known_without_asking_is_looked_at_again_after_five_minutes() {
        // Its token lapsed: nobody was asked.
        let mut pacer = Pacer::default();
        pacer.answered(&ben(1), &UsageReport::Expired, None, NOW);
        let calls =
            |pacer: &Pacer, after: i64| pacer.calls_for(&ben(1), true, Ask::Tick, NOW + after);
        assert!(!calls(&pacer, 5 * MIN - 1), "not on every tick");
        assert!(calls(&pacer, 5 * MIN));
        assert_eq!(waits(&pacer, true), 5 * MIN);
        // It counts as no ask: once its login allows one, the pass that finds
        // out asks at once.
        assert!(wants(&pacer, true, Ask::Tick, 1));

        // Also when it was asked about just before its token lapsed: what is
        // on screen of it is that it did.
        let mut pacer = after(&good());
        pacer.answered(&ben(1), &UsageReport::Expired, None, NOW + MIN);
        assert!(wants(&pacer, false, Ask::Tick, 2 * MIN));
        // But one turned away before keeps to its own wait.
        let mut pacer = after(&turned_away(None));
        pacer.answered(&ben(1), &UsageReport::Expired, None, NOW + MIN);
        assert!(!wants(&pacer, true, Ask::Tick, 6 * MIN - 1));
        assert!(wants(&pacer, true, Ask::Tick, 6 * MIN));
    }

    #[test]
    fn a_limit_that_reset_is_asked_about_half_a_minute_after() {
        let pacer = after(&resetting(100));
        assert_eq!(waits(&pacer, false), 130);
        assert!(!wants(&pacer, false, Ask::Tick, 129));
        assert!(wants(&pacer, false, Ask::Tick, 130));

        // Asked since, it has nothing more to say, whatever came back.
        let mut pacer = pacer;
        pacer.answered(
            &ben(1),
            &UsageReport::Failed("500".into()),
            Some(NOW + 130),
            NOW + 131,
        );
        assert!(!wants(&pacer, false, Ask::Tick, 200));
        // Asked right at the reset, the service may not have known of it yet.
        let mut pacer = after(&resetting(100));
        pacer.answered(&ben(1), &resetting(100), Some(NOW + 105), NOW + 105);
        assert!(!wants(&pacer, false, Ask::Tick, 129));
        assert!(wants(&pacer, false, Ask::Tick, 130));
    }

    #[test]
    fn a_reset_does_not_hurry_an_account_that_is_turned_away() {
        let mut pacer = after(&resetting(100));
        pacer.answered(&ben(1), &turned_away(None), Some(NOW), NOW);
        assert_eq!(waits(&pacer, true), 6 * MIN);
        // Nor one easing off after it, before its own turn.
        pacer.answered(&ben(1), &resetting(100), Some(NOW), NOW);
        assert_eq!(waits(&pacer, true), 6 * MIN);
    }

    #[test]
    fn an_account_switched_to_is_asked_about_half_a_minute_after_the_last_time() {
        let mut pacer = after(&good());
        pacer.nudge(&ben(1));
        assert!(!wants(&pacer, false, Ask::Tick, 29));
        assert!(wants(&pacer, false, Ask::Tick, 30));
        // Once, and then its ordinary turn.
        pacer.answered(&ben(1), &good(), Some(NOW + 30), NOW + 30);
        assert!(!wants(&pacer, false, Ask::Tick, 60));

        // One turned away last time waits for its ordinary turn.
        let mut pacer = after(&turned_away(None));
        pacer.nudge(&ben(1));
        assert_eq!(waits(&pacer, true), 6 * MIN);

        // One known without asking so far is looked at again now.
        let mut pacer = Pacer::default();
        pacer.answered(&ben(1), &UsageReport::Expired, None, NOW);
        pacer.nudge(&ben(1));
        assert!(pacer.calls_for(&ben(1), true, Ask::Tick, NOW + 1));
    }

    #[test]
    fn a_clock_set_back_leaves_nobody_waiting_for_the_old_time() {
        for report in [good(), turned_away(Some(3600)), offline()] {
            let pacer = after(&report);
            assert!(!wants(&pacer, true, Ask::Tick, -60), "{report:?}");
            assert!(wants(&pacer, true, Ask::Tick, -61), "{report:?}");
        }
        let mut pacer = Pacer::default();
        pacer.answered(&ben(1), &UsageReport::Expired, None, NOW);
        assert!(pacer.calls_for(&ben(1), true, Ask::Tick, NOW - 3600));
    }

    #[test]
    fn the_window_coming_up_asks_a_little_sooner_but_not_about_one_turned_away() {
        let pacer = after(&good());
        assert!(!wants(&pacer, true, Ask::Look, 59));
        assert!(wants(&pacer, true, Ask::Look, 60));
        assert!(!wants(&pacer, false, Ask::Look, 5 * MIN - 1));
        assert!(wants(&pacer, false, Ask::Look, 5 * MIN));

        let mut strained = after(&turned_away(None));
        assert!(!wants(&strained, true, Ask::Look, 6 * MIN - 1));
        assert!(wants(&strained, true, Ask::Look, 6 * MIN));
        // Nor about one that only just answered again.
        strained.answered(&ben(1), &good(), Some(NOW), NOW);
        assert!(!wants(&strained, true, Ask::Look, 2 * MIN));
    }

    #[test]
    fn the_refresh_button_asks_after_half_a_minute_and_two_after_being_turned_away() {
        let pacer = after(&good());
        assert!(!wants(&pacer, false, Ask::Hand, 29));
        assert!(wants(&pacer, false, Ask::Hand, 30));

        let mut strained = after(&turned_away(None));
        assert!(!wants(&strained, true, Ask::Hand, 2 * MIN - 1));
        assert!(wants(&strained, true, Ask::Hand, 2 * MIN));
        // Answered since: it still waits longer by itself, not by hand.
        strained.answered(&ben(1), &good(), Some(NOW), NOW);
        assert!(wants(&strained, true, Ask::Hand, 30));
    }

    #[test]
    fn a_new_login_starts_over_and_a_renamed_account_does_not() {
        let mut pacer = after(&turned_away(Some(3600)));
        pacer.rename(&ben(1), &ben(9));
        assert!(!pacer.wants(&ben(9), true, Ask::Hand, NOW + MIN));
        assert!(pacer.wants(&ben(1), true, Ask::Tick, NOW + 1));

        pacer.forget(&ben(9));
        assert!(pacer.wants(&ben(9), true, Ask::Tick, NOW + 1));

        let mut pacer = after(&good());
        pacer.answered(&ben(2), &good(), Some(NOW), NOW);
        pacer.keep_only(&[ben(2)]);
        assert!(pacer.wants(&ben(1), true, Ask::Tick, NOW + 1));
        assert!(!pacer.wants(&ben(2), true, Ask::Tick, NOW + 1));
    }

    #[test]
    fn a_restart_goes_on_from_when_the_numbers_were_read() {
        let mut pacer = Pacer::default();
        let read_at = Some(NOW - 2 * MIN);
        pacer.seed(&ben(1), read_at, vec![NOW + 1000], None, NOW);
        assert_eq!(waits(&pacer, true), MIN);
        assert_eq!(waits(&pacer, false), 8 * MIN);
        // Its limits still say when it is worth asking again.
        pacer.seed(&ben(1), read_at, vec![NOW + 100], None, NOW);
        assert_eq!(waits(&pacer, false), 130);
    }

    #[test]
    fn what_is_kept_of_one_turned_away_is_all_its_turns_go_by_until_it_is_back_on_its_pace() {
        let mut pacer = after(&good());
        assert_eq!(pacer.turned_away(&ben(1)), None);
        assert_eq!(pacer.turned_away(&ben(2)), None);
        pacer.answered(&ben(1), &turned_away(Some(HOUR)), Some(NOW + 1), NOW + 2);
        let refused = TurnedAway {
            asked_at: Some(NOW + 1),
            refused: true,
            until: Some(NOW + 2 + HOUR),
            strain: 1,
            good: 0,
            looked: false,
        };
        assert_eq!(pacer.turned_away(&ben(1)), Some(refused));
        // Its login lapsed since.
        pacer.answered(&ben(1), &UsageReport::Expired, None, NOW + 3);
        let lapsed = TurnedAway {
            looked: true,
            ..refused
        };
        assert_eq!(pacer.turned_away(&ben(1)), Some(lapsed));
        // Its turn came, and nobody could be asked.
        pacer.put_off(&ben(1), NOW + HOUR);
        let put_off = TurnedAway {
            asked_at: None,
            ..refused
        };
        assert_eq!(pacer.turned_away(&ben(1)), Some(put_off));
        // Let in again, a step at a time.
        let let_in = |good| TurnedAway {
            asked_at: Some(NOW),
            strain: 1,
            good,
            ..TurnedAway::default()
        };
        for expected in [Some(let_in(1)), Some(let_in(2)), None] {
            pacer.answered(&ben(1), &good(), Some(NOW), NOW);
            assert_eq!(pacer.turned_away(&ben(1)), expected);
        }
    }

    #[test]
    fn an_ask_nothing_ever_came_of_still_counts_as_one() {
        let mut pacer = Pacer::default();
        pacer.passed(&ben(1), true, NOW);
        assert_eq!(waits(&pacer, true), 3 * MIN);
        // One heard of in the pass is left as it is.
        let mut pacer = after(&turned_away(None));
        pacer.passed(&ben(1), true, NOW);
        assert_eq!(waits(&pacer, true), 6 * MIN);
        let mut pacer = Pacer::default();
        pacer.answered(&ben(1), &UsageReport::Expired, None, NOW + 2);
        pacer.passed(&ben(1), true, NOW);
        assert_eq!(waits(&pacer, true), 2 + 5 * MIN);
        // So is one it wasn't made for.
        let mut pacer = after(&good());
        pacer.passed(&ben(1), false, NOW + MIN);
        assert_eq!(waits(&pacer, true), 3 * MIN);
    }

    #[test]
    fn an_account_nobody_could_be_asked_about_yet_has_its_turn_half_a_minute_later() {
        // Never asked about, its turn long come, and known without asking.
        let mut known = Pacer::default();
        known.answered(&ben(1), &UsageReport::Expired, None, NOW - 5 * MIN);
        let mut late = Pacer::default();
        late.answered(&ben(1), &good(), Some(NOW - 10 * MIN), NOW - 10 * MIN);
        for mut pacer in [Pacer::default(), late, known] {
            pacer.put_off(&ben(1), NOW);
            // The pass it was put off in changes nothing of that when it ends.
            pacer.passed(&ben(1), true, NOW - 1);
            assert_eq!(waits(&pacer, false), 30);
            let calls =
                |pacer: &Pacer, after| pacer.calls_for(&ben(1), false, Ask::Tick, NOW + after);
            assert!(!calls(&pacer, 15), "not on every tick");
            assert!(calls(&pacer, 30) && wants(&pacer, false, Ask::Tick, 30));
            // As often as it takes, and never sooner.
            pacer.put_off(&ben(1), NOW + 30);
            assert!(!calls(&pacer, 59));
            assert!(calls(&pacer, 60));
            // Asked about at last, it is back on its ordinary pace.
            pacer.answered(&ben(1), &good(), Some(NOW + 60), NOW + 60);
            assert_eq!(waits(&pacer, false), MIN + 10 * MIN);
        }
    }

    #[test]
    fn a_turn_put_off_comes_no_sooner_for_a_reset_and_forgets_no_refusal() {
        let mut pacer = after(&resetting(-20));
        assert_eq!(waits(&pacer, false), 10);
        pacer.put_off(&ben(1), NOW);
        assert_eq!(waits(&pacer, false), 30);
        pacer.nudge(&ben(1));
        assert_eq!(waits(&pacer, false), 30);

        // Turned away before, it has its turn and is then asked about as
        // rarely as it was.
        let mut pacer = after(&turned_away(None));
        pacer.put_off(&ben(1), NOW);
        assert_eq!(waits(&pacer, false), 30);
        assert!(wants(&pacer, false, Ask::Tick, 30));
        pacer.answered(&ben(1), &good(), Some(NOW), NOW);
        assert_eq!(waits(&pacer, false), 20 * MIN);
    }

    // ---- passes

    #[test]
    fn asks_made_during_a_pass_become_one_that_follows_the_most_insistent_of_them() {
        let mut reads = Reads::default();
        assert!(!reads.reading());
        assert!(reads.ask(Ask::Tick, NOW, || true));
        assert!(reads.reading());
        for ask in [Ask::Look, Ask::Hand, Ask::Tick] {
            assert!(!reads.ask(ask, NOW + 1, || true), "one pass at a time");
        }
        assert_eq!(reads.ended(), Some(Ask::Hand));
        assert!(!reads.reading());
        assert!(reads.ask(Ask::Hand, NOW + 2, || false));
        assert_eq!(reads.ended(), None);
    }

    #[test]
    fn a_pass_starts_only_for_somebody_s_sake_unless_asked_for_by_hand() {
        let mut reads = Reads::default();
        assert!(!reads.ask(Ask::Tick, NOW, || false));
        assert!(!reads.ask(Ask::Look, NOW, || false));
        assert!(!reads.reading(), "nobody is waiting, so nothing says so");
        assert!(reads.ask(Ask::Hand, NOW, || false));
    }

    #[test]
    fn the_window_coming_up_again_and_again_starts_a_pass_a_minute_at_most() {
        let mut reads = Reads::default();
        assert!(reads.ask(Ask::Look, NOW, || true));
        assert_eq!(reads.ended(), None);
        assert!(!reads.ask(Ask::Look, NOW + 59, || true));
        assert!(reads.ask(Ask::Look, NOW + 60, || true));
        assert_eq!(reads.ended(), None);
        // The app's own turn and the user's don't wait for that, and a clock
        // set back doesn't hold the window up.
        assert!(reads.ask(Ask::Tick, NOW + 61, || true));
        assert_eq!(reads.ended(), None);
        assert!(reads.ask(Ask::Look, NOW - 3600, || true));
    }
}
