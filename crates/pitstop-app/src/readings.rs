//! What is known of each account's usage: how its last read went, and the
//! last numbers that came, with when they were read. A read that fails says
//! nothing against the numbers before it, so they stay, each account's on
//! its own; what the app may still do with old ones is `model::trusted`'s to
//! say. Asks nobody and reads no clock.

use std::collections::BTreeMap;

use pitstop_core::claude_live::{self, same_reset};
use pitstop_core::engine::AccountUsage;
use pitstop_core::usage::{Usage, UsageReport};
use pitstop_core::ProviderId;

use crate::pacing::AccountId;

/// How long the last numbers stay on screen over reads that fail.
pub const KEEP_FOR: i64 = 24 * 3600;
/// How far Claude Code's own figures may fall short of the numbers shown and
/// still say the same: the two are rounded each their own way.
const ROUNDING: f64 = 1.0;

/// What to show of an account.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    /// The numbers, or why there are none.
    pub report: UsageReport,
    /// When the numbers were read; none without any.
    pub read_at: Option<i64>,
    /// How the last read failed, when the numbers are from before it.
    pub late: Option<UsageReport>,
}

#[derive(Debug, Clone, PartialEq)]
struct Numbers {
    usage: Usage,
    read_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Reading {
    /// Why the last read brought no numbers; none when it did.
    trouble: Option<UsageReport>,
    /// The last numbers that came, whether or not they may still be shown.
    numbers: Option<Numbers>,
    /// Claude Code's own figures stand in for a login found lapsed.
    figures: bool,
}

impl Reading {
    /// The numbers to show at `now`, if any. A lapsed login is news, and
    /// comes before them.
    fn numbers(&self, now: i64) -> Option<&Numbers> {
        let stand = |n: &&Numbers| match &self.trouble {
            None => true,
            Some(UsageReport::Expired) => self.figures,
            Some(_) => now - n.read_at <= KEEP_FOR,
        };
        self.numbers.as_ref().filter(stand)
    }
}

/// When a limit resets, by the reading before and a new one of it: within a
/// period, what was `known` stays. The service and Claude Code may name one
/// reset a second apart, and what the app did about a limit (left it to the
/// user, told of it) is kept by its reset, to the second.
fn reset_of(known: Option<i64>, new: Option<i64>) -> Option<i64> {
    if same_reset(known, new) {
        known
    } else {
        new
    }
}

/// The accounts' usage, as far as it is known.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Readings(BTreeMap<AccountId, Reading>);

impl Readings {
    /// `report` came of `id`'s read at `now`.
    pub fn answered(&mut self, id: &AccountId, report: UsageReport, now: i64) {
        let reading = self.0.entry(id.clone()).or_default();
        reading.figures = false;
        reading.trouble = match report {
            UsageReport::Ok(mut usage) => {
                let before = reading.numbers.iter().flat_map(|n| &n.usage.windows);
                for old in before {
                    for w in usage.windows.iter_mut().filter(|w| w.label == old.label) {
                        w.resets_at = reset_of(old.resets_at, w.resets_at);
                    }
                }
                reading.numbers = Some(Numbers {
                    usage,
                    read_at: now,
                });
                None
            }
            UsageReport::Unauthorized => {
                // The token may have been someone else's, and so the numbers.
                reading.numbers = None;
                Some(UsageReport::Unauthorized)
            }
            trouble => Some(trouble),
        };
    }

    /// What to show of `id` at `now`; none before its first read.
    pub fn shown(&self, id: &AccountId, now: i64) -> Option<Shown> {
        let reading = self.0.get(id)?;
        let Some(numbers) = reading.numbers(now) else {
            return Some(Shown {
                report: reading.trouble.clone()?,
                read_at: None,
                late: None,
            });
        };
        Some(Shown {
            report: UsageReport::Ok(numbers.usage.clone()),
            read_at: Some(numbers.read_at),
            late: reading
                .trouble
                .clone()
                .filter(|trouble| *trouble != UsageReport::Expired),
        })
    }

