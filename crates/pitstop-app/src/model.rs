//! What the window and the tray menu show, built from pitstop-core in one
//! place so the two always agree. Pure: no Tauri, no clock, no network.
//!
//! Nothing in here may carry a token: the snapshot goes to the webview as
//! JSON, and only names, emails, plans, usage and states belong there.

use pitstop_core::live::Live;
use pitstop_core::usage::UsageReport;
use pitstop_core::{Engine, Error, Host, ProviderId};
use serde::Serialize;

use crate::i18n::{self, Lang};
use crate::pacing::{is_ahead, Account};
use crate::readings::KEEP_FOR;
use crate::settings::Settings;
use crate::tracker::Tracker;

/// How old the numbers of the account in use may be for the app to act on
/// them by itself: they are being spent from.
pub const TRUST_IN_USE: i64 = 15 * 60;
/// The same for a parked account: nobody on this computer spends from it, and
/// it is read less often.
pub const TRUST_PARKED: i64 = 45 * 60;
/// Numbers older than this are old wherever they are said in a line: they
/// carry the time they were read, or a `~`.
pub const OLD_AFTER: i64 = 15 * 60;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub revision: u64,
    /// Epoch seconds the snapshot was made at, for "resets in" and pace.
    pub now: i64,
    /// A pass over the accounts' usage is under way.
    pub reading: bool,
    /// When the newest of the numbers shown was read.
    pub updated_at: Option<i64>,
    /// Why the accounts could not be read at all.
    pub error: Option<UiError>,
    pub tools: Vec<ToolView>,
    pub suggestions: Vec<Suggestion>,
    pub language: &'static str,
    /// The language chosen in Settings; none follows the system.
    pub language_choice: Option<String>,
    /// The theme chosen in Settings; none follows the system.
    pub theme_choice: Option<String>,
    pub autostart: bool,
    pub dismissed_tips: Vec<String>,
    pub version: &'static str,
    /// Automatic switch, run-out notifications and warm-ups, for Settings.
    pub automation: Automation,
}

impl Snapshot {
    /// The accounts, and which of them are in use, as this look found them.
    pub fn accounts(&self) -> Vec<Account> {
        self.tools
            .iter()
            .filter_map(|tool| Some((ProviderId::parse(tool.id).ok()?, &tool.accounts)))
            .flat_map(|(provider, accounts)| {
                accounts.iter().map(move |a| Account {
                    id: (provider, a.name.clone()),
                    in_use: a.in_use,
                })
            })
            .collect()
    }

