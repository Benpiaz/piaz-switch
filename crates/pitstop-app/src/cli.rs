//! What the app does for programs that run apart from it: the usage it keeps
//! for Claude Code's status line, the `statusline` and `renew` subcommands
//! its own program answers before any window or tray starts, and the
//! Settings controls that hook them up (Claude Code's `statusLine`, the
//! daily renewal job).
//!
//! The app's program answers them, not only the `piaz-switch` command line,
//! because the installers ship the app alone: this program is the one every
//! user has, and on Windows it opens no console window when the scheduler
//! runs it.

use std::path::PathBuf;
use std::sync::Mutex;

use pitstop_core::activity::By;
use pitstop_core::claude_settings::{self, StatusLine};
use pitstop_core::engine::Renewal;
use pitstop_core::presence::{self, Claim, Presence};
use pitstop_core::schedule::{self, RenewRun};
use pitstop_core::usage::Http;
use pitstop_core::usage_cache::{self, status, AccountCache, Cache, ToolCache, WindowCache};
use pitstop_core::{statusline, Host, ProviderId};
use serde::Serialize;

use crate::app;
use crate::model::{Snapshot, ToolView, UiError, UsageView};
use crate::tracker::Tracker;

// ---------- subcommands, before anything else starts ----------

/// Answer `statusline` or `renew` and say with what code to exit; none for
/// any other start, which goes on to the app.
pub fn headless(args: &[String]) -> Option<i32> {
    use std::io::Write;
    let line = match args.first().map(String::as_str) {
        Some(claude_settings::SUBCOMMAND) => statusline::run(&app::host()),
        Some(schedule::SUBCOMMAND) => renew_report(),
        _ => return None,
    };
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
    Some(0)
}

