//! Renewing parked Claude Code logins before each usage read: which lapsed
//! ones to try, what came of it, and how one Anthropic refused shows. Asks
//! nobody; `app.rs` renews them with `Engine::renew_parked`.

use std::collections::HashMap;

use pitstop_core::engine::Renewal;
use pitstop_core::usage::UsageReport;
use pitstop_core::ProviderId;

use crate::pacing::AccountId;

/// How long after a parked login's renewal failed the next is tried.
pub const RETRY_AFTER: i64 = 10 * 60;
/// How long after one was refused: only signing in again is likely to mend it.
pub const RETRY_REFUSED_AFTER: i64 = 60 * 60;

/// The renewals that came to nothing, by account, while the app runs.
#[derive(Debug, Clone, Default)]
pub struct Failures(HashMap<String, Failure>);

#[derive(Debug, Clone, Copy)]
struct Failure {
    at: i64,
    /// The login can't be renewed; it stays so until a renewal works.
    refused: bool,
}

impl Failures {
    /// Whether `name`'s lapsed login may be tried at `now`.
    pub fn due(&self, name: &str, now: i64) -> bool {
        self.0.get(name).is_none_or(|f| {
            let wait = if f.refused {
                RETRY_REFUSED_AFTER
            } else {
                RETRY_AFTER
            };
            now - f.at >= wait
        })
    }

    /// Write down what the renewals made at `now` came to. A login refused
    /// once stays refused through failures to reach Anthropic after.
    pub fn note(&mut self, renewed: &[(String, Renewal)], now: i64) {
        for (name, outcome) in renewed {
            let refused = match outcome {
                Renewal::Renewed => {
                    self.0.remove(name);
                    continue;
                }
                Renewal::Refused => true,
                Renewal::Failed(_) => self.0.get(name).is_some_and(|f| f.refused),
            };
            self.0.insert(name.clone(), Failure { at: now, refused });
        }
    }

    /// `report` of the account `of` as it is, except that a Claude Code login
    /// that can't be renewed shows as one to sign in to again, not as one
    /// that merely lapsed: no switch or warm-up would renew it either.
    pub fn mark_refused(&self, of: &AccountId, report: UsageReport) -> UsageReport {
        let refused =
            of.0 == ProviderId::ClaudeCode && self.0.get(&of.1).is_some_and(|f| f.refused);
        if refused && report == UsageReport::Expired {
            UsageReport::Unauthorized
        } else {
            report
        }
    }

    /// What became of `old`'s renewals now belongs to `new`.
    pub fn rename(&mut self, old: &AccountId, new: &AccountId) {
        if old.0 != ProviderId::ClaudeCode {
            return;
        }
        if let Some(failure) = self.0.remove(&old.1) {
            self.0.insert(new.1.clone(), failure);
        }
    }

    /// Forget the accounts not in `known`.
    pub fn keep_only(&mut self, known: &[AccountId]) {
        self.0.retain(|name, _| {
            known
                .iter()
                .any(|id| id.0 == ProviderId::ClaudeCode && id.1 == *name)
        });
    }

    /// `of` is gone, or was signed in to again: its login was never tried.
    pub fn forget(&mut self, of: &AccountId) {
        if of.0 == ProviderId::ClaudeCode {
            self.0.remove(&of.1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    /// How `name`'s lapsed Claude Code login shows.
    fn lapsed(failures: &Failures, name: &str) -> UsageReport {
        let of = (ProviderId::ClaudeCode, name.to_owned());
        failures.mark_refused(&of, UsageReport::Expired)
    }

    #[test]
    fn a_failed_renewal_waits_before_the_next_and_a_renewed_one_does_not() {
        let mut failures = Failures::default();
        assert!(failures.due("ben2", NOW));

        failures.note(
            &[
                ("ben2".into(), Renewal::Failed("network: timeout".into())),
                ("ben3".into(), Renewal::Refused),
                ("ben4".into(), Renewal::Renewed),
            ],
            NOW,
        );
        assert!(!failures.due("ben2", NOW + RETRY_AFTER - 1));
        assert!(failures.due("ben2", NOW + RETRY_AFTER));
        assert!(!failures.due("ben3", NOW + RETRY_AFTER));
        assert!(failures.due("ben3", NOW + RETRY_REFUSED_AFTER));
        assert!(failures.due("ben4", NOW));

        failures.note(&[("ben2".into(), Renewal::Renewed)], NOW + RETRY_AFTER);
        assert!(failures.due("ben2", NOW + RETRY_AFTER));
    }

    #[test]
    fn a_refused_login_stays_refused_through_a_failure_to_reach_anthropic() {
        let mut failures = Failures::default();
        failures.note(&[("ben2".into(), Renewal::Refused)], NOW);
        failures.note(
            &[("ben2".into(), Renewal::Failed("network: timeout".into()))],
            NOW + RETRY_REFUSED_AFTER,
        );
        assert_eq!(lapsed(&failures, "ben2"), UsageReport::Unauthorized);

        failures.note(
            &[("ben2".into(), Renewal::Renewed)],
            NOW + 2 * RETRY_REFUSED_AFTER,
        );
        assert_eq!(lapsed(&failures, "ben2"), UsageReport::Expired);
    }

    #[test]
    fn only_a_refused_login_still_lapsed_shows_as_one_to_sign_in_again() {
        let mut failures = Failures::default();
        failures.note(
            &[
                ("ben2".into(), Renewal::Refused),
                ("ben3".into(), Renewal::Failed("network: timeout".into())),
            ],
            NOW,
        );
        assert_eq!(lapsed(&failures, "ben2"), UsageReport::Unauthorized);
        assert_eq!(lapsed(&failures, "ben3"), UsageReport::Expired);
        // An account of another tool that bears the same name is not it.
        let codex = (ProviderId::Codex, "ben2".to_owned());
        assert_eq!(
            failures.mark_refused(&codex, UsageReport::Expired),
            UsageReport::Expired
        );

        // Its token reads after all, and that stands.
        let turned_away = UsageReport::RateLimited { retry_after: None };
        let of = (ProviderId::ClaudeCode, "ben2".to_owned());
        assert_eq!(failures.mark_refused(&of, turned_away.clone()), turned_away);
    }

    #[test]
    fn a_refusal_follows_a_rename_and_goes_with_the_login_it_was_of() {
        let mut failures = Failures::default();
        failures.note(&[("ben2".into(), Renewal::Refused)], NOW);
        let of = |provider, name: &str| (provider, name.to_owned());
        // Codex's account of that name has nothing to do with it.
        failures.rename(&of(ProviderId::Codex, "ben2"), &of(ProviderId::Codex, "x"));
        failures.forget(&of(ProviderId::Codex, "ben2"));
        assert_eq!(lapsed(&failures, "ben2"), UsageReport::Unauthorized);

        failures.rename(
            &of(ProviderId::ClaudeCode, "ben2"),
            &of(ProviderId::ClaudeCode, "work"),
        );
        assert_eq!(lapsed(&failures, "work"), UsageReport::Unauthorized);
        assert_eq!(lapsed(&failures, "ben2"), UsageReport::Expired);
        assert!(!failures.due("work", NOW + 1));

        // Signed in to again: the next time it lapses it is renewed at once.
        failures.forget(&of(ProviderId::ClaudeCode, "work"));
        assert_eq!(lapsed(&failures, "work"), UsageReport::Expired);
        assert!(failures.due("work", NOW + 1));
    }
}