    /// Whether it says nothing of anybody's usage yet: the accounts couldn't
    /// be read, or no answer about any has come.
    pub fn is_unread(&self) -> bool {
        let mut accounts = self.tools.iter().flat_map(|t| &t.accounts).peekable();
        self.error.is_some()
            || accounts.peek().is_some() && accounts.all(|account| account.usage.is_none())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Automation {
    pub auto_switch: bool,
    pub auto_switch_at: u8,
    pub use_first: crate::duty::UseFirst,
    pub notify_run_out: bool,
    pub notify_near: bool,
    pub warm_from: String,
    pub warm_to: String,
    /// One per Claude Code account.
    pub warm_up: Vec<WarmRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmRow {
    pub name: String,
    pub plan: Option<String>,
    pub on: bool,
    /// Where it stands, as last judged; none while warm-up is off for it.
    pub standing: Option<crate::duty::WarmStanding>,
    /// When a warm-up last started its period.
    pub warmed_at: Option<i64>,
}

/// What the last round of duties judged of one account's warm-up.
#[derive(Debug, Clone, PartialEq)]
pub struct WarmState {
    pub name: String,
    pub standing: crate::duty::WarmStanding,
    pub warmed_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolView {
    /// `claude-code` or `codex`.
    pub id: &'static str,
    pub name: &'static str,
    /// Whether its program was found, once looked for.
    pub installed: Option<bool>,
    pub live: LiveView,
    pub accounts: Vec<AccountView>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub enum LiveView {
    /// The tool is signed in to nobody.
    LoggedOut,
    /// Signed in to this enrolled account.
    Account { name: String },
    /// Signed in to someone Pitstop does not manage.
    Unmanaged {
        label: Option<String>,
        plan: Option<String>,
        /// The account the login's own record names, where its token was
        /// found to be someone else's: signing in again in the tool mends it.
        recorded: Option<String>,
    },
    /// The login could not be read.
    Unknown { message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    pub name: String,
    pub label: Option<String>,
    pub plan: Option<String>,
    pub in_use: bool,
    pub parked_at: Option<u64>,
    pub usage: Option<UsageView>,
    /// When the numbers in `usage` were read; none without any.
    pub read_at: Option<i64>,
    /// The last read failed: the numbers are from before it.
    pub late: Option<LateView>,
    /// When the app next asks for its usage by itself.
    pub next_read_at: Option<i64>,
}

impl AccountView {
    /// Whether its numbers are old, as of `now`.
    pub fn is_old(&self, now: i64) -> bool {
        self.read_at.is_some_and(|at| now - at > OLD_AFTER)
    }

    /// How its last read failed, whether or not there are numbers from before
    /// it; none when it worked, or brought news of the login.
    pub fn failure(&self) -> Option<Late> {
        match &self.usage {
            Some(UsageView::Failed {
                rate_limited,
                offline,
                ..
            }) => Some(Late::of(*rate_limited, *offline)),
            _ => self.late.as_ref().map(|late| late.why),
        }
    }
}

/// Why an account's numbers are not newer.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LateView {
    pub why: Late,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Late {
    /// The service turned the read away for coming too often.
    RateLimited,
    /// No answer came back.
    Offline,
    Failed,
}

impl Late {
    fn of(rate_limited: bool, offline: bool) -> Self {
        if rate_limited {
            Late::RateLimited
        } else if offline {
            Late::Offline
        } else {
            Late::Failed
        }
    }
}

impl LateView {
    /// What `report`, a read that failed, says of numbers from before it.
    fn of(report: &UsageReport) -> Option<Self> {
        let UsageView::Failed {
            message,
            rate_limited,
            offline,
            ..
        } = UsageView::from(report)
        else {
            return None;
        };
        Some(LateView {
            why: Late::of(rate_limited, offline),
            message,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum UsageView {
    Ok {
        windows: Vec<WindowView>,
        /// Money left, for a prepaid account (DeepSeek).
        #[serde(skip_serializing_if = "Option::is_none")]
        balance: Option<BalanceView>,
    },
    /// The access token has lapsed; switching to the account renews it.
    Expired,
    /// The service refused the login: it has to sign in again.
    Unauthorized,
    Failed {
        message: String,
        /// The service turned the read away for coming too often.
        #[serde(rename = "rateLimited")]
        rate_limited: bool,
        /// No answer came back: offline, or a link too slow to finish the read.
        offline: bool,
        /// A reason the window words itself, where the read says one
        /// (Antigravity in T3 Code: `agyNotFound`, `agyTooOld`, `agyTooSlow`,
        /// `agyUnknownLogin`).
        #[serde(skip_serializing_if = "Option::is_none")]
        why: Option<&'static str>,
    },
}

/// What a failed read's message says, where the window words it itself.
fn failure_why(message: &str) -> Option<&'static str> {
    use pitstop_core::agy_usage;
    match message {
        agy_usage::NOT_FOUND => Some("agyNotFound"),
        agy_usage::TOO_OLD => Some("agyTooOld"),
        agy_usage::TOOK_TOO_LONG => Some("agyTooSlow"),
        agy_usage::UNKNOWN_LOGIN => Some("agyUnknownLogin"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BalanceView {
    pub amount: f64,
    /// `USD`, `CNY`…
    pub currency: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowView {
    /// `5h`, `week`, `week Opus`…
    pub label: String,
    pub percent: f64,
    pub resets_at: Option<i64>,
    pub length_secs: Option<i64>,
    /// A per-model limit nobody has used: the window counts it in totals
    /// over accounts, not in an account's own list.
    pub quiet: bool,
    /// Nothing used and no period running: it starts with the first use.
    pub idle: bool,
}

/// The account in use ran out of a limit and another has room.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    pub provider: &'static str,
    pub from: String,
    pub to: String,
    pub window: String,
}

/// An error as the UI shows it: a code to translate, and the English
/// message for anything without a translation.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UiError {
    pub code: &'static str,
    pub message: String,
    /// The account an error is about, for the window's own wording.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl UiError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        UiError {
            code,
            message: message.into(),
            name: None,
        }
    }
}

impl From<&Error> for UiError {
    fn from(e: &Error) -> Self {
        let code = e.code();
        let name = match e {
            Error::AlreadyEnrolled { name, .. }
            | Error::WrongAccount { name, .. }
            | Error::DuplicateAccount(name, _)
            | Error::UnknownAccount(name)
            | Error::InvalidName(name)
            | Error::EditorStillOpen(name) => Some(name.clone()),
            _ => None,
        };
        UiError {
            code,
            message: e.to_string(),
            name,
        }
    }
}

/// Everything besides pitstop-core's own state that a snapshot shows.
pub struct Input<'a> {
    pub revision: u64,
    pub now: i64,
    pub tracker: &'a Tracker,
    pub installed: &'a [(ProviderId, bool)],
    pub settings: &'a Settings,
    pub language: Lang,
    pub autostart: bool,
    /// Warm-up standings from the last round of duties.
    pub warm: &'a [WarmState],
}

pub fn build<H: Host>(engine: &Engine<H>, input: &Input) -> Snapshot {
    let mut snapshot = Snapshot {
        revision: input.revision,
        now: input.now,
        reading: input.tracker.reading(),
        updated_at: None,
        error: None,
        tools: Vec::new(),
        suggestions: Vec::new(),
        language: input.language.code(),
        language_choice: input.settings.language.clone(),
        theme_choice: input.settings.theme.clone(),
        autostart: input.autostart,
        dismissed_tips: input.settings.dismissed_tips.clone(),
        version: env!("CARGO_PKG_VERSION"),
        automation: Automation {
            auto_switch: input.settings.auto_switch,
            auto_switch_at: input.settings.auto_switch_at,
            use_first: input.settings.use_first,
            notify_run_out: input.settings.notify_run_out,
            notify_near: input.settings.notify_near,
            warm_from: input.settings.warm_from.clone(),
            warm_to: input.settings.warm_to.clone(),
            warm_up: Vec::new(),
        },
    };
    let state = match engine.state() {
        Ok(state) => state,
        Err(e) => {
            snapshot.error = Some(UiError::from(&e));
            return snapshot;
        }
    };

    snapshot.tools = ProviderId::ALL
        .iter()
        .map(|&pid| {
            let installed = input
                .installed
                .iter()
                .find(|(p, _)| *p == pid)
                .map(|(_, found)| *found);
            // An editor's data outlives the editor: once it is gone, the
            // login it left is nobody's business.
            let live = if pid.is_editor() && installed == Some(false) {
                Ok(Live::LoggedOut)
            } else {
                engine.live(pid)
            };
            // An unreadable login leaves the record as the best guess.
            let in_use = match &live {
                Ok(Live::Account(name)) => Some(name.clone()),
                Ok(_) => None,
                Err(_) => state.active_name(pid).cloned(),
            };
            let live = match live {
                Ok(Live::LoggedOut) => LiveView::LoggedOut,
                Ok(Live::Account(name)) => LiveView::Account { name },
                Ok(Live::Unmanaged {
                    label,
                    plan,
                    recorded,
                }) => LiveView::Unmanaged {
                    label,
                    plan,
                    recorded,
                },
                Err(e) => LiveView::Unknown {
                    message: e.to_string(),
                },
            };
            let accounts = state
                .accounts
                .iter()
                .filter(|a| a.provider == pid)
                .map(|a| {
                    let id = (pid, a.name.clone());
                    let shown = input.tracker.shown(&id, input.now);
                    let in_use = in_use.as_deref() == Some(a.name.as_str());
                    AccountView {
                        name: a.name.clone(),
                        label: a.label.clone(),
                        // What the last read says beats what the parked login said.
                        plan: shown
                            .as_ref()
                            .and_then(|s| match &s.report {
                                UsageReport::Ok(u) => u.plan.clone(),
                                _ => None,
                            })
                            .or_else(|| a.plan.clone()),
                        in_use,
                        parked_at: a.parked_at,
                        usage: shown.as_ref().map(|s| UsageView::from(&s.report)),
                        read_at: shown.as_ref().and_then(|s| s.read_at),
                        late: shown
                            .and_then(|s| s.late)
                            .and_then(|report| LateView::of(&report)),
                        next_read_at: Some(input.tracker.next_at(&id, in_use, input.now)),
                    }
                })
                .collect();
            ToolView {
                id: pid.as_str(),
                name: pid.display_name(),
                installed,
                live,
                accounts,
            }
        })
        .collect();
    snapshot.updated_at = snapshot
        .tools
        .iter()
        .flat_map(|t| &t.accounts)
        .filter_map(|a| a.read_at)
        .max();
    // A limit past its reset has started afresh, whatever the last reading
    // said; until the next read shows the new share, it is shown unused.
    for account in snapshot
        .tools
        .iter_mut()
        .flat_map(|t| t.accounts.iter_mut())
    {
        if let Some(UsageView::Ok { windows, .. }) = &mut account.usage {
            for w in windows.iter_mut() {
                w.percent = crate::duty::used_now(w, input.now);
            }
        }
    }
    snapshot.suggestions = suggestions(
        &trusted(&snapshot.tools, input.now),
        input.settings.use_first,
        input.now,
    );
    snapshot.automation.warm_up = snapshot
        .tools
        .iter()
        .filter(|t| t.id == ProviderId::ClaudeCode.as_str())
        .flat_map(|t| &t.accounts)
        .map(|a| {
            let on = input.settings.warm_up.contains(&a.name);
            let judged = input.warm.iter().find(|w| w.name == a.name);
            WarmRow {
                name: a.name.clone(),
                plan: a.plan.clone(),
                on,
                standing: judged.filter(|_| on).map(|w| w.standing.clone()),
                warmed_at: judged.and_then(|w| w.warmed_at),
            }
        })
        .collect();
    snapshot
}

impl From<&UsageReport> for UsageView {
    fn from(report: &UsageReport) -> Self {
        match report {
            UsageReport::Ok(usage) => UsageView::Ok {
                balance: usage.balance.as_ref().map(|b| BalanceView {
                    amount: b.amount,
                    currency: b.currency.clone(),
                }),
                windows: usage
                    .windows
                    .iter()
                    .map(|w| WindowView {
                        label: w.label.clone(),
                        percent: w.percent,
                        resets_at: w.resets_at,
                        length_secs: w.length_secs,
                        quiet: w.quiet,
                        idle: w.idle,
                    })
                    .collect(),
            },
            UsageReport::Expired => UsageView::Expired,
            UsageReport::Unauthorized => UsageView::Unauthorized,
            UsageReport::RateLimited { .. } => UsageView::Failed {
                message: pitstop_core::usage::RATE_LIMITED.into(),
                rate_limited: true,
                offline: false,
                why: None,
            },
            UsageReport::Failed(message) => UsageView::Failed {
                message: message.clone(),
                rate_limited: message == pitstop_core::usage::RATE_LIMITED,
                offline: message.starts_with(pitstop_core::usage::NETWORK),
                why: failure_why(message),
            },
        }
    }
}

fn windows_of(account: &AccountView) -> Option<&[WindowView]> {
    match &account.usage {
        Some(UsageView::Ok { windows, .. }) => Some(windows),
        _ => None,
    }
}

/// `tools` as far as the app may act on them by itself (a switch, a notice,
/// an offer): numbers from too long ago count as none, though they are still
/// shown. A refused login is one however long ago it was found out.
pub fn trusted(tools: &[ToolView], now: i64) -> Vec<ToolView> {
    let mut tools = tools.to_vec();
    for account in tools.iter_mut().flat_map(|t| &mut t.accounts) {
        let most = if account.in_use {
            TRUST_IN_USE
        } else {
            TRUST_PARKED
        };
        if account
            .read_at
            .is_some_and(|at| now - at > most || is_ahead(at, now))
        {
            account.usage = None;
        }
    }
    tools
}

/// What the app goes by for what it does by itself at `now`: `snapshot`'s
/// tools as far as they are [`trusted`] by then, which may be long after it
/// was made if the computer slept; none while a pass is halfway through the
/// accounts, or before anything is known of them.
pub fn to_act_on(snapshot: &Snapshot, now: i64) -> Option<Vec<ToolView>> {
    let known = !snapshot.reading && !snapshot.is_unread();
    known.then(|| trusted(&snapshot.tools, now))
}

/// Whether time alone, with nothing read since, made what `snapshot` says out
/// of date by `now`: numbers grew old, or too old to act on or to show, or a
/// limit reset.
pub fn is_outdated(snapshot: &Snapshot, now: i64) -> bool {
    let grew_older_than =
        |most: i64, read_at: i64| snapshot.now - read_at <= most && now - read_at > most;
    snapshot
        .tools
        .iter()
        .flat_map(|t| &t.accounts)
        .any(|account| {
            let aged = account.read_at.is_some_and(|read_at| {
                [OLD_AFTER, TRUST_IN_USE, TRUST_PARKED, KEEP_FOR]
                    .into_iter()
                    .any(|most| grew_older_than(most, read_at))
            });
            let reset = windows_of(account)
                .into_iter()
                .flatten()
                .filter_map(|w| w.resets_at)
                .any(|at| snapshot.now < at && at <= now);
            aged || reset
        })
}

/// For each tool whose account in use has used up a limit: the other account
/// with the most of that limit left, among those whose usage is known and
/// that have no limit used up. Accounts of one tool may name their limits
/// differently (a Cursor plan renewing weekly or monthly), so one without
/// that limit isn't taken for one with all of it left. Claude Code's offer
/// follows the order chosen for its automatic switch.
pub fn suggestions(tools: &[ToolView], order: crate::duty::UseFirst, now: i64) -> Vec<Suggestion> {
    tools
        .iter()
        .filter_map(|tool| {
            if tool.id == ProviderId::ClaudeCode.as_str() {
                let plan = crate::duty::switch_target(tool, 100, order, now)?;
                return Some(Suggestion {
                    provider: tool.id,
                    from: plan.from,
                    to: plan.to,
                    window: plan.limit,
                });
            }
            let active = tool.accounts.iter().find(|a| a.in_use)?;
            let full = windows_of(active)?.iter().find(|w| w.percent >= 100.0)?;
            let (to, _) = tool
                .accounts
                .iter()
                .filter(|a| !a.in_use)
                .filter_map(|a| {
                    let windows = windows_of(a)?;
                    if windows.iter().any(|w| w.percent >= 100.0) {
                        return None;
                    }
                    let used = windows
                        .iter()
                        .find(|w| w.label == full.label)
                        .map_or(0.0, |w| w.percent);
                    Some((a, used))
                })
                .min_by(|x, y| x.1.total_cmp(&y.1))?;
            Some(Suggestion {
                provider: tool.id,
                from: active.name.clone(),
                to: to.name.clone(),
                window: full.label.clone(),
            })
        })
        .collect()
}

/// One line of the tray menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuLine {
    /// A tool's name over its accounts.
    Heading(String),
    /// An account, checked when in use. `id` says what choosing it does.
    Account {
        id: String,
        title: String,
        checked: bool,
    },
    /// Dimmed text under the line before it.
    Note(String),
    Action {
        id: String,
        title: String,
        enabled: bool,
    },
    Separator,
}

/// The tray menu: what needs attention, the accounts by tool, then the
/// commands. `clock` turns epoch seconds into the local `23:58`, with its day
/// when that isn't today.
pub fn menu(snapshot: &Snapshot, lang: Lang, clock: &dyn Fn(i64) -> String) -> Vec<MenuLine> {
    let mut lines = Vec::new();
    for suggestion in &snapshot.suggestions {
        lines.push(MenuLine::Action {
            id: format!("suggest|{}|{}", suggestion.provider, suggestion.to),
            title: lang.switch_to(&suggestion.to),
            enabled: true,
        });
        lines.push(MenuLine::Note(
            lang.ran_out(&suggestion.from, &lang.window(&suggestion.window)),
        ));
    }
    if !snapshot.suggestions.is_empty() {
        lines.push(MenuLine::Separator);
    }

    let shown: Vec<&ToolView> = snapshot
        .tools
        .iter()
        .filter(|t| !t.accounts.is_empty() || matches!(t.live, LiveView::Unmanaged { .. }))
        .collect();
    if shown.is_empty() {
        lines.push(MenuLine::Note(lang.no_accounts().into()));
    }
    let headings = shown.len() > 1;
    for (i, tool) in shown.iter().enumerate() {
        if i > 0 {
            lines.push(MenuLine::Separator);
        }
        if headings {
            lines.push(MenuLine::Heading(tool.name.into()));
        }
        for account in &tool.accounts {
            let title = match &account.plan {
                Some(plan) => format!("{} · {plan}", account.name),
                None => account.name.clone(),
            };
            lines.push(MenuLine::Account {
                id: format!("use|{}|{}", tool.id, account.name),
                title,
                checked: account.in_use,
            });
            if let Some(line) = account_line(tool.id, account, lang, snapshot.now) {
                let old = account.read_at.filter(|_| account.is_old(snapshot.now));
                lines.push(MenuLine::Note(match old {
                    Some(read_at) => lang.as_of(&line, &clock(read_at)),
                    None => line,
                }));
            }
        }
        if let LiveView::Unmanaged {
            label, recorded, ..
        } = &tool.live
        {
            // A login whose record names someone else can't be named: the
            // window says how to mend it.
            let id = match recorded {
                Some(_) => "open".into(),
                None => format!("name|{}", tool.id),
            };
            lines.push(MenuLine::Account {
                id,
                title: label.clone().unwrap_or_else(|| lang.unknown_login().into()),
                checked: true,
            });
            lines.push(MenuLine::Note(match recorded {
                Some(_) => lang.sign_in_again_in_tool().into(),
                None => lang.not_named_yet().into(),
            }));
        }
    }

    lines.push(MenuLine::Separator);
    lines.push(MenuLine::Action {
        id: "add".into(),
        title: lang.add_account().into(),
        enabled: true,
    });
    // The site window of the account each tool is using: Claude Code's on
    // claude.ai, Codex's on chatgpt.com.
    for (provider, site) in [
        (ProviderId::ClaudeCode, "claude.ai"),
        (ProviderId::Codex, "chatgpt.com"),
    ] {
        let in_use = snapshot
            .tools
            .iter()
            .filter(|t| t.id == provider.as_str())
            .flat_map(|t| &t.accounts)
            .find(|a| a.in_use);
        if let Some(account) = in_use {
            lines.push(MenuLine::Action {
                id: format!("web|{}|{}", provider.as_str(), account.name),
                title: lang.open_site_as(site, &account.name),
                enabled: true,
            });
        }
    }
    lines.push(MenuLine::Action {
        id: "refresh".into(),
        title: lang.refresh().into(),
        enabled: !snapshot.reading,
    });
    lines.push(MenuLine::Note(if snapshot.reading {
        lang.reading().into()
    } else {
        match snapshot.updated_at {
            Some(at) => lang.updated_at(&clock(at)),
            None => lang.not_read_yet().into(),
        }
    }));
    lines.push(MenuLine::Separator);
    lines.push(MenuLine::Action {
        id: "open".into(),
        title: lang.open_pitstop().into(),
        enabled: true,
    });
    lines.push(MenuLine::Separator);
    lines.push(MenuLine::Action {
        id: "quit".into(),
        title: lang.quit().into(),
        enabled: true,
    });
    lines
}

/// The line under an account of `tool`'s: its limits (a limit for one
/// model is left out), or why there are none to show.
fn account_line(tool: &str, account: &AccountView, lang: Lang, now: i64) -> Option<String> {
    match account.usage.as_ref()? {
        UsageView::Ok { windows, balance } => {
            let parts: Vec<String> = windows
                .iter()
                .filter(|w| !crate::tray_look::per_model(tool, &w.label))
                .map(|w| {
                    if w.label == pitstop_core::usage::BALANCE {
                        // Money left, not a share: the amount while there is some.
                        return match balance {
                            Some(b) if w.percent < 100.0 => {
                                lang.balance_left(b.amount, &b.currency)
                            }
                            _ => lang.balance_used_up().to_owned(),
                        };
                    }
                    let name = lang.window(&w.label);
                    if w.percent >= 100.0 {
                        let after = w
                            .resets_at
                            .filter(|at| *at > now)
                            .map(|at| i18n::duration(at - now));
                        lang.window_used_up(&name, after.as_deref())
                    } else {
                        lang.window_used(&name, w.percent)
                    }
                })
                .collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        UsageView::Expired => Some(lang.token_expired().into()),
        UsageView::Unauthorized => Some(lang.needs_sign_in().into()),
        UsageView::Failed { .. } => Some(lang.usage_unavailable().into()),
    }
}

/// What the menu bar shows beside the icon (macOS) and the tooltip says
/// (Windows): the account in use and its fullest limit, `work 42%`, or
/// `work ~42%` where that is old. A limit for one model counts only when
/// there is no other.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn tray_title(snapshot: &Snapshot) -> Option<String> {
    let (tool, account) = snapshot
        .tools
        .iter()
        .find_map(|t| Some((t.id, t.accounts.iter().find(|a| a.in_use)?)))?;
    // The tray icon's bar follows the same limit.
    let about = if account.is_old(snapshot.now) {
        "~"
    } else {
        ""
    };
    Some(match crate::tray_look::fullest(tool, account) {
        Some(percent) => format!("{} {about}{percent:.0}%", account.name),
        None => account.name.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pacing::Ask;
    use crate::tracker::Answer;
    use pitstop_core::engine::AccountUsage;
    use pitstop_core::provider::claude_code::ClaudeCode;
    use pitstop_core::testing::FakeHost;
    use pitstop_core::usage::{Usage, Window};

    #[test]
    fn the_window_hears_signed_in_to_nobody_as_logged_out() {
        // app.js's `offeredToAdd` keys DeepSeek's tile on these: no key in
        // OpenCode is "loggedOut", a key nobody named is "unmanaged".
        assert_eq!(
            serde_json::to_value(LiveView::LoggedOut).unwrap(),
            serde_json::json!({ "state": "loggedOut" })
        );
        let unnamed = LiveView::Unmanaged {
            label: Some("…abcd".into()),
            plan: None,
            recorded: None,
        };
        assert_eq!(serde_json::to_value(unnamed).unwrap()["state"], "unmanaged");
        let named = LiveView::Account { name: "ben".into() };
        assert_eq!(serde_json::to_value(named).unwrap()["state"], "account");
    }

    #[test]
    fn a_read_turned_away_for_coming_too_often_says_so_to_the_window() {
        let view = |message: &str| {
            serde_json::to_value(UsageView::from(&UsageReport::Failed(message.into()))).unwrap()
        };
        let turned_away = view(pitstop_core::usage::RATE_LIMITED);
        assert_eq!(turned_away["status"], "failed");
        assert_eq!(turned_away["rateLimited"], true);
        assert_eq!(turned_away["offline"], false);
        let told_how_long = UsageReport::RateLimited {
            retry_after: Some(120),
        };
        assert_eq!(
            serde_json::to_value(UsageView::from(&told_how_long)).unwrap(),
            turned_away
        );
        let unanswered = view("network: timeout: global");
        assert_eq!(unanswered["rateLimited"], false);
        assert_eq!(unanswered["offline"], true);
    }

    const TOKEN_A: &str = "SECRET-TOKEN-AAA";
    const TOKEN_B: &str = "SECRET-TOKEN-BBB";

    fn sign_in_as(host: &FakeHost, token: &str, email: &str) {
        host.put_file(
            ClaudeCode::credentials_path(host),
            format!(
                r#"{{"claudeAiOauth":{{"accessToken":"{token}","refreshToken":"R-{token}","subscriptionType":"max","rateLimitTier":"default_claude_max_20x"}}}}"#
            ),
        );
        host.put_file(
            ClaudeCode::config_path(host),
            format!(
                r#"{{"oauthAccount":{{"emailAddress":"{email}","accountUuid":"uuid-{email}","organizationUuid":"org"}}}}"#
            ),
        );
    }

    /// `work` (a@x.com) and `personal` (b@x.com) enrolled, `work` in use.
    fn work_and_personal() -> Engine<FakeHost> {
        let engine = Engine::new(FakeHost::new());
        sign_in_as(engine.host(), TOKEN_A, "a@x.com");
        engine.enroll(ProviderId::ClaudeCode, "work").unwrap();
        sign_in_as(engine.host(), TOKEN_B, "b@x.com");
        engine.enroll(ProviderId::ClaudeCode, "personal").unwrap();
        engine.switch("work", None).unwrap();
        engine
    }

    const NOW: i64 = 1_800_000_000;

    fn window(label: &str, percent: f64) -> Window {
        Window {
            label: label.into(),
            percent,
            resets_at: Some(NOW + 2 * 3_600 + 9 * 60),
            length_secs: Some(18_000),
            quiet: false,
            idle: false,
        }
    }

    fn usage_of(name: &str, report: UsageReport) -> AccountUsage {
        AccountUsage {
            provider: ProviderId::ClaudeCode,
            name: name.into(),
            report,
        }
    }

    fn ok(windows: Vec<Window>) -> UsageReport {
        UsageReport::Ok(Usage {
            windows,
            ..Usage::default()
        })
    }

    /// The accounts with `usage` read just now.
    fn snapshot_of(engine: &Engine<FakeHost>, usage: &[AccountUsage]) -> Snapshot {
        snapshot_at(engine, &Tracker::having_read(usage, NOW), NOW)
    }

    fn snapshot_at(engine: &Engine<FakeHost>, tracker: &Tracker, now: i64) -> Snapshot {
        let settings = Settings::default();
        build(
            engine,
            &Input {
                revision: 1,
                now,
                tracker,
                installed: &[],
                settings: &settings,
                language: Lang::En,
                autostart: false,
                warm: &[],
            },
        )
    }

    fn claude(snapshot: &Snapshot) -> &ToolView {
        snapshot
            .tools
            .iter()
            .find(|t| t.id == "claude-code")
            .unwrap()
    }

    fn in_use(snapshot: &Snapshot) -> Vec<&str> {
        claude(snapshot)
            .accounts
            .iter()
            .filter(|a| a.in_use)
            .map(|a| a.name.as_str())
            .collect()
    }

    #[test]
    fn the_account_in_use_is_the_one_the_tool_is_signed_in_to() {
        let engine = work_and_personal();
        assert_eq!(in_use(&snapshot_of(&engine, &[])), ["work"]);
        // personal signs in with the tool itself; the record still says work
        sign_in_as(engine.host(), "SECRET-TOKEN-B2", "b@x.com");
        let snapshot = snapshot_of(&engine, &[]);
        assert_eq!(in_use(&snapshot), ["personal"]);
        assert_eq!(
            claude(&snapshot).live,
            LiveView::Account {
                name: "personal".into()
            }
        );
    }

    #[test]
    fn a_login_nobody_enrolled_is_shown_as_unmanaged_and_in_use_by_no_account() {
        let engine = work_and_personal();
        sign_in_as(engine.host(), "SECRET-TOKEN-CCC", "c@x.com");
        let snapshot = snapshot_of(&engine, &[]);
        assert!(in_use(&snapshot).is_empty());
        assert_eq!(
            claude(&snapshot).live,
            LiveView::Unmanaged {
                label: Some("c@x.com".into()),
                plan: Some("Max 20x".into()),
                recorded: None,
            }
        );
    }

    #[test]
    fn a_read_that_names_the_plan_shows_it_over_the_recorded_one() {
        let engine = work_and_personal();
        let read = UsageReport::Ok(Usage {
            windows: vec![window("5h", 42.0)],
            plan: Some("Max 5x".into()),
            ..Usage::default()
        });
        let snapshot = snapshot_of(&engine, &[usage_of("work", read)]);
        let accounts = &claude(&snapshot).accounts;
        assert_eq!(accounts[0].plan.as_deref(), Some("Max 5x"));
        // a read that doesn't name it leaves the recorded plan
        let snapshot = snapshot_of(&engine, &[usage_of("work", ok(vec![]))]);
        assert_eq!(
            claude(&snapshot).accounts[0].plan.as_deref(),
            Some("Max 20x")
        );
    }

    #[test]
    fn accounts_carry_their_email_plan_and_usage() {
        let engine = work_and_personal();
        let usage = [usage_of("work", ok(vec![window("5h", 42.0)]))];
        let snapshot = snapshot_of(&engine, &usage);
        let work = &claude(&snapshot).accounts[0];
        assert_eq!(work.name, "work");
        assert_eq!(work.label.as_deref(), Some("a@x.com"));
        assert_eq!(work.plan.as_deref(), Some("Max 20x"));
        assert_eq!(
            work.usage,
            Some(UsageView::Ok {
                balance: None,
                windows: vec![WindowView {
                    label: "5h".into(),
                    percent: 42.0,
                    resets_at: Some(NOW + 2 * 3_600 + 9 * 60),
                    length_secs: Some(18_000),
                    quiet: false,
                    idle: false,
                }]
            })
        );
    }

    #[test]
    fn no_token_reaches_the_window() {
        let engine = work_and_personal();
        let usage = [usage_of("work", ok(vec![window("5h", 42.0)]))];
        let json = serde_json::to_string(&snapshot_of(&engine, &usage)).unwrap();
        for secret in [TOKEN_A, TOKEN_B, "R-SECRET"] {
            assert!(!json.contains(secret), "{secret} leaked into {json}");
        }
        assert!(
            json.contains("a@x.com"),
            "the snapshot is not empty: {json}"
        );
    }

    #[test]
    fn running_out_suggests_the_account_with_the_most_room() {
        let engine = work_and_personal();
        sign_in_as(engine.host(), "SECRET-TOKEN-DDD", "d@x.com");
        engine.enroll(ProviderId::ClaudeCode, "spare").unwrap();
        engine.switch("work", None).unwrap();
        let usage = [
            usage_of("work", ok(vec![window("5h", 100.0)])),
            usage_of("personal", ok(vec![window("5h", 60.0)])),
            usage_of("spare", ok(vec![window("5h", 20.0)])),
        ];
        assert_eq!(
            snapshot_of(&engine, &usage).suggestions,
            [Suggestion {
                provider: "claude-code",
                from: "work".into(),
                to: "spare".into(),
                window: "5h".into(),
            }]
        );
    }

    #[test]
    fn an_account_used_up_under_another_limit_name_is_not_suggested() {
        let engine = work_and_personal();
        let week = Window {
            label: "week".into(),
            ..window("5h", 100.0)
        };
        let month = Window {
            label: "month".into(),
            ..window("5h", 100.0)
        };
        let usage = [
            usage_of("work", ok(vec![week])),
            usage_of("personal", ok(vec![month])),
        ];
        assert!(snapshot_of(&engine, &usage).suggestions.is_empty());
    }

    #[test]
    fn nothing_is_suggested_without_an_account_known_to_have_room() {
        let engine = work_and_personal();
        let usage = [
            usage_of("work", ok(vec![window("5h", 100.0)])),
            usage_of("personal", UsageReport::Expired),
        ];
        assert!(snapshot_of(&engine, &usage).suggestions.is_empty());
    }

    fn clock(_: i64) -> String {
        "23:58".into()
    }

    fn notes(lines: &[MenuLine]) -> Vec<&str> {
        lines
            .iter()
            .filter_map(|l| match l {
                MenuLine::Note(n) => Some(n.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_menu_lists_accounts_with_a_check_on_the_one_in_use_and_their_usage() {
        let engine = work_and_personal();
        let usage = [
            usage_of("work", ok(vec![window("5h", 42.0), window("week", 12.0)])),
            usage_of("personal", UsageReport::Unauthorized),
        ];
        let lines = menu(&snapshot_of(&engine, &usage), Lang::En, &clock);
        assert_eq!(
            lines[0],
            MenuLine::Account {
                id: "use|claude-code|work".into(),
                title: "work · Max 20x".into(),
                checked: true,
            }
        );
        assert_eq!(lines[1], MenuLine::Note("5-hour 42%, weekly 12%".into()));
        assert_eq!(
            lines[2],
            MenuLine::Account {
                id: "use|claude-code|personal".into(),
                title: "personal · Max 20x".into(),
                checked: false,
            }
        );
        assert_eq!(lines[3], MenuLine::Note("Needs signing in again".into()));
        assert!(lines.contains(&MenuLine::Action {
            id: "add".into(),
            title: "Add Account…".into(),
            enabled: true
        }));
        // The account in use has its site window a click away.
        assert!(lines.iter().any(|l| matches!(l,
            MenuLine::Action { id, title, .. }
                if id.starts_with("web|claude-code|") && title.starts_with("Open claude.ai as "))));
        assert!(notes(&lines).contains(&"Updated 23:58"));
    }

    /// The tray puts the author's links just above these two lines.
    #[test]
    fn the_menu_ends_with_a_separator_and_quit() {
        let engine = work_and_personal();
        let lines = menu(&snapshot_of(&engine, &[]), Lang::En, &clock);
        let n = lines.len();
        assert_eq!(lines[n - 2], MenuLine::Separator);
        assert!(
            matches!(&lines[n - 1], MenuLine::Action { id, .. } if id == "quit"),
            "{lines:?}"
        );
    }

    #[test]
    fn a_used_up_limit_says_when_it_resets() {
        let engine = work_and_personal();
        let usage = [usage_of("work", ok(vec![window("5h", 100.0)]))];
        let lines = menu(&snapshot_of(&engine, &usage), Lang::En, &clock);
        assert!(
            notes(&lines).contains(&"5-hour used up, resets in 2h 09m"),
            "{lines:?}"
        );
    }

    #[test]
    fn a_deepseek_key_shows_the_money_left_not_a_share() {
        let engine = Engine::new(FakeHost::new());
        engine.host().put_deepseek(r#"{"type":3,"key":"sk-a"}"#);
        engine.enroll(ProviderId::DeepSeek, "main").unwrap();
        engine.host().put_deepseek(r#"{"type":3,"key":"sk-b"}"#);
        engine.enroll(ProviderId::DeepSeek, "spare").unwrap();
        let read = |name: &str, amount: f64, percent: f64| AccountUsage {
            provider: ProviderId::DeepSeek,
            name: name.into(),
            report: UsageReport::Ok(Usage {
                windows: vec![window(pitstop_core::usage::BALANCE, percent)],
                balance: Some(pitstop_core::usage::Balance {
                    amount,
                    currency: "USD".into(),
                }),
                plan: None,
            }),
        };
        let usage = [read("main", 12.5, 0.0), read("spare", 0.0, 100.0)];
        let snapshot = snapshot_of(&engine, &usage);
        let lines = menu(&snapshot, Lang::En, &clock);
        let shown = notes(&lines);
        assert!(shown.contains(&"balance 12.50 USD"), "{lines:?}");
        assert!(shown.contains(&"balance used up"), "{lines:?}");
        let tool = snapshot.tools.iter().find(|t| t.id == "deepseek").unwrap();
        let Some(UsageView::Ok { balance, .. }) = &tool.accounts[0].usage else {
            panic!("read");
        };
        assert_eq!(balance.as_ref().map(|b| b.amount), Some(12.5));
        // The window gets the amount beside the limit, as JSON.
        let json = serde_json::to_value(&tool.accounts[0].usage).unwrap();
        assert_eq!(json["balance"]["currency"], "USD");
    }

    #[test]
    fn the_menu_offers_the_suggested_switch_first() {
        let engine = work_and_personal();
        let usage = [
            usage_of("work", ok(vec![window("5h", 100.0)])),
            usage_of("personal", ok(vec![window("5h", 10.0)])),
        ];
        let lines = menu(&snapshot_of(&engine, &usage), Lang::En, &clock);
        assert_eq!(
            lines[0],
            MenuLine::Action {
                id: "suggest|claude-code|personal".into(),
                title: "Switch to personal".into(),
                enabled: true
            }
        );
        assert_eq!(
            lines[1],
            MenuLine::Note("work has no 5-hour limit left".into())
        );
    }

    #[test]
    fn an_unmanaged_login_is_offered_for_naming() {
        let engine = work_and_personal();
        sign_in_as(engine.host(), "SECRET-TOKEN-CCC", "c@x.com");
        let lines = menu(&snapshot_of(&engine, &[]), Lang::En, &clock);
        let at = lines
            .iter()
            .position(|l| {
                *l == MenuLine::Account {
                    id: "name|claude-code".into(),
                    title: "c@x.com".into(),
                    checked: true,
                }
            })
            .expect("the unmanaged login is listed");
        assert_eq!(lines[at + 1], MenuLine::Note("Not named yet".into()));
    }

    /// Anthropic, saying every Claude Code token is c@x.com's.
    struct AllTokensAreCs;

    impl pitstop_core::usage::UsageApi for AllTokensAreCs {
        fn deepseek(&self, _: &str) -> Result<serde_json::Value, pitstop_core::usage::FetchError> {
            Err(pitstop_core::usage::FetchError::Unauthorized)
        }

        fn grok(&self, _: &str) -> Result<serde_json::Value, pitstop_core::usage::FetchError> {
            Err(pitstop_core::usage::FetchError::Unauthorized)
        }

        fn agy(&self, _: &[u8]) -> Result<serde_json::Value, pitstop_core::usage::FetchError> {
            Err(pitstop_core::usage::FetchError::Unauthorized)
        }

        fn claude_profile(
            &self,
            _: &str,
        ) -> Result<serde_json::Value, pitstop_core::usage::FetchError> {
            Ok(serde_json::json!({
                "account": {"uuid": "uuid-c@x.com", "email": "c@x.com"},
                "organization": {"uuid": "org"}
            }))
        }
        fn claude(&self, _: &str) -> Result<serde_json::Value, pitstop_core::usage::FetchError> {
            unreachable!()
        }
        fn codex(
            &self,
            _: &str,
            _: &str,
        ) -> Result<serde_json::Value, pitstop_core::usage::FetchError> {
            unreachable!()
        }
        fn cursor(&self, _: &str) -> Result<serde_json::Value, pitstop_core::usage::FetchError> {
            unreachable!()
        }
        fn renew_claude(
            &self,
            _: &pitstop_core::usage::ClaudeRenewal,
        ) -> Result<serde_json::Value, pitstop_core::usage::FetchError> {
            unreachable!()
        }
    }

    #[test]
    fn a_token_whose_record_names_someone_else_is_nobodys_in_use_and_asks_for_login() {
        let engine = work_and_personal();
        // a new token, with work's record left in place
        let creds = r#"{"claudeAiOauth":{"accessToken":"SECRET-TOKEN-CCC","subscriptionType":"team","rateLimitTier":"default_claude_max_5x"}}"#;
        engine
            .host()
            .put_file(ClaudeCode::credentials_path(engine.host()), creds);
        engine.check_live(&AllTokensAreCs);

        let snapshot = snapshot_of(&engine, &[]);
        assert_eq!(
            claude(&snapshot).live,
            LiveView::Unmanaged {
                label: Some("c@x.com".into()),
                plan: Some("Team 5x".into()),
                recorded: Some("a@x.com".into()),
            }
        );
        assert!(in_use(&snapshot).is_empty());
        let lines = menu(&snapshot, Lang::En, &clock);
        let at = lines
            .iter()
            .position(|l| {
                *l == MenuLine::Account {
                    id: "open".into(),
                    title: "c@x.com".into(),
                    checked: true,
                }
            })
            .expect("the login is listed, opening the window rather than naming");
        assert_eq!(
            lines[at + 1],
            MenuLine::Note("Its record names another account: run /login".into())
        );
    }

    #[test]
    fn tool_headings_appear_once_two_tools_have_accounts() {
        let engine = work_and_personal();
        let lines = menu(&snapshot_of(&engine, &[]), Lang::En, &clock);
        assert!(!lines.iter().any(|l| matches!(l, MenuLine::Heading(_))));

        use base64::Engine as _;
        let b64 = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
        let id_token = format!("h.{}.s", b64(r#"{"email":"cx@x.com","sub":"u"}"#));
        engine.host().put_file(
            engine.host().home().join(".codex").join("auth.json"),
            format!(r#"{{"tokens":{{"id_token":"{id_token}","access_token":"SECRET-CX"}}}}"#),
        );
        engine.enroll(ProviderId::Codex, "main").unwrap();
        let lines = menu(&snapshot_of(&engine, &[]), Lang::En, &clock);
        let headings: Vec<_> = lines
            .iter()
            .filter_map(|l| match l {
                MenuLine::Heading(h) => Some(h.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(headings, ["Claude Code", "Codex"]);
    }

    #[test]
    fn the_tray_title_is_the_account_in_use_and_its_fullest_limit() {
        let engine = work_and_personal();
        let usage = [usage_of(
            "work",
            ok(vec![window("5h", 42.4), window("week", 61.0)]),
        )];
        assert_eq!(
            tray_title(&snapshot_of(&engine, &usage)).as_deref(),
            Some("work 61%")
        );
        assert_eq!(
            tray_title(&snapshot_of(&engine, &[])).as_deref(),
            Some("work")
        );
    }

    #[test]
    fn a_limit_whose_reset_has_passed_reads_as_unused_until_it_is_read_again() {
        let engine = work_and_personal();
        engine.switch("work", None).unwrap();
        let reset = Window {
            resets_at: Some(NOW - 60),
            ..window("5h", 100.0)
        };
        let usage = [
            usage_of("work", ok(vec![reset])),
            usage_of("personal", ok(vec![window("5h", 20.0)])),
        ];
        let snapshot = snapshot_of(&engine, &usage);
        let work = claude(&snapshot)
            .accounts
            .iter()
            .find(|a| a.name == "work")
            .unwrap();
        match &work.usage {
            Some(UsageView::Ok { windows, .. }) => assert_eq!(windows[0].percent, 0.0),
            other => panic!("{other:?}"),
        }
        assert!(snapshot.suggestions.is_empty());
    }

    // ---- numbers from before the last read, and how far they go

    const MIN: i64 = 60;

    const TURNED_AWAY: UsageReport = UsageReport::RateLimited { retry_after: None };

    fn account<'a>(snapshot: &'a Snapshot, name: &str) -> &'a AccountView {
        claude(snapshot)
            .accounts
            .iter()
            .find(|a| a.name == name)
            .unwrap()
    }

    /// What `name`'s request of `at` came to.
    fn then(tracker: &mut Tracker, name: &str, report: UsageReport, at: i64) {
        let accounts = [Account {
            id: (ProviderId::ClaudeCode, name.into()),
            in_use: name == "work",
        }];
        tracker.ask(Ask::Hand, &accounts, at);
        tracker.plan(Ask::Hand, &accounts, at);
        tracker.take_in(vec![Answer {
            usage: usage_of(name, report),
            asked: true,
            at,
        }]);
        tracker.ended();
    }

    /// Work and personal read at [`NOW`], and work turned away since.
    fn work_turned_away() -> Tracker {
        let usage = [
            usage_of("work", ok(vec![window("5h", 42.0)])),
            usage_of("personal", ok(vec![window("5h", 10.0)])),
        ];
        let mut tracker = Tracker::having_read(&usage, NOW);
        then(
            &mut tracker,
            "personal",
            usage[1].report.clone(),
            NOW + 5 * MIN,
        );
        then(&mut tracker, "work", TURNED_AWAY, NOW + 6 * MIN);
        tracker
    }

    #[test]
    fn an_account_turned_away_shows_its_last_numbers_when_they_are_from_and_when_next() {
        let engine = work_and_personal();
        let snapshot = snapshot_at(&engine, &work_turned_away(), NOW + 7 * MIN);
        // The newest of all, however old one of them is.
        assert_eq!(snapshot.updated_at, Some(NOW + 5 * MIN));
        let json = serde_json::to_value(account(&snapshot, "work")).unwrap();
        assert_eq!(json["usage"]["status"], "ok");
        assert_eq!(json["usage"]["windows"][0]["percent"], 42.0);
        assert_eq!(json["readAt"], NOW);
        assert_eq!(json["nextReadAt"], NOW + 12 * MIN);
        assert_eq!(
            json["late"],
            serde_json::json!({
                "why": "rateLimited",
                "message": pitstop_core::usage::RATE_LIMITED,
            })
        );
        let json = serde_json::to_value(account(&snapshot, "personal")).unwrap();
        assert_eq!(json["readAt"], NOW + 5 * MIN);
        assert_eq!(json["late"], serde_json::Value::Null);
    }

    #[test]
    fn a_read_that_failed_says_how_and_one_with_no_numbers_says_it_instead_of_them() {
        let engine = work_and_personal();
        let json = |tracker: &Tracker| {
            let snapshot = snapshot_at(&engine, tracker, NOW + MIN);
            serde_json::to_value(account(&snapshot, "work")).unwrap()
        };
        for (failed, why) in [
            ("network: timeout: global", "offline"),
            ("Anthropic answered 500", "failed"),
        ] {
            let mut tracker =
                Tracker::having_read(&[usage_of("work", ok(vec![window("5h", 42.0)]))], NOW);
            then(
                &mut tracker,
                "work",
                UsageReport::Failed(failed.into()),
                NOW + MIN,
            );
            let late = json(&tracker)["late"].clone();
            assert_eq!(late, serde_json::json!({ "why": why, "message": failed }));
        }
        let unread = json(&Tracker::having_read(&[usage_of("work", TURNED_AWAY)], NOW));
        assert_eq!(unread["usage"]["status"], "failed");
        assert_eq!(unread["usage"]["rateLimited"], true);
        assert_eq!(unread["readAt"], serde_json::Value::Null);
        assert_eq!(unread["late"], serde_json::Value::Null);
        assert_eq!(unread["nextReadAt"], NOW + 6 * MIN);
    }

    #[test]
    fn nothing_is_known_before_an_answer_but_a_refused_login_is_something() {
        let engine = work_and_personal();
        assert!(snapshot_of(&engine, &[]).is_unread());
        assert!(!snapshot_of(&engine, &[usage_of("work", ok(vec![]))]).is_unread());
        // No numbers from anybody, and still something to act on.
        assert!(!snapshot_of(&engine, &[usage_of("work", UsageReport::Unauthorized)]).is_unread());
        // With no accounts there is nothing to wait for.
        assert!(!snapshot_of(&Engine::new(FakeHost::new()), &[]).is_unread());
        // Accounts that can't be read are not accounts that are gone.
        let broken = Engine::new(FakeHost::new());
        broken.host().put_file(
            pitstop_core::state::state_path(broken.host()),
            b"{not json".to_vec(),
        );
        assert!(snapshot_of(&broken, &[]).is_unread());
    }

    /// Work out of its five hours and personal with room, both read at
    /// [`NOW`].
    fn work_ran_out() -> Tracker {
        let long = |percent: f64| Window {
            resets_at: Some(NOW + 5 * 3_600),
            ..window("5h", percent)
        };
        Tracker::having_read(
            &[
                usage_of("work", ok(vec![long(100.0)])),
                usage_of("personal", ok(vec![long(10.0)])),
            ],
            NOW,
        )
    }

    #[test]
    fn the_app_acts_on_recent_numbers_only_and_still_shows_older_ones() {
        let engine = work_and_personal();
        let mut tracker = work_ran_out();
        let switch = |tracker: &Tracker, now: i64| {
            let snapshot = snapshot_at(&engine, tracker, now);
            // What is offered never disagrees with what would be done.
            let trusted = trusted(&snapshot.tools, now);
            let tool = trusted.iter().find(|t| t.id == "claude-code").unwrap();
            let to = crate::duty::switch_target(tool, 90, crate::duty::UseFirst::MostLeft, now)
                .map(|plan| plan.to);
            assert_eq!(snapshot.suggestions.first().map(|s| s.to.clone()), to);
            to
        };
        assert_eq!(
            switch(&tracker, NOW + 15 * MIN).as_deref(),
            Some("personal")
        );
        // Claude Code may have spent nothing, or a reset passed: who knows.
        assert_eq!(switch(&tracker, NOW + 15 * MIN + 1), None);

        // Nobody spends from a parked account: its numbers go further.
        then(
            &mut tracker,
            "work",
            ok(vec![Window {
                resets_at: Some(NOW + 5 * 3_600),
                ..window("5h", 100.0)
            }]),
            NOW + 40 * MIN,
        );
        assert_eq!(
            switch(&tracker, NOW + 45 * MIN).as_deref(),
            Some("personal")
        );
        assert_eq!(switch(&tracker, NOW + 45 * MIN + 1), None);

        // On screen they stay.
        let snapshot = snapshot_at(&engine, &tracker, NOW + 3 * 3_600);
        for name in ["work", "personal"] {
            assert!(matches!(
                account(&snapshot, name).usage,
                Some(UsageView::Ok { .. })
            ));
        }
    }

    #[test]
    fn the_app_acts_on_nothing_during_a_pass_nor_before_it_knows_anything() {
        let engine = work_and_personal();
        let mut tracker = work_ran_out();
        let numbers = |tools: &[ToolView], name: &str| {
            let of = tools.iter().flat_map(|t| &t.accounts);
            of.clone().any(|a| a.name == name && a.usage.is_some())
        };
        let snapshot = snapshot_at(&engine, &tracker, NOW + MIN);
        let tools = to_act_on(&snapshot, NOW + MIN).unwrap();
        assert!(numbers(&tools, "work") && numbers(&tools, "personal"));
        // Judged by the time it is now, not when the snapshot was made: the
        // computer may have slept since.
        let tools = to_act_on(&snapshot, NOW + 15 * MIN + 1).unwrap();
        assert!(!numbers(&tools, "work") && numbers(&tools, "personal"));

        // Halfway through a pass one account's numbers are new and another's
        // are about to be.
        assert!(tracker.ask(Ask::Hand, &snapshot.accounts(), NOW + MIN));
        let reading = snapshot_at(&engine, &tracker, NOW + MIN);
        assert_eq!(to_act_on(&reading, NOW + MIN), None);
        tracker.ended();
        let read = snapshot_at(&engine, &tracker, NOW + MIN);
        assert!(to_act_on(&read, NOW + MIN).is_some());

        assert_eq!(to_act_on(&snapshot_of(&engine, &[]), NOW), None);
    }

    #[test]
    fn numbers_dated_ahead_of_the_clock_are_not_acted_on() {
        // Read before the clock was set back: nobody knows how old they are.
        let engine = work_and_personal();
        let shown = snapshot_at(&engine, &work_ran_out(), NOW);
        let trusted_at = |now: i64| {
            let tools = trusted(&shown.tools, now);
            let tool = tools.into_iter().find(|t| t.id == "claude-code").unwrap();
            tool.accounts.iter().filter(|a| a.usage.is_some()).count()
        };
        assert_eq!(
            trusted_at(NOW - 60),
            2,
            "the clock may be put right a little"
        );
        assert_eq!(trusted_at(NOW - 61), 0);
    }

    #[test]
    fn a_login_refused_is_refused_however_long_ago_it_was_found_out() {
        let engine = work_and_personal();
        let refused = Tracker::having_read(&[usage_of("work", UsageReport::Unauthorized)], NOW);
        let later = NOW + 5 * 3_600;
        let shown = snapshot_at(&engine, &refused, later);
        let tools = trusted(&shown.tools, later);
        let nothing_sent = std::collections::HashSet::new();
        let (due, mended) = crate::duty::sign_in_notices(&tools, &nothing_sent);
        assert_eq!(due, [("claude-code", "work".to_owned())]);
        assert!(mended.is_empty());

        // And an account's numbers growing old mend no notice and post none.
        let old = Tracker::having_read(&[usage_of("work", ok(vec![window("5h", 1.0)]))], NOW);
        let tools = trusted(&snapshot_at(&engine, &old, later).tools, later);
        let sent = [crate::duty::sign_in_key("claude-code", "work")].into();
        let (due, mended) = crate::duty::sign_in_notices(&tools, &sent);
        assert!(due.is_empty() && mended.is_empty(), "{due:?} {mended:?}");
    }

    #[test]
    fn a_warm_up_goes_by_the_numbers_shown_however_old() {
        use crate::duty::{warm_standing, WarmStanding, Warmed};
        let engine = work_and_personal();
        let mut tracker = work_ran_out();
        then(&mut tracker, "personal", TURNED_AWAY, NOW + 3_600);
        let standing = |now: i64| {
            let snapshot = snapshot_at(&engine, &tracker, now);
            let personal = account(&snapshot, "personal");
            assert!(personal.late.is_some());
            warm_standing(personal, &Warmed::default(), false, true, now)
        };
        assert_eq!(
            standing(NOW + 4 * 3_600),
            WarmStanding::Running {
                until: NOW + 5 * 3_600
            }
        );
        assert_eq!(standing(NOW + 5 * 3_600 + 1), WarmStanding::Due);
    }

    #[test]
    fn time_alone_puts_a_snapshot_out_of_date_only_as_something_it_says_changes() {
        let engine = work_and_personal();
        let made = |ago: i64| snapshot_at(&engine, &work_ran_out(), NOW + ago);
        let outdated = |ago: i64, later: i64| is_outdated(&made(ago), NOW + later);
        assert!(!outdated(0, 15 * MIN));
        assert!(
            outdated(0, 15 * MIN + 1),
            "old, and work's no longer trusted"
        );
        assert!(!outdated(16 * MIN, 45 * MIN), "once, not on every tick");
        assert!(
            outdated(16 * MIN, 45 * MIN + 1),
            "personal's no longer trusted"
        );
        assert!(outdated(3_600, 5 * 3_600), "a limit reset");
        assert!(!outdated(5 * 3_600, 24 * 3_600));
        assert!(
            outdated(5 * 3_600, 24 * 3_600 + 1),
            "too old to stand over a failure"
        );
        assert!(!is_outdated(&snapshot_of(&engine, &[]), NOW + 24 * 3_600));
    }

    #[test]
    fn the_tray_says_when_old_numbers_are_from() {
        let engine = work_and_personal();
        let tracker = Tracker::having_read(
            &[
                usage_of("work", ok(vec![window("5h", 42.0), window("week", 12.0)])),
                usage_of("personal", UsageReport::Unauthorized),
            ],
            NOW,
        );
        let at = |later: i64| snapshot_at(&engine, &tracker, NOW + later);
        let line = |later: i64, lang| notes(&menu(&at(later), lang, &clock))[0].to_owned();
        assert_eq!(line(15 * MIN, Lang::En), "5-hour 42%, weekly 12%");
        assert_eq!(
            line(15 * MIN + 1, Lang::En),
            "5-hour 42%, weekly 12%, as of 23:58"
        );
        assert_eq!(
            line(15 * MIN + 1, Lang::Vi),
            "5 giờ 42%, tuần 12%, lúc 23:58"
        );
        assert_eq!(tray_title(&at(15 * MIN)).as_deref(), Some("work 42%"));
        assert_eq!(tray_title(&at(15 * MIN + 1)).as_deref(), Some("work ~42%"));
        // What has no time has none to say.
        let refused = menu(&at(3_600), Lang::En, &clock);
        assert!(notes(&refused).contains(&"Needs signing in again"));
    }

    #[test]
    fn a_restart_in_the_middle_of_being_turned_away_goes_on_where_it_left_off() {
        use pitstop_core::usage_cache;
        let engine = work_and_personal();
        let before = snapshot_at(&engine, &work_turned_away(), NOW + 7 * MIN);
        // The app stops, and starts again a minute later.
        let kept = crate::cli::cache_of(&before, &work_turned_away());
        usage_cache::save(engine.host(), &kept).unwrap();
        let now = NOW + 8 * MIN;
        let known = before
            .accounts()
            .into_iter()
            .map(|a| a.id)
            .collect::<Vec<_>>();
        let cache = usage_cache::load(engine.host()).unwrap();
        let mut tracker = Tracker::seeded(&cache, &known, now);

        // Numbers at once, with their own times and what stands in the way.
        let after = snapshot_at(&engine, &tracker, now);
        for name in ["work", "personal"] {
            let (was, is) = (account(&before, name), account(&after, name));
            assert_eq!((&is.usage, is.read_at), (&was.usage, was.read_at));
            assert_eq!(is.late, was.late);
            assert_eq!(is.next_read_at, was.next_read_at, "{name}");
        }
        // Kept again as it is, a restart in the restart changes nothing.
        assert_eq!(crate::cli::cache_of(&after, &tracker), kept);

        // And nobody is asked about for the app having started.
        let accounts = after.accounts();
        assert!(!tracker.ask(Ask::Tick, &accounts, now));
        assert!(!tracker.ask(Ask::Look, &accounts, now));
        assert!(!tracker.ask(Ask::Tick, &accounts, NOW + 12 * MIN - 1));
        // Refresh asks two minutes after it was turned away, as ever.
        assert!(tracker.ask(Ask::Hand, &accounts, now));
        for (at, wanted) in [(now - 1, false), (now, true)] {
            let plan = tracker.plan(Ask::Hand, &accounts, at);
            assert_eq!(plan.wants(ProviderId::ClaudeCode, "work"), wanted);
        }
    }

    /// T3 Code's agy signed in to `email`, with a made-up token.
    fn agy_signed_in_as(host: &FakeHost, email: &str) {
        use pitstop_core::provider::antigravity_cli;
        host.put_dir(antigravity_cli::profile_dir(host));
        host.put_file(
            antigravity_cli::token_path(host),
            format!(
                r#"{{"token":{{"access_token":"MADE-UP-A-{email}","token_type":"Bearer","refresh_token":"MADE-UP-R-{email}","expiry":"2026-12-07T15:09:23+07:00","expires_in":3599}},"auth_method":"consumer","id_token_email":"{email}"}}"#
            ),
        );
    }

    /// What agy answers for `usage --json`, made up: Gemini's week at
    /// `week`% and its five hours at `five`%, Claude and GPT untouched.
    fn agy_reading(name: &str, week: f64, five: f64) -> AccountUsage {
        let left = |used: f64| (100.0 - used) / 100.0;
        let answer = serde_json::json!({"status": "SUCCESS", "command": {"data": {"groups": [
            {"name": "Gemini Models", "buckets": [
                {"window": "weekly", "remaining_fraction": left(week), "reset_time": "2099-01-01T00:00:00Z"},
                {"window": "5h", "remaining_fraction": left(five), "reset_time": "2099-01-01T00:00:00Z"}]},
            {"name": "Claude and GPT models", "buckets": [
                {"window": "weekly", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"},
                {"window": "5h", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"}]}]}}});
        AccountUsage {
            provider: ProviderId::AntigravityCli,
            name: name.into(),
            report: UsageReport::Ok(pitstop_core::usage::parse_agy(&answer).unwrap()),
        }
    }

    #[test]
    fn a_failed_agy_read_says_why_in_the_windows_words() {
        use pitstop_core::agy_usage;
        let why = |message: &str| match UsageView::from(&UsageReport::Failed(message.into())) {
            UsageView::Failed { why, .. } => why,
            other => panic!("{other:?}"),
        };
        assert_eq!(why(agy_usage::NOT_FOUND), Some("agyNotFound"));
        assert_eq!(why(agy_usage::TOO_OLD), Some("agyTooOld"));
        assert_eq!(why(agy_usage::TOOK_TOO_LONG), Some("agyTooSlow"));
        assert_eq!(why(agy_usage::UNKNOWN_LOGIN), Some("agyUnknownLogin"));
        assert_eq!(why("agy stopped with exit code 3"), None);
        let json = |message: &str| {
            serde_json::to_value(UsageView::from(&UsageReport::Failed(message.into()))).unwrap()
        };
        assert_eq!(json(agy_usage::TOO_OLD)["why"], "agyTooOld");
        // other reads keep the shape they had
        assert!(json("Anthropic answered 500").get("why").is_none());
    }

    #[test]
    fn antigravity_in_t3_code_shows_its_four_limits_everywhere() {
        let engine = Engine::new(FakeHost::new());
        agy_signed_in_as(engine.host(), "first@example.com");
        engine.enroll(ProviderId::AntigravityCli, "first").unwrap();
        agy_signed_in_as(engine.host(), "second@example.com");
        engine.enroll(ProviderId::AntigravityCli, "second").unwrap();
        let usage = [
            agy_reading("first", 16.0, 0.0),
            agy_reading("second", 92.0, 10.0),
        ];
        let snapshot = snapshot_of(&engine, &usage);
        let tool = snapshot
            .tools
            .iter()
            .find(|t| t.id == "antigravity-cli")
            .unwrap();
        assert_eq!(tool.name, "Antigravity");
        let second = tool.accounts.iter().find(|a| a.in_use).unwrap();
        assert_eq!(second.name, "second");
        let Some(UsageView::Ok { windows, .. }) = &second.usage else {
            panic!("a reading for the account in use");
        };
        let labels: Vec<_> = windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "week Gemini",
                "5h Gemini",
                "week Claude & GPT",
                "5h Claude & GPT"
            ]
        );
        assert!(snapshot.suggestions.is_empty());

        // the tray: every limit under each account, a pool's week included
        let lines = menu(&snapshot, Lang::En, &clock);
        assert!(lines.contains(&MenuLine::Account {
            id: "use|antigravity-cli|second".into(),
            title: "second".into(),
            checked: true,
        }));
        assert_eq!(
            notes(&lines),
            [
                "weekly Gemini 16%, 5-hour Gemini 0%, weekly Claude & GPT 0%, 5-hour Claude & GPT 0%",
                "weekly Gemini 92%, 5-hour Gemini 10%, weekly Claude & GPT 0%, 5-hour Claude & GPT 0%",
                "Updated 23:58",
            ],
            "{lines:?}"
        );
        // the icon's bar and the tooltip follow Gemini's week, the fullest
        let look = crate::tray_look::look(&snapshot);
        assert_eq!(look.level, crate::tray_look::Level::Sliver);
        assert!(!look.attention);
        assert_eq!(tray_title(&snapshot).as_deref(), Some("second 92%"));
        assert!(crate::tray_look::tooltip(&snapshot, Lang::En).contains("weekly Gemini 92% used"));

        // run out of Gemini's week, and the other account is offered
        let usage = [
            agy_reading("first", 16.0, 0.0),
            agy_reading("second", 100.0, 10.0),
        ];
        let snapshot = snapshot_of(&engine, &usage);
        assert_eq!(snapshot.suggestions.len(), 1);
        let offer = &snapshot.suggestions[0];
        assert_eq!(
            (
                offer.provider,
                offer.from.as_str(),
                offer.to.as_str(),
                offer.window.as_str()
            ),
            ("antigravity-cli", "second", "first", "week Gemini")
        );
    }
}