/// Renew the parked logins that are due, unless the app is open, and say
/// what came of it.
fn renew_report() -> String {
    match schedule::renew_now(
        &app::engine(),
        &Http::new(),
        By::Cli,
        app::now(),
        &presence::app_process_running,
    ) {
        Ok(RenewRun::AppOpen) => "Piaz Switch is open and renews parked logins itself.".into(),
        Ok(RenewRun::Unsure) => {
            "Couldn't tell whether Piaz Switch is open, so nothing was renewed.".into()
        }
        Ok(RenewRun::Ran(renewed)) if renewed.is_empty() => "No parked login was due.".into(),
        Ok(RenewRun::Ran(renewed)) => renewed
            .iter()
            .map(|(name, renewal)| match renewal {
                Renewal::Renewed => format!("{name}: renewed"),
                Renewal::Refused => {
                    format!("{name}: refused; sign in to it again in Piaz Switch")
                }
                Renewal::Failed(why) => format!("{name}: not renewed ({why})"),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Err(e) => format!("Couldn't renew parked logins: {e}"),
    }
}

// ---------- the app's presence ----------

static PRESENCE: Mutex<Option<Presence>> = Mutex::new(None);

/// Hold the lock that tells the daily renewal the app is open. False when a
/// renewal holds it right now: the app then leaves renewing to it this time.
pub fn hold_presence() -> bool {
    let mut held = PRESENCE.lock().unwrap_or_else(|e| e.into_inner());
    if held.is_some() {
        return true;
    }
    match presence::claim(&app::host().home()) {
        Claim::Held(lock) => {
            *held = Some(lock);
            true
        }
        Claim::Busy => false,
        // No lock to be had: renewing as before is safer than never.
        Claim::Unknown => true,
    }
}

// ---------- the usage the status line reads ----------

/// `snapshot` as the cache keeps it, and what the next start goes on with of
/// the `tracker` it was built from.
pub fn cache_of(snapshot: &Snapshot, tracker: &Tracker) -> Cache {
    let turned_away = |tool: &ToolView, name: &str| {
        let provider = ProviderId::parse(tool.id).ok()?;
        tracker.turned_away(&(provider, name.to_owned()))
    };
    Cache {
        read_at: snapshot.updated_at,
        tools: snapshot
            .tools
            .iter()
            .filter(|t| !t.accounts.is_empty())
            .map(|t| ToolCache {
                provider: t.id.into(),
                accounts: t
                    .accounts
                    .iter()
                    .map(|a| {
                        let (state, windows) = match &a.usage {
                            Some(UsageView::Ok { windows, .. }) => (
                                status::OK,
                                windows
                                    .iter()
                                    .filter(|w| !w.quiet)
                                    .map(|w| WindowCache {
                                        label: w.label.clone(),
                                        percent: w.percent,
                                        resets_at: w.resets_at,
                                        length_secs: w.length_secs,
                                        idle: w.idle,
                                    })
                                    .collect(),
                            ),
                            Some(UsageView::Expired) => (status::EXPIRED, Vec::new()),
                            Some(UsageView::Unauthorized) => (status::REFUSED, Vec::new()),
                            Some(UsageView::Failed { .. }) => (status::FAILED, Vec::new()),
                            None => (status::UNREAD, Vec::new()),
                        };
                        AccountCache {
                            name: a.name.clone(),
                            in_use: a.in_use,
                            plan: a.plan.clone(),
                            status: state.into(),
                            windows,
                            read_at: a.read_at,
                            turned_away: turned_away(t, &a.name),
                        }
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// The snapshot last kept, by its revision, and what was written of it, so an
/// unchanged one writes nothing and an older one that comes late neither.
struct Kept {
    revision: u64,
    bytes: Vec<u8>,
}

impl Kept {
    const NOTHING: Kept = Kept {
        revision: 0,
        bytes: Vec::new(),
    };

    fn keep(&mut self, host: &dyn Host, snapshot: &Snapshot, tracker: &Tracker) {
        if snapshot.is_unread() || snapshot.revision < self.revision {
            return;
        }
        let cache = cache_of(snapshot, tracker);
        let bytes = usage_cache::to_bytes(&cache);
        if bytes == self.bytes || usage_cache::save(host, &cache).is_ok() {
            self.revision = snapshot.revision;
            self.bytes = bytes;
        }
    }
}

static KEPT: Mutex<Kept> = Mutex::new(Kept::NOTHING);

/// Keep the usage in `snapshot`, built from `tracker`, for the status line,
/// the command line and the next start, when it changed. While nothing is
/// known yet there is nothing new to keep: what the last run kept stays,
/// rather than every account turning unread.
pub fn keep_usage(snapshot: &Snapshot, tracker: &Tracker) {
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    kept.keep(&app::host(), snapshot, tracker);
}

// ---------- Settings: Command line ----------

/// This program, as Claude Code and the scheduler run it.
fn program() -> Result<PathBuf, UiError> {
    std::env::current_exe().map_err(|e| UiError::new("io", e.to_string()))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandLine {
    /// Claude Code's status line: `absent`, `ours`, `stale` (ours, running
    /// another copy of the app), `other` or `unreadable`.
    pub status_line: &'static str,
    /// The command that shows the line, to add or to copy.
    pub command: String,
    /// Whether this system can run the daily renewal.
    pub keep_fresh_supported: bool,
    pub keep_fresh: bool,
}

fn command_line() -> Result<CommandLine, UiError> {
    let command = claude_settings::command_for(&program()?);
    let status_line = match claude_settings::read(&app::host()) {
        StatusLine::Absent => "absent",
        StatusLine::Ours(line) if line == command => "ours",
        StatusLine::Ours(_) => "stale",
        StatusLine::Other(_) => "other",
        StatusLine::Unreadable => "unreadable",
    };
    let supported = schedule::supported();
    Ok(CommandLine {
        status_line,
        command,
        keep_fresh_supported: supported,
        keep_fresh: supported && schedule::installed(&app::real_home()).unwrap_or(false),
    })
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("a blocking task panicked")
}

#[tauri::command]
pub async fn command_line_status() -> Result<CommandLine, UiError> {
    blocking(command_line).await
}

/// Add Piaz Switch's status line to Claude Code, or take it away; someone
/// else's line is never replaced.
#[tauri::command]
pub async fn set_status_line(on: bool) -> Result<CommandLine, UiError> {
    blocking(move || {
        if on {
            crate::updates::must_last()?;
        }
        let host = app::host();
        let changed = if on {
            claude_settings::add(&host, &claude_settings::command_for(&program()?))
        } else {
            claude_settings::remove(&host)
        };
        changed.map_err(|e| UiError::from(&e))?;
        if on {
            crate::telemetry::feature("statusLine.add");
        }
        command_line()
    })
    .await
}

/// Have the system renew parked logins once a day, or stop it.
#[tauri::command]
pub async fn set_keep_fresh(on: bool) -> Result<CommandLine, UiError> {
    blocking(move || {
        if on {
            crate::updates::must_last()?;
        }
        let home = app::real_home();
        let changed = if on {
            schedule::install(&home, &program()?)
        } else {
            schedule::uninstall(&home)
        };
        changed.map_err(|e| UiError::from(&e))?;
        if on {
            crate::telemetry::feature("keepFresh.on");
        }
        command_line()
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AccountView, LiveView, WindowView};
    use pitstop_core::testing::FakeHost;
    use pitstop_core::usage_cache::TurnedAway;

    fn window(label: &str, quiet: bool) -> WindowView {
        WindowView {
            label: label.into(),
            percent: 40.0,
            resets_at: Some(10),
            length_secs: Some(18_000),
            quiet,
            idle: false,
        }
    }

    fn account(name: &str, in_use: bool, usage: Option<UsageView>) -> AccountView {
        AccountView {
            name: name.into(),
            label: Some(format!("{name}@example.com")),
            plan: Some("Max 5x".into()),
            in_use,
            parked_at: None,
            usage,
            read_at: None,
            late: None,
            next_read_at: None,
        }
    }

    #[test]
    fn the_cache_keeps_limits_and_states_and_never_an_email() {
        let tools = vec![
            ToolView {
                id: "claude-code",
                name: "Claude Code",
                installed: Some(true),
                live: LiveView::Account {
                    name: "ben1".into(),
                },
                accounts: vec![
                    account(
                        "ben1",
                        true,
                        Some(UsageView::Ok {
                            windows: vec![window("5h", false), window("week Opus", true)],
                            balance: None,
                        }),
                    ),
                    account("ben2", false, Some(UsageView::Unauthorized)),
                    account("ben3", false, None),
                ],
            },
            ToolView {
                id: "codex",
                name: "Codex",
                installed: Some(false),
                live: LiveView::LoggedOut,
                accounts: Vec::new(),
            },
        ];
        let cache = cache_of(&snapshot_of(Some(99), tools), &Tracker::default());
        assert_eq!(cache.read_at, Some(99));
        // A tool without accounts is left out.
        assert_eq!(cache.tools.len(), 1);
        let accounts = &cache.tool("claude-code").unwrap().accounts;
        assert_eq!(accounts[0].status, status::OK);
        assert!(accounts[0].in_use);
        // A per-model limit nobody used is left out, as in the window.
        assert_eq!(accounts[0].windows.len(), 1);
        assert_eq!(accounts[1].status, status::REFUSED);
        assert_eq!(accounts[2].status, status::UNREAD);
        let json = String::from_utf8(usage_cache::to_bytes(&cache)).unwrap();
        assert!(!json.contains("example.com"));
    }

    #[test]
    fn each_account_is_kept_with_its_own_time_and_how_one_turned_away_stands() {
        use pitstop_core::engine::AccountUsage;
        use pitstop_core::usage::{Usage, UsageReport};
        let answered = |name: &str, report| AccountUsage {
            provider: ProviderId::ClaudeCode,
            name: name.into(),
            report,
        };
        let turned_away = || UsageReport::RateLimited {
            retry_after: Some(60),
        };
        let tracker = Tracker::having_read(
            &[
                answered("ben1", turned_away()),
                answered("ben2", UsageReport::Failed("network: timeout".into())),
                answered("ben3", UsageReport::Ok(Usage::default())),
                answered("ben4", turned_away()),
            ],
            900,
        );
        let read = |name: &str| AccountView {
            read_at: Some(500),
            ..account(
                name,
                false,
                Some(UsageView::Ok {
                    windows: vec![window("5h", false)],
                    balance: None,
                }),
            )
        };
        let unread = UsageView::Failed {
            message: "as the test has it".into(),
            rate_limited: true,
            offline: false,
            why: None,
        };
        let tools = vec![ToolView {
            id: "claude-code",
            name: "Claude Code",
            installed: Some(true),
            live: LiveView::LoggedOut,
            accounts: vec![
                read("ben1"),
                read("ben2"),
                read("ben3"),
                account("ben4", false, Some(unread)),
            ],
        }];
        let cache = cache_of(&snapshot_of(Some(700), tools), &tracker);
        assert_eq!(cache.read_at, Some(700));
        let kept: Vec<_> = cache.tools[0]
            .accounts
            .iter()
            .map(|a| (a.status.as_str(), a.windows.len(), a.read_at, a.turned_away))
            .collect();
        let refused = Some(TurnedAway {
            asked_at: Some(900),
            refused: true,
            until: Some(960),
            strain: 1,
            good: 0,
            looked: false,
        });
        assert_eq!(
            kept,
            [
                // Its numbers still stand, so they are still good to go by.
                (status::OK, 1, Some(500), refused),
                (status::OK, 1, Some(500), None),
                (status::OK, 1, Some(500), None),
                (status::FAILED, 0, None, refused),
            ]
        );
    }

    /// A snapshot of `tools`, the newest of their usage read at `updated_at`.
    fn snapshot_of(updated_at: Option<i64>, tools: Vec<ToolView>) -> Snapshot {
        let engine = pitstop_core::Engine::new(FakeHost::new());
        let input = crate::model::Input {
            revision: 1,
            now: 1_000,
            tracker: &Default::default(),
            installed: &[],
            settings: &Default::default(),
            language: crate::i18n::Lang::En,
            autostart: false,
            warm: &[],
        };
        Snapshot {
            updated_at,
            tools,
            ..crate::model::build(&engine, &input)
        }
    }

    /// ben1's five hours at 40%, as the snapshot `revision` has it, read at
    /// `read_at`; none without.
    fn snapshot(revision: u64, read_at: Option<i64>) -> Snapshot {
        let usage = read_at.map(|_| UsageView::Ok {
            windows: vec![window("5h", false)],
            balance: None,
        });
        let tool = ToolView {
            id: "claude-code",
            name: "Claude Code",
            installed: Some(true),
            live: LiveView::LoggedOut,
            accounts: vec![AccountView {
                read_at,
                ..account("ben1", true, usage)
            }],
        };
        Snapshot {
            revision,
            ..snapshot_of(read_at, vec![tool])
        }
    }

    /// Keep `snapshot` with nobody turned away.
    fn keep(kept: &mut Kept, host: &FakeHost, snapshot: &Snapshot) {
        kept.keep(host, snapshot, &Tracker::default());
    }

    #[test]
    fn a_start_that_knows_nothing_yet_leaves_what_the_last_run_kept() {
        let host = FakeHost::new();
        let mut before = Kept::NOTHING;
        keep(&mut before, &host, &snapshot(9, Some(500)));
        let last_run = usage_cache::load(&host).unwrap();
        assert_eq!(last_run.read_at, Some(500));

        let mut kept = Kept::NOTHING;
        keep(&mut kept, &host, &snapshot(1, None));
        assert_eq!(usage_cache::load(&host).unwrap(), last_run);
        // Its first numbers are then kept over them.
        keep(&mut kept, &host, &snapshot(2, Some(600)));
        assert_eq!(usage_cache::load(&host).unwrap().read_at, Some(600));
    }

    #[test]
    fn an_older_snapshot_that_comes_late_is_not_kept_over_a_newer_one() {
        let host = FakeHost::new();
        let mut kept = Kept::NOTHING;
        keep(&mut kept, &host, &snapshot(5, Some(600)));
        keep(&mut kept, &host, &snapshot(4, Some(500)));
        assert_eq!(usage_cache::load(&host).unwrap().read_at, Some(600));
        // Also when the newer one said nothing new and so wrote nothing.
        keep(&mut kept, &host, &snapshot(7, Some(600)));
        keep(&mut kept, &host, &snapshot(6, Some(500)));
        assert_eq!(usage_cache::load(&host).unwrap().read_at, Some(600));
        keep(&mut kept, &host, &snapshot(8, Some(700)));
        assert_eq!(usage_cache::load(&host).unwrap().read_at, Some(700));
    }

    #[test]
    fn the_file_is_written_only_when_something_in_it_changed() {
        use pitstop_core::engine::AccountUsage;
        use pitstop_core::usage::UsageReport;
        let host = FakeHost::new();
        let mut kept = Kept::NOTHING;
        // Whether keeping ben1's numbers wrote them down, turned away at
        // `at` as it was since.
        let mut writes = |revision, at| {
            let turned_away = AccountUsage {
                provider: ProviderId::ClaudeCode,
                name: "ben1".into(),
                report: UsageReport::RateLimited { retry_after: None },
            };
            host.put_file(usage_cache::path(&host), b"as it was".to_vec());
            let tracker = Tracker::having_read(&[turned_away], at);
            kept.keep(&host, &snapshot(revision, Some(500)), &tracker);
            usage_cache::load(&host).is_some()
        };
        assert!(writes(1, 600));
        assert!(!writes(2, 600));
        assert!(writes(3, 700), "turned away again since");
        assert!(!writes(4, 700));
    }

    #[test]
    fn only_the_two_subcommands_are_answered_before_the_app() {
        assert_eq!(headless(&[]), None);
        assert_eq!(headless(&["--hidden".into()]), None);
        assert_eq!(headless(&["statuslines".into()]), None);
    }
}