    /// Lay Claude Code's own figures (see `pitstop_core::claude_live`) over
    /// the numbers of the account they are of, when they are the newer: each
    /// limit where they say more (a later period, or more used in the same
    /// one). They stand in for a failed read, and for a login found lapsed,
    /// but never for a refused one. Says whether anything shown changed. The
    /// caller sees to it that the account is the one in use.
    pub fn figures(&mut self, live: &claude_live::Reading, now: i64) -> bool {
        let id = (ProviderId::ClaudeCode, live.account.clone());
        let Some(reading) = self.0.get_mut(&id) else {
            return false;
        };
        if reading.trouble == Some(UsageReport::Unauthorized)
            || reading
                .numbers(now)
                .is_some_and(|n| n.read_at >= live.saved_at)
        {
            return false;
        }
        let kept = reading
            .numbers
            .as_ref()
            .filter(|n| now - n.read_at <= KEEP_FOR);
        let mut usage = kept.map(|n| n.usage.clone()).unwrap_or_default();
        // Use only grows within a period: figures that fall short come from
        // a session older than the numbers, whenever they were written down.
        let mut behind = false;
        for limit in &live.limits {
            match usage.windows.iter_mut().find(|w| w.label == limit.label) {
                Some(w) => {
                    behind |= !limit.beats(w.percent - ROUNDING, w.resets_at);
                    if limit.beats(w.percent, w.resets_at) {
                        w.percent = limit.percent;
                        w.resets_at = reset_of(w.resets_at, limit.resets_at);
                        w.idle = false;
                    }
                }
                None => usage.windows.push(limit.window()),
            }
        }
        let lapsed = reading.trouble == Some(UsageReport::Expired);
        if behind && lapsed {
            return false;
        }
        let read_at = kept.filter(|_| behind).map_or(live.saved_at, |n| n.read_at);
        let laid = Reading {
            trouble: reading.trouble.clone(),
            numbers: Some(Numbers { usage, read_at }),
            figures: lapsed,
        };
        let changed = laid != *reading;
        *reading = laid;
        changed
    }

    /// The numbers that came of the reads made since `since`.
    pub fn read_since(&self, since: i64) -> Vec<AccountUsage> {
        self.0
            .iter()
            .filter(|(_, reading)| reading.trouble.is_none())
            .filter_map(|((provider, name), reading)| {
                let numbers = reading.numbers.as_ref().filter(|n| n.read_at >= since)?;
                Some(AccountUsage {
                    provider: *provider,
                    name: name.clone(),
                    report: UsageReport::Ok(numbers.usage.clone()),
                })
            })
            .collect()
    }

    /// `id` was signed in to again: what was wrong with its login no longer
    /// is, and its numbers are still its own.
    pub fn new_login(&mut self, id: &AccountId) {
        if let Some(reading) = self.0.get_mut(id) {
            reading.trouble = None;
            reading.figures = false;
        }
    }

    pub fn forget(&mut self, id: &AccountId) {
        self.0.remove(id);
    }

    pub fn rename(&mut self, old: &AccountId, new: &AccountId) {
        if let Some(reading) = self.0.remove(old) {
            self.0.insert(new.clone(), reading);
        }
    }

    /// Forget the accounts not in `known`.
    pub fn keep_only(&mut self, known: &[AccountId]) {
        self.0.retain(|id, _| known.contains(id));
    }

    /// Take up where the last run left off: `id`'s numbers and when they were
    /// read, where they were kept, and whether its last read was turned away.
    pub fn seed(&mut self, id: &AccountId, numbers: Option<(Usage, i64)>, turned_away: bool) {
        let reading = Reading {
            trouble: turned_away.then_some(UsageReport::RateLimited { retry_after: None }),
            numbers: numbers.map(|(usage, read_at)| Numbers { usage, read_at }),
            figures: false,
        };
        self.0.insert(id.clone(), reading);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pitstop_core::claude_live::{Limit, Reading as Live};
    use pitstop_core::usage::{Window, NETWORK};

    const NOW: i64 = 1_800_000_000;
    const MIN: i64 = 60;
    const HOUR: i64 = 3600;

    fn ben(n: u32) -> AccountId {
        (ProviderId::ClaudeCode, format!("ben{n}"))
    }

    fn window(label: &str, percent: f64) -> Window {
        Window {
            label: label.into(),
            percent,
            resets_at: Some(NOW + HOUR),
            length_secs: None,
            quiet: false,
            idle: false,
        }
    }

    fn numbers(windows: Vec<Window>) -> Usage {
        Usage {
            windows,
            ..Usage::default()
        }
    }

    /// Five hours at `percent`.
    fn read(percent: f64) -> UsageReport {
        UsageReport::Ok(numbers(vec![window("5h", percent)]))
    }

    const TURNED_AWAY: UsageReport = UsageReport::RateLimited { retry_after: None };

    fn offline() -> UsageReport {
        UsageReport::Failed(format!("{NETWORK}timeout: global"))
    }

    /// ben1's numbers read at [`NOW`], then `reports`, a minute apart.
    fn then(reports: &[UsageReport]) -> Readings {
        let mut readings = Readings::default();
        readings.answered(&ben(1), read(40.0), NOW);
        for (n, report) in reports.iter().enumerate() {
            readings.answered(&ben(1), report.clone(), NOW + (n as i64 + 1) * MIN);
        }
        readings
    }

    fn shown(readings: &Readings, at: i64) -> Shown {
        readings.shown(&ben(1), at).expect("something to show")
    }

    #[test]
    fn an_account_not_read_yet_has_nothing_to_show() {
        assert_eq!(Readings::default().shown(&ben(1), NOW), None);
    }

    #[test]
    fn a_read_that_failed_leaves_the_last_numbers_standing_with_their_own_time() {
        for failed in [
            TURNED_AWAY,
            offline(),
            UsageReport::Failed("Anthropic answered 500".into()),
        ] {
            let readings = then(&[failed.clone(), failed.clone()]);
            // Not for a quarter of an hour, as it once was: for a day.
            for later in [2 * MIN, 16 * MIN, 3 * HOUR, 24 * HOUR] {
                assert_eq!(
                    shown(&readings, NOW + later),
                    Shown {
                        report: read(40.0),
                        read_at: Some(NOW),
                        late: Some(failed.clone()),
                    },
                    "{later} s on"
                );
            }
            // After that the failure is all there is to say.
            assert_eq!(
                shown(&readings, NOW + 24 * HOUR + 1),
                Shown {
                    report: failed,
                    read_at: None,
                    late: None,
                }
            );
        }
    }

    #[test]
    fn a_read_that_works_again_is_all_there_is_to_say() {
        let mut readings = then(&[TURNED_AWAY]);
        readings.answered(&ben(1), read(55.0), NOW + 5 * MIN);
        let expected = Shown {
            report: read(55.0),
            read_at: Some(NOW + 5 * MIN),
            late: None,
        };
        assert_eq!(shown(&readings, NOW + 5 * MIN), expected);
        // The app not having asked since is no failure: they stay, dated.
        assert_eq!(shown(&readings, NOW + 72 * HOUR), expected);
    }

    #[test]
    fn a_first_read_that_fails_has_no_numbers_to_stand_in_for_it() {
        let mut readings = Readings::default();
        readings.answered(&ben(1), TURNED_AWAY, NOW);
        assert_eq!(
            shown(&readings, NOW),
            Shown {
                report: TURNED_AWAY,
                read_at: None,
                late: None,
            }
        );
    }

    #[test]
    fn one_account_failing_changes_nothing_for_the_others() {
        let mut readings = Readings::default();
        for n in 1..=5 {
            readings.answered(&ben(n), read(f64::from(n)), NOW);
        }
        readings.answered(&ben(1), TURNED_AWAY, NOW + 10 * MIN);
        readings.answered(&ben(2), read(22.0), NOW + 10 * MIN);
        let of = |n| readings.shown(&ben(n), NOW + 20 * MIN).unwrap();
        assert_eq!(of(1).read_at, Some(NOW));
        assert_eq!((of(2).read_at, of(2).late), (Some(NOW + 10 * MIN), None));
        for n in 3..=5 {
            assert_eq!((of(n).read_at, of(n).late), (Some(NOW), None));
        }
    }

    #[test]
    fn news_of_the_login_is_shown_over_numbers_and_a_refusal_drops_them() {
        for news in [UsageReport::Expired, UsageReport::Unauthorized] {
            assert_eq!(
                shown(&then(std::slice::from_ref(&news)), NOW + MIN),
                Shown {
                    report: news,
                    read_at: None,
                    late: None,
                }
            );
        }
        // Renewed since, and turned away: the numbers from before it lapsed
        // are still its own.
        let renewed = then(&[UsageReport::Expired, TURNED_AWAY]);
        assert_eq!(shown(&renewed, NOW + 2 * MIN).report, read(40.0));
        // Refused, they may have been someone else's.
        let refused = then(&[UsageReport::Unauthorized, TURNED_AWAY]);
        assert_eq!(shown(&refused, NOW + 2 * MIN).report, TURNED_AWAY);
    }

    #[test]
    fn a_renamed_account_keeps_its_numbers_and_a_forgotten_one_leaves_none() {
        let mut readings = then(&[]);
        readings.rename(&ben(1), &ben(9));
        assert_eq!(readings.shown(&ben(1), NOW), None);
        assert_eq!(readings.shown(&ben(9), NOW).unwrap().read_at, Some(NOW));
        readings.forget(&ben(9));
        assert_eq!(readings.shown(&ben(9), NOW), None);

        let mut readings = then(&[]);
        readings.answered(&ben(2), read(1.0), NOW);
        readings.keep_only(&[ben(2)]);
        assert_eq!(readings.shown(&ben(1), NOW), None);
        assert!(readings.shown(&ben(2), NOW).is_some());
    }

    #[test]
    fn signed_in_to_again_an_account_keeps_its_numbers_and_not_what_was_wrong() {
        let mut readings = then(&[TURNED_AWAY]);
        readings.new_login(&ben(1));
        assert_eq!(
            shown(&readings, NOW + MIN),
            Shown {
                report: read(40.0),
                read_at: Some(NOW),
                late: None,
            }
        );
        // A login that was refused left no numbers: not read yet.
        let mut readings = then(&[UsageReport::Unauthorized]);
        readings.new_login(&ben(1));
        assert_eq!(readings.shown(&ben(1), NOW + MIN), None);
    }

    #[test]
    fn what_was_read_since_a_moment_is_only_what_came_of_reads_that_worked() {
        let mut readings = then(&[]);
        readings.answered(&ben(2), read(2.0), NOW + MIN);
        readings.answered(&ben(3), TURNED_AWAY, NOW + MIN);
        readings.answered(&ben(4), read(4.0), NOW + MIN);
        readings.answered(&ben(4), TURNED_AWAY, NOW + 2 * MIN);
        let names: Vec<_> = readings
            .read_since(NOW + 1)
            .into_iter()
            .map(|usage| usage.name)
            .collect();
        assert_eq!(names, ["ben2"]);
    }

    #[test]
    fn a_restart_shows_the_last_numbers_and_that_it_was_turned_away() {
        let mut readings = Readings::default();
        let kept = numbers(vec![window("5h", 40.0)]);
        readings.seed(&ben(1), Some((kept.clone(), NOW)), true);
        assert_eq!(
            shown(&readings, NOW + MIN),
            Shown {
                report: UsageReport::Ok(kept.clone()),
                read_at: Some(NOW),
                late: Some(TURNED_AWAY),
            }
        );
        readings.seed(&ben(1), Some((kept, NOW)), false);
        assert_eq!(shown(&readings, NOW + MIN).late, None);
        readings.seed(&ben(2), None, true);
        assert_eq!(readings.shown(&ben(2), NOW).unwrap().report, TURNED_AWAY);
    }

    // ---- Claude Code's own figures for its account in use

    fn limit(label: &str, percent: f64, resets_in: i64) -> Limit {
        Limit {
            label: label.into(),
            percent,
            resets_at: Some(NOW + resets_in),
        }
    }

    /// ben1's figures, saved `ago` seconds before [`NOW`].
    fn live(ago: i64, limits: Vec<Limit>) -> Live {
        Live {
            account: "ben1".into(),
            saved_at: NOW - ago,
            limits,
        }
    }

    fn percents(shown: &Shown) -> Vec<(&str, f64)> {
        let UsageReport::Ok(usage) = &shown.report else {
            panic!("numbers, not {:?}", shown.report);
        };
        usage
            .windows
            .iter()
            .map(|w| (w.label.as_str(), w.percent))
            .collect()
    }

    /// ben1 read ten minutes before [`NOW`]: 5h 40%, week 20%, Opus 5%.
    fn read_ten_minutes_ago() -> Readings {
        let mut readings = Readings::default();
        let windows = vec![
            window("5h", 40.0),
            window("week", 20.0),
            window("week Opus", 5.0),
        ];
        readings.answered(&ben(1), UsageReport::Ok(numbers(windows)), NOW - 10 * MIN);
        readings
    }

    #[test]
    fn newer_figures_show_over_the_last_read_limit_by_limit() {
        let mut readings = read_ten_minutes_ago();
        let figures = live(
            MIN,
            vec![limit("5h", 88.0, HOUR), limit("week", 31.0, 86_400)],
        );
        // No read had to fail first.
        assert!(readings.figures(&figures, NOW));
        let now = shown(&readings, NOW);
        assert_eq!(
            percents(&now),
            [("5h", 88.0), ("week", 31.0), ("week Opus", 5.0)]
        );
        assert_eq!(now.read_at, Some(NOW - MIN));
        let UsageReport::Ok(usage) = &now.report else {
            unreachable!()
        };
        assert_eq!(usage.windows[1].resets_at, Some(NOW + 86_400));
        // Looked at again they change nothing, so nothing is drawn again.
        assert!(!readings.figures(&figures, NOW));
    }

    /// When ben1's limits reset, in seconds from [`NOW`].
    fn resets(readings: &Readings) -> Vec<i64> {
        let UsageReport::Ok(usage) = shown(readings, NOW).report else {
            panic!("numbers");
        };
        let resets = usage.windows.iter().filter_map(|w| w.resets_at);
        resets.map(|at| at - NOW).collect()
    }

    #[test]
    fn a_period_keeps_the_reset_it_was_first_given_whoever_names_it_a_second_apart() {
        // What the app did about a limit (left it to the user, told of it) is
        // kept by its reset, to the second.
        let mut readings = read_ten_minutes_ago();
        let figures = |ago, five: f64, reset| live(ago, vec![limit("5h", five, reset)]);
        assert!(readings.figures(&figures(MIN, 91.0, HOUR + 1), NOW));
        assert_eq!(percents(&shown(&readings, NOW))[0], ("5h", 91.0));
        assert_eq!(resets(&readings), [HOUR; 3]);

        // The next period is another, and here it is the figures that name
        // it first: a read keeps to that.
        assert!(readings.figures(&figures(30, 2.0, 6 * HOUR - 1), NOW));
        assert_eq!(resets(&readings), [6 * HOUR - 1, HOUR, HOUR]);
        let same = Window {
            resets_at: Some(NOW + 6 * HOUR),
            ..window("5h", 3.0)
        };
        readings.answered(&ben(1), UsageReport::Ok(numbers(vec![same.clone()])), NOW);
        assert_eq!(percents(&shown(&readings, NOW)), [("5h", 3.0)]);
        assert_eq!(resets(&readings), [6 * HOUR - 1]);

        // A read that names a later one, or none, is taken at its word.
        for (resets_in, expected) in [(Some(11 * HOUR), vec![11 * HOUR]), (None, vec![])] {
            let next = Window {
                resets_at: resets_in.map(|secs| NOW + secs),
                ..same.clone()
            };
            readings.answered(&ben(1), UsageReport::Ok(numbers(vec![next])), NOW);
            assert_eq!(resets(&readings), expected);
        }
        // Then the figures' is the first there is.
        assert!(readings.figures(&figures(-1, 4.0, 16 * HOUR), NOW));
        assert_eq!(resets(&readings), [16 * HOUR]);
    }

    #[test]
    fn figures_from_before_the_last_read_change_nothing() {
        let mut readings = read_ten_minutes_ago();
        let older = live(11 * MIN, vec![limit("5h", 88.0, HOUR)]);
        assert!(!readings.figures(&older, NOW));
        assert_eq!(percents(&shown(&readings, NOW))[0], ("5h", 40.0));
    }

    #[test]
    fn a_limit_the_last_read_says_more_of_stays_and_so_does_its_time() {
        // From a session that last spoke to Anthropic a while ago: use only
        // grows within a period, so these are the older ones.
        let mut readings = read_ten_minutes_ago();
        let behind = live(0, vec![limit("5h", 30.0, HOUR), limit("week", 31.0, HOUR)]);
        assert!(readings.figures(&behind, NOW));
        let now = shown(&readings, NOW);
        assert_eq!(percents(&now)[..2], [("5h", 40.0), ("week", 31.0)]);
        assert_eq!(now.read_at, Some(NOW - 10 * MIN));

        // A point apart is the same number rounded another way.
        let mut readings = read_ten_minutes_ago();
        let same = live(0, vec![limit("5h", 39.5, HOUR), limit("week", 20.0, HOUR)]);
        assert!(readings.figures(&same, NOW));
        let now = shown(&readings, NOW);
        assert_eq!(percents(&now)[..2], [("5h", 40.0), ("week", 20.0)]);
        assert_eq!(now.read_at, Some(NOW));
    }

    #[test]
    fn figures_stand_in_for_a_failed_read_and_for_a_lapsed_login() {
        let figures = live(
            MIN,
            vec![limit("5h", 88.0, HOUR), limit("week", 31.0, 86_400)],
        );
        for trouble in [TURNED_AWAY, offline()] {
            // Nothing kept: they are the numbers, dated from when they came,
            // and that the last read failed is still so.
            let mut readings = Readings::default();
            readings.answered(&ben(1), trouble.clone(), NOW);
            assert!(readings.figures(&figures, NOW));
            let now = shown(&readings, NOW);
            assert_eq!(percents(&now), [("5h", 88.0), ("week", 31.0)]);
            assert_eq!(now.read_at, Some(NOW - MIN));
            assert_eq!(now.late, Some(trouble));
        }

        let mut readings = read_ten_minutes_ago();
        readings.answered(&ben(1), UsageReport::Expired, NOW);
        assert!(readings.figures(&figures, NOW));
        let now = shown(&readings, NOW);
        assert_eq!(percents(&now)[0], ("5h", 88.0));
        assert_eq!((now.read_at, now.late), (Some(NOW - MIN), None));
        // For as long as there are any: found lapsed again with none kept,
        // that is what there is to say.
        readings.answered(&ben(1), UsageReport::Expired, NOW + 20 * MIN);
        assert_eq!(
            shown(&readings, NOW + 20 * MIN).report,
            UsageReport::Expired
        );
        // Figures it still has stand in once more, though they are no newer.
        assert!(readings.figures(&figures, NOW));
        assert_eq!(percents(&shown(&readings, NOW))[0], ("5h", 88.0));
    }

    #[test]
    fn figures_that_fall_short_of_the_last_numbers_do_not_stand_in_for_a_lapsed_login() {
        // Another session's, from before them: numbers from before the login
        // lapsed are not shown over that, and these are older still.
        let mut readings = read_ten_minutes_ago();
        readings.answered(&ben(1), UsageReport::Expired, NOW - MIN);
        let behind = live(0, vec![limit("5h", 30.0, HOUR), limit("week", 31.0, HOUR)]);
        assert!(!readings.figures(&behind, NOW));
        assert_eq!(shown(&readings, NOW).report, UsageReport::Expired);
    }

    #[test]
    fn figures_never_stand_in_for_a_refused_login_or_one_never_read() {
        let figures = live(0, vec![limit("5h", 88.0, HOUR)]);
        let mut readings = Readings::default();
        assert!(!readings.figures(&figures, NOW));
        assert_eq!(readings.shown(&ben(1), NOW), None);

        readings.answered(&ben(1), UsageReport::Unauthorized, NOW - MIN);
        assert!(!readings.figures(&figures, NOW));
        assert_eq!(shown(&readings, NOW).report, UsageReport::Unauthorized);
    }

    #[test]
    fn figures_are_not_laid_over_numbers_too_old_to_show() {
        let mut readings = Readings::default();
        readings.answered(
            &ben(1),
            UsageReport::Ok(numbers(vec![window("5h", 40.0), window("week Opus", 5.0)])),
            NOW - 25 * HOUR,
        );
        readings.answered(&ben(1), TURNED_AWAY, NOW - MIN);
        assert!(readings.figures(&live(0, vec![limit("5h", 12.0, HOUR)]), NOW));
        assert_eq!(percents(&shown(&readings, NOW)), [("5h", 12.0)]);
    }
}
