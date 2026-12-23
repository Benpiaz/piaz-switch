use std::fmt::Display;
use std::path::PathBuf;

use anyhow::Result;
use chrono::{DateTime, TimeZone};
use clap::{Parser, Subcommand};
use pitstop_core::activity::{self, verb, By, Entry};
use pitstop_core::doctor::{self, Level};
use pitstop_core::engine::{AccountUsage, RemoveOutcome, SwitchOutcome};
use pitstop_core::live::Live;
use pitstop_core::usage::{Http, Usage, UsageReport, Window, BALANCE, NETWORK};
use pitstop_core::usage_cache::{self, status, AccountCache, Cache};
use pitstop_core::{signin, Engine, Host, ProviderId, RealHost, State};

/// Park and switch Claude Code, Codex, Cursor, Antigravity IDE and Antigravity accounts without signing out.
#[derive(Parser)]
#[command(name = "piaz-switch", version, about)]
struct Cli {
    /// Treat this directory as the home directory (sandbox/testing).
    #[arg(long, global = true)]
    home: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Park the account the tool is signed in to, under a name; with
    /// --sign-in, sign in to another account instead, leaving that one alone.
    Enroll {
        /// Account name (letters, digits, - and _)
        name: String,
        /// claude-code, codex, cursor, antigravity (Antigravity IDE),
        /// antigravity-cli (Antigravity in T3 Code; also `agy`), deepseek or grok
        #[arg(short, long)]
        provider: String,
        /// Sign in to a new account through the tool's own sign-in, in a
        /// private directory, without touching the login in use.
        #[arg(long)]
        sign_in: bool,
    },
    /// Show enrolled accounts, which one is active, and their usage.
    List {
        /// Skip asking the services for usage.
        #[arg(long)]
        offline: bool,
    },
    /// Switch the tool to a parked account.
    Use {
        name: String,
        /// Disambiguate when the same name exists for several providers
        /// (claude-code, codex, cursor, antigravity, antigravity-cli, deepseek
        /// or grok).
        #[arg(short, long)]
        provider: Option<String>,
    },
    /// Give an account a new name, keeping its parked login.
    Rename {
        name: String,
        new_name: String,
        #[arg(short, long)]
        provider: Option<String>,
    },
    /// Forget an account and delete its parked credential.
    Remove {
        name: String,
        #[arg(short, long)]
        provider: Option<String>,
    },
    /// Show the last changes made to the accounts, from the app and here.
    Log {
        /// How many changes to show, newest first.
        #[arg(short = 'n', long, default_value_t = 30)]
        count: usize,
    },
    /// Check what Piaz Switch relies on: its folder, the vault key, each
    /// tool's program, the login in use and every parked login.
    Doctor,
    /// Print every Claude Code account's 5-hour and weekly use on one line,
    /// for Claude Code's `statusLine`. Reads only what the app last read.
    Statusline,
    /// Renew the parked Claude Code logins that are due, unless the app is
    /// open (it renews them itself).
    Renew,
    /// Have the system run `renew` once a day: install, uninstall or status.
    Schedule {
        #[arg(value_enum)]
        action: ScheduleAction,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ScheduleAction {
    Install,
    Uninstall,
    Status,
}

fn parse_provider(s: Option<&str>) -> Result<Option<ProviderId>> {
    Ok(match s {
        None => None,
        Some(s) => Some(ProviderId::parse(s)?),
    })
}

/// What to do during `enroll --sign-in`: agy prints Google's address and
/// reads the code Google shows; the others open the browser themselves.
fn sign_in_how(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::AntigravityCli => {
            "Open the Google address agy prints, sign in as the account to add, then paste the code Google shows here and press Enter. A code it doesn't accept ends the sign-in; run this again."
        }
        _ => "Sign in as the account to add in the browser that opens.",
    }
}

/// What `list` says of one account's usage: `read`, as it was just answered,
/// or, where the read was turned away or failed, the numbers the app last had
/// of it, with when they are from and why there are no newer ones. `kept` is
/// the account as the app keeps it, and `newest` when the newest of all it
/// keeps was read, for an account with no time of its own.
fn usage_line<Tz: TimeZone>(
    read: &UsageReport,
    kept: Option<&AccountCache>,
    newest: Option<i64>,
    now: &DateTime<Tz>,
) -> String
where
    Tz::Offset: Display,
{
    let just_read = read.summary(now.timestamp());
    let why = match read {
        UsageReport::RateLimited { .. } => "usage reads are turned away for now".to_owned(),
        UsageReport::Failed(why) if why.starts_with(NETWORK) => {
            "the service can't be reached for now".to_owned()
        }
        UsageReport::Failed(why) => format!("can't be read for now ({why})"),
        // A reading, or news of the login: nothing older stands in for it.
        UsageReport::Ok(_) | UsageReport::Expired | UsageReport::Unauthorized => return just_read,
    };
    let last = kept.and_then(|account| {
        let numbers = numbers_kept(account, now.timestamp())?;
        let read_at = time_of(account.read_at.or(newest)?, now)?;
        Some(format!("{numbers} — as of {read_at}, {why}"))
    });
    last.unwrap_or(just_read)
}

/// The limits the app keeps for `account`, as they stand at `now`; none when
/// its last read left none to show.
fn numbers_kept(account: &AccountCache, now: i64) -> Option<String> {
    if account.status != status::OK {
        return None;
    }
    let windows: Vec<Window> = account
        .windows
        .iter()
        // Kept without its amount, a balance would read as used up.
        .filter(|w| w.label != BALANCE)
        .map(|w| Window {
            label: w.label.clone(),
            percent: w.used_at(now),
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
    (!usage.windows.is_empty()).then(|| usage.summary(now))
}

/// The time `at` (epoch seconds) reads on the clock `now` was taken from,
/// with its date unless that is today's.
fn time_of<Tz: TimeZone>(at: i64, now: &DateTime<Tz>) -> Option<String>
where
    Tz::Offset: Display,
{
    let at = DateTime::from_timestamp(at, 0)?.with_timezone(&now.timezone());
    let today = at.date_naive() == now.date_naive();
    let shape = if today { "%H:%M" } else { "%Y-%m-%d %H:%M" };
    Some(at.format(shape).to_string())
}

/// `live` is whose login each tool holds, where that could be read, and
/// `kept` the usage the app last showed, for the accounts `usage` failed for.
fn print_list(
    state: &State,
    usage: &[AccountUsage],
    live: &[(ProviderId, Live)],
    kept: Option<&Cache>,
) {
    if state.accounts.is_empty() {
        println!("No accounts enrolled yet. Park the login a tool is using with:");
        println!("  piaz-switch enroll <name> --provider claude-code|codex|cursor|antigravity|antigravity-cli|deepseek|grok");
        println!("or sign in to another account with --sign-in.");
        return;
    }
    for provider in ProviderId::ALL {
        let accounts: Vec<_> = state
            .accounts
            .iter()
            .filter(|a| a.provider == provider)
            .collect();
        if accounts.is_empty() {
            continue;
        }
        println!("{}:", provider.display_name());
        let live = live.iter().find(|(p, _)| *p == provider).map(|(_, l)| l);
        let in_use = match live {
            Some(Live::Account(name)) => Some(name),
            Some(_) => None,
            None => state.active_name(provider),
        };
        for account in accounts {
            let mark = if in_use == Some(&account.name) {
                "*"
            } else {
                " "
            };
            let label = account.label.as_deref().unwrap_or("-");
            let plan = account
                .plan
                .as_deref()
                .map(|p| format!(" · {p}"))
                .unwrap_or_default();
            println!("  {mark} {:<20} {label}{plan}", account.name);
            if let Some(u) = usage
                .iter()
                .find(|u| u.provider == provider && u.name == account.name)
            {
                let kept_of = kept
                    .and_then(|k| k.tool(provider.as_str()))
                    .and_then(|t| t.accounts.iter().find(|a| a.name == account.name));
                let newest = kept.and_then(|k| k.read_at);
                let line = usage_line(&u.report, kept_of, newest, &chrono::Local::now());
                println!("      {line}");
            }
        }
        if let Some(Live::Unmanaged {
            label, recorded, ..
        }) = live
        {
            let label = label.as_deref().unwrap_or("an account it can't identify");
            match recorded {
                Some(recorded) => println!(
                    "  ! signed in to {label}, though its own record says {recorded}: run /login in {} to mend it",
                    provider.display_name()
                ),
                None => println!("  * {label} (not enrolled)"),
            }
        }
    }
    println!("\n(* = active)");
}

/// Record a change in the activity log; a log that can't be written stops
/// nothing.
fn record<T>(host: &RealHost, entry: Entry, result: &pitstop_core::error::Result<T>) {
    let _ = activity::record(host, &entry.outcome(result));
}

/// The one tool an account name belongs to, when only one has it.
fn owner(
    engine: &Engine<RealHost>,
    name: &str,
    provider: Option<ProviderId>,
) -> Option<ProviderId> {
    let state = engine.state().ok()?;
    let mut owners = state
        .accounts
        .iter()
        .filter(|a| a.name == name && provider.is_none_or(|p| p == a.provider));
    let first = owners.next()?.provider;
    owners.next().is_none().then_some(first)
}

/// The account a tool is using before a switch: its login's owner, or the
/// record when the login can't be read.
fn in_use(engine: &Engine<RealHost>, provider: ProviderId) -> Option<String> {
    match engine.live(provider) {
        Ok(Live::Account(name)) => Some(name),
        Ok(_) => None,
        Err(_) => engine
            .state()
            .ok()
            .and_then(|s| s.active_name(provider).cloned()),
    }
}

fn print_log(host: &RealHost, count: usize) -> Result<()> {
    let log = activity::recent(host, count)?;
    if log.is_empty() {
        println!("Nothing has been changed yet.");
        return Ok(());
    }
    for entry in log {
        let at = chrono::DateTime::from_timestamp(entry.at, 0)
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        let tool = entry
            .provider
            .as_deref()
            .and_then(|p| ProviderId::parse(p).ok())
            .map(|p| format!(" ({})", p.display_name()))
            .unwrap_or_default();
        let what = match (entry.from.as_deref(), entry.account.as_deref()) {
            (Some(from), Some(to)) => format!("{from} -> {to}"),
            (None, Some(name)) => name.to_owned(),
            _ => String::new(),
        };
        let by = match entry.by {
            By::App => "app",
            By::Cli => "command line",
        };
        let result = if entry.worked() {
            String::new()
        } else {
            format!("  [{}]", entry.result)
        };
        println!("{at}  {:<14} {what}{tool}  by {by}{result}", entry.verb);
    }
    Ok(())
}

/// The doctor's report; true when no check failed.
fn print_doctor(engine: &Engine<RealHost>) -> bool {
    let home = dirs::home_dir().unwrap_or_default();
    let checks = doctor::run(engine, &|p| signin::find_program(p, &home));
    let mut group = String::new();
    for check in &checks {
        if check.group != group {
            group.clone_from(&check.group);
            let title = ProviderId::parse(&group)
                .map(|p| p.display_name().to_owned())
                .unwrap_or_else(|_| "Piaz Switch".into());
            println!("{title}");
        }
        let mark = match check.level {
            Level::Ok => "ok  ",
            Level::Warn => "warn",
            Level::Fail => "FAIL",
        };
        println!("  {mark}  {}", doctor_line(check));
    }
    let (warn, fail) = doctor::issues(&checks);
    println!();
    match (warn + fail, fail) {
        (0, _) => println!("No issues. Everything Piaz Switch checks is in order."),
        (n, 0) => println!("{n} issue(s). Nothing here stops a switch."),
        (n, _) => {
            println!("{n} issue(s). Don't switch accounts until the failed checks are fixed.")
        }
    }
    fail == 0
}

fn doctor_line(check: &doctor::Check) -> String {
    use doctor::{check as id, found};
    let subject = check.subject.as_deref().unwrap_or("");
    match (check.id, check.finding.as_str()) {
        (id::FOLDER, found::WRITABLE) => format!("Folder {subject} can be written to"),
        (id::FOLDER, code) => format!("Folder {subject} can't be written to ({code})"),
        (id::STATE, found::READ) => format!("Account list read: {subject} account(s)"),
        (id::STATE, code) => format!("Account list can't be read ({code})"),
        (id::VAULT_KEY, found::PRESENT) => "Vault key is in the keystore".into(),
        (id::VAULT_KEY, code) => format!(
            "Vault key can't be used ({code}); parked logins can't be opened: remove every account, then enroll each again"
        ),
        (id::PROGRAM, found::FOUND) => format!("Program found: {subject}"),
        (id::PROGRAM, _) => "Program not found on this computer".into(),
        (id::LOGIN, found::SIGNED_IN) => format!("Signed in as `{subject}`"),
        (id::LOGIN, found::UNMANAGED) => {
            "Signed in to an account Piaz Switch doesn't manage; enroll it under a name".into()
        }
        (id::LOGIN, found::LOGGED_OUT) => "Signed in to nobody".into(),
        (id::LOGIN, code) => format!("The login in use can't be read ({code})"),
        (id::PARKED, found::KEPT) => format!("`{subject}`: parked login kept"),
        (id::PARKED, code @ ("vaultKeyMissing" | "keystore")) => {
            format!("`{subject}`: parked login can't be opened ({code}); see the vault key above")
        }
        (id::PARKED, code) => {
            format!("`{subject}`: parked login can't be opened ({code}); sign in to it again")
        }
        (other, code) => format!("{other}: {code}"),
    }
}

/// The program the daily job runs: the app beside this command (the
/// portable zip) or where its installer puts it, which opens no console
/// window when run on Windows; else this command itself.
fn job_program() -> Result<PathBuf> {
    let me = std::env::current_exe()?;
    let beside = me
        .parent()
        .map(|dir| ["Piaz Switch.exe", "pitstop-app.exe"].map(|n| dir.join(n)))
        .into_iter()
        .flatten();
    let installed = dirs::data_local_dir().map(|d| d.join("Piaz Switch").join("pitstop-app.exe"));
    Ok(beside
        .chain(installed)
        .find(|p| cfg!(windows) && p.is_file())
        .unwrap_or(me))
}

fn print_renew(engine: &Engine<RealHost>) -> Result<()> {
    use pitstop_core::engine::Renewal;
    use pitstop_core::schedule::{self, RenewRun};
    let app_running = pitstop_core::presence::app_process_running;
    match schedule::renew_now(engine, &Http::new(), By::Cli, now_epoch(), &app_running)? {
        RenewRun::AppOpen => println!("Piaz Switch is open and renews parked logins itself."),
        RenewRun::Unsure => {
            println!("Couldn't tell whether Piaz Switch is open, so nothing was renewed.")
        }
        RenewRun::Ran(renewed) if renewed.is_empty() => println!("No parked login was due."),
        RenewRun::Ran(renewed) => {
            for (name, renewal) in renewed {
                match renewal {
                    Renewal::Renewed => println!("{name}: renewed"),
                    Renewal::Refused => {
                        println!("{name}: refused; sign in to it again in Piaz Switch")
                    }
                    Renewal::Failed(why) => println!("{name}: not renewed ({why})"),
                }
            }
        }
    }
    Ok(())
}

fn print_schedule(action: ScheduleAction) -> Result<()> {
    use pitstop_core::schedule;
    if !schedule::supported() {
        anyhow::bail!("this system has no scheduler Piaz Switch knows");
    }
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("no home directory"))?;
    match action {
        ScheduleAction::Install => {
            let program = job_program()?;
            schedule::install(&home, &program)?;
            println!(
                "Parked logins are renewed daily at {:02}:{:02} by `{}`.",
                schedule::AT_HOUR,
                schedule::AT_MINUTE,
                schedule::task_run(&program)
            );
        }
        ScheduleAction::Uninstall => {
            schedule::uninstall(&home)?;
            println!("The daily renewal is off.");
        }
        ScheduleAction::Status => {
            if schedule::installed(&home)? {
                println!("The daily renewal is on.");
            } else {
                println!("The daily renewal is off.");
            }
        }
    }
    Ok(())
}

fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn main() {
    let cli = Cli::parse();
    let host = match cli.home {
        Some(home) => RealHost::with_home(home),
        None => RealHost::new(),
    };
    let engine = Engine::new(host.clone());

    let result = (|| -> Result<()> {
        match cli.command.unwrap_or(Command::List { offline: false }) {
            Command::List { offline } => {
                let usage = if offline {
                    Vec::new()
                } else {
                    let usage = engine.usage(&Http::new())?;
                    engine.record_plans(&usage);
                    usage
                };
                let live: Vec<_> = ProviderId::ALL
                    .into_iter()
                    .filter_map(|p| Some((p, engine.live(p).ok()?)))
                    .collect();
                let kept = usage_cache::load(&host);
                print_list(&engine.state()?, &usage, &live, kept.as_ref());
            }
            Command::Enroll {
                name,
                provider,
                sign_in: false,
            } => {
                let provider = ProviderId::parse(&provider)?;
                // Whose token Claude Code holds, not its record, is enrolled.
                if provider == ProviderId::ClaudeCode {
                    engine.check_live(&Http::brief());
                }
                let enrolled = engine.enroll(provider, &name);
                record(
                    &host,
                    Entry::new(now_epoch(), verb::ENROLL, By::Cli)
                        .provider(provider)
                        .account(&name),
                    &enrolled,
                );
                let meta = enrolled?;
                println!(
                    "Enrolled `{name}` for {} ({}) — now active.",
                    provider.display_name(),
                    meta.label.as_deref().unwrap_or("no email found"),
                );
            }
            Command::Enroll {
                name,
                provider,
                sign_in: true,
            } => {
                let provider = ProviderId::parse(&provider)?;
                // A taken or invalid name fails now, not after a browser sign-in.
                engine.check_new_name(provider, &name)?;
                // Programs live under the real home, whatever --home says.
                let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("no home directory"))?;
                println!(
                    "Signing in to a new {} account. {}",
                    provider.display_name(),
                    sign_in_how(provider)
                );
                let dir = signin::run_in_terminal(provider, &home)?;
                let login = signin::take_login(engine.host(), provider, dir.path())?;
                let added = engine.add_signed_in(provider, &name, &login);
                record(
                    &host,
                    Entry::new(now_epoch(), verb::SIGN_IN, By::Cli)
                        .provider(provider)
                        .account(&name),
                    &added,
                );
                let meta = added?;
                println!(
                    "Enrolled `{name}` ({}). Switch to it with: piaz-switch use {name}",
                    meta.label.as_deref().unwrap_or("no email found"),
                );
            }
            Command::Use { name, provider } => {
                let provider = parse_provider(provider.as_deref())?;
                // An editor reads its account only when it starts: it is
                // switched while closed.
                let editor = State::load(&host)?
                    .accounts
                    .iter()
                    .filter(|a| a.name == name && provider.is_none_or(|p| p == a.provider))
                    .find_map(|a| pitstop_core::editor::app(a.provider));
                if let Some(app) = editor {
                    // Programs live under the real home, whatever --home says.
                    // No editor installed, nothing reads the login (the
                    // Antigravity 2 app is not Antigravity IDE).
                    let home =
                        dirs::home_dir().ok_or_else(|| anyhow::anyhow!("no home directory"))?;
                    if app.find(&home).is_none() {
                        anyhow::bail!(
                            "Piaz Switch didn't find {} on this computer, so it can't switch it",
                            app.name
                        );
                    }
                    if app.running() {
                        anyhow::bail!(
                            "{0} is open; quit {0}, run this again, then open {0}",
                            app.provider.display_name()
                        );
                    }
                }
                // Whose token Claude Code holds decides where it is parked.
                let claude = State::load(&host)?.accounts.iter().any(|a| {
                    a.name == name
                        && a.provider == ProviderId::ClaudeCode
                        && provider.is_none_or(|p| p == a.provider)
                });
                if claude {
                    engine.check_live(&Http::brief());
                }
                let tool = owner(&engine, &name, provider);
                let from = tool.and_then(|p| in_use(&engine, p));
                let switched = engine.switch(&name, provider);
                let unchanged = matches!(switched, Ok(SwitchOutcome::AlreadyActive));
                if let (Some(p), false) = (tool, unchanged) {
                    record(
                        &host,
                        Entry::new(now_epoch(), verb::USE, By::Cli)
                            .provider(p)
                            .account(&name)
                            .from(from),
                        &switched,
                    );
                }
                match switched? {
                    SwitchOutcome::AlreadyActive => println!("`{name}` is already active."),
                    // `switch` replaces an unmanaged login; only the careful one stops.
                    SwitchOutcome::WouldReplace(_) => unreachable!("switch never stops to ask"),
                    SwitchOutcome::Switched {
                        provider,
                        name,
                        replaced,
                    } => {
                        println!("Switched {} to `{name}`.", provider.display_name());
                        if let Some(replaced) = replaced {
                            println!(
                                "Note: {} was signed in as {}, which Piaz Switch does not manage; that login was replaced, not parked.",
                                provider.display_name(),
                                replaced.label.as_deref().unwrap_or("an unknown account"),
                            );
                        }
                        match provider {
                            ProviderId::Codex => println!(
                                "Note: a running Codex keeps the old account until restarted."
                            ),
                            ProviderId::AntigravityCli => println!(
                                "Note: new T3 Code threads use this account; a thread already running may keep the old one until it is restarted."
                            ),
                            ProviderId::DeepSeek | ProviderId::Grok => println!(
                                "Note: {} sessions already running keep the old account; new ones use this one.",
                                if provider == ProviderId::DeepSeek { "OpenCode" } else { "Grok" }
                            ),
                            _ => {}
                        }
                    }
                }
            }
            Command::Rename {
                name,
                new_name,
                provider,
            } => {
                let provider = parse_provider(provider.as_deref())?;
                let renamed = engine.rename(&name, provider, &new_name);
                let mut entry = Entry::new(now_epoch(), verb::RENAME, By::Cli)
                    .account(&new_name)
                    .from(Some(&name));
                if let Ok(meta) = &renamed {
                    entry = entry.provider(meta.provider);
                }
                record(&host, entry, &renamed);
                let meta = renamed?;
                // Its web window's profile follows; one the open app's window
                // holds stays behind and goes the next time the app starts.
                let _ = pitstop_core::web_profile::rename(
                    &host.home(),
                    meta.provider,
                    &name,
                    &meta.name,
                );
                println!(
                    "Renamed `{name}` to `{new_name}` ({}).",
                    meta.label.as_deref().unwrap_or("no email found")
                );
            }
            Command::Remove { name, provider } => {
                let provider = parse_provider(provider.as_deref())?;
                let tool = owner(&engine, &name, provider);
                let removed = engine.remove(&name, provider);
                let mut entry = Entry::new(now_epoch(), verb::FORGET, By::Cli).account(&name);
                if let Some(p) = tool {
                    entry = entry.provider(p);
                }
                record(&host, entry, &removed);
                if let (Ok(_), Some(p)) = (&removed, tool) {
                    // As on a rename, a profile still held goes at the app's next start.
                    let _ = pitstop_core::web_profile::forget(&host.home(), p, &name);
                }
                match removed? {
                    RemoveOutcome::Removed => println!("Removed `{name}`."),
                    RemoveOutcome::RemovedActive => println!(
                        "Removed `{name}` from Piaz Switch. The tool's live login was left untouched."
                    ),
                }
            }
            Command::Log { count } => print_log(&host, count)?,
            Command::Doctor => {
                if !print_doctor(&engine) {
                    std::process::exit(1);
                }
            }
            Command::Statusline => println!("{}", pitstop_core::statusline::run(&host)),
            Command::Renew => print_renew(&engine)?,
            Command::Schedule { action } => print_schedule(action)?,
        }
        Ok(())
    })();

    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use pitstop_core::usage_cache::WindowCache;

    #[test]
    fn enroll_and_use_take_antigravity_in_t3_code() {
        for id in ["antigravity-cli", "agy"] {
            let cli =
                Cli::try_parse_from(["piaz-switch", "enroll", "work", "--provider", id]).unwrap();
            let Some(Command::Enroll { provider, .. }) = cli.command else {
                panic!("enroll");
            };
            assert_eq!(
                ProviderId::parse(&provider).unwrap(),
                ProviderId::AntigravityCli
            );
        }
        let cli =
            Cli::try_parse_from(["piaz-switch", "use", "work", "-p", "antigravity-cli"]).unwrap();
        let Some(Command::Use { provider, .. }) = cli.command else {
            panic!("use");
        };
        assert_eq!(
            parse_provider(provider.as_deref()).unwrap(),
            Some(ProviderId::AntigravityCli)
        );
    }

    // ---- list: the app's last numbers, where a read came to nothing

    /// 14:30 on 23 December 2026, in Hanoi.
    fn now() -> DateTime<chrono::FixedOffset> {
        chrono::FixedOffset::east_opt(7 * 3600)
            .unwrap()
            .with_ymd_and_hms(2026, 12, 23, 14, 30, 0)
            .unwrap()
    }

    /// Two hours and ten minutes before [`now`]: 12:20 the same day.
    fn earlier() -> i64 {
        now().timestamp() - 7_800
    }

    fn window(label: &str, percent: f64, resets_in: i64) -> WindowCache {
        WindowCache {
            label: label.into(),
            percent,
            resets_at: Some(now().timestamp() + resets_in),
            ..WindowCache::default()
        }
    }

    /// An account as the app keeps it, read at 12:20.
    fn kept(windows: Vec<WindowCache>) -> AccountCache {
        AccountCache {
            name: "ben".into(),
            status: status::OK.into(),
            windows,
            read_at: Some(earlier()),
            ..AccountCache::default()
        }
    }

    fn two_limits() -> AccountCache {
        kept(vec![
            window("5h", 32.0, 7_800),
            window("week", 42.0, 4 * 86_400 + 3 * 3_600),
        ])
    }

    const TURNED_AWAY: UsageReport = UsageReport::RateLimited {
        retry_after: Some(120),
    };

    #[test]
    fn an_account_turned_away_shows_the_apps_last_numbers_with_when_and_why() {
        assert_eq!(
            usage_line(&TURNED_AWAY, Some(&two_limits()), None, &now()),
            "5h 32% (2h10m) · week 42% (4d3h) — as of 12:20, usage reads are turned away for now"
        );
    }

    #[test]
    fn an_account_not_reached_or_not_read_says_which() {
        let line = |why: &str| {
            let failed = UsageReport::Failed(why.into());
            usage_line(&failed, Some(&two_limits()), None, &now())
        };
        assert_eq!(
            line("network: timeout: global"),
            "5h 32% (2h10m) · week 42% (4d3h) — as of 12:20, the service can't be reached for now"
        );
        assert_eq!(
            line("Anthropic answered 500"),
            "5h 32% (2h10m) · week 42% (4d3h) — as of 12:20, can't be read for now (Anthropic answered 500)"
        );
    }

    #[test]
    fn numbers_of_another_day_carry_the_date_and_a_limit_past_its_reset_is_unused() {
        let mut yesterday = kept(vec![window("5h", 88.0, -60), window("week", 42.0, 3_600)]);
        yesterday.read_at = Some(now().timestamp() - 14 * 3_600 - 2_400);
        assert_eq!(
            usage_line(&TURNED_AWAY, Some(&yesterday), None, &now()),
            "5h 0% · week 42% (1h00m) — as of 2026-12-22 23:50, usage reads are turned away for now"
        );
        // the day turns over at midnight here, not in Greenwich, where 06:00
        // in Hanoi is still the 22nd
        let mut this_morning = yesterday;
        this_morning.read_at = Some(now().timestamp() - 8 * 3_600 - 1_800);
        let line = usage_line(&TURNED_AWAY, Some(&this_morning), None, &now());
        assert!(line.contains("as of 06:00,"), "{line}");
    }

    #[test]
    fn an_account_with_no_time_of_its_own_goes_by_the_newest_reading() {
        // as a version before 0.9.0 left it
        let old = AccountCache {
            read_at: None,
            ..two_limits()
        };
        let line = usage_line(&TURNED_AWAY, Some(&old), Some(earlier()), &now());
        assert!(line.contains("as of 12:20,"), "{line}");
        // and with no time at all, numbers nobody can date are not shown
        assert_eq!(
            usage_line(&TURNED_AWAY, Some(&old), None, &now()),
            "usage unavailable: rate limited, try again later"
        );
    }

    #[test]
    fn a_reading_just_made_and_news_of_the_login_are_never_covered_by_older_numbers() {
        let read = UsageReport::Ok(Usage {
            windows: vec![Window {
                label: "5h".into(),
                percent: 3.0,
                resets_at: None,
                length_secs: None,
                quiet: false,
                idle: false,
            }],
            ..Usage::default()
        });
        for (report, line) in [
            (read, "5h 3%"),
            (
                UsageReport::Expired,
                "token expired — switch to it to refresh",
            ),
            (
                UsageReport::Unauthorized,
                "login no longer accepted — sign in again",
            ),
        ] {
            assert_eq!(usage_line(&report, Some(&two_limits()), None, &now()), line);
        }
    }

    #[test]
    fn with_no_numbers_kept_the_failure_is_all_there_is_to_say() {
        let mut refused = two_limits();
        refused.status = status::REFUSED.into();
        // the app keeps no amount beside a balance: only that some was left
        let prepaid = kept(vec![window("balance", 0.0, 0)]);
        for nothing in [None, Some(refused), Some(kept(Vec::new())), Some(prepaid)] {
            assert_eq!(
                usage_line(&TURNED_AWAY, nothing.as_ref(), Some(earlier()), &now()),
                "usage unavailable: rate limited, try again later",
                "{nothing:?}"
            );
        }
    }

    #[test]
    fn the_help_names_antigravity_in_t3_code() {
        let mut command = Cli::command();
        let enroll = command.find_subcommand_mut("enroll").unwrap();
        let help = enroll.render_long_help().to_string();
        assert!(help.contains("antigravity-cli"), "{help}");
    }

    #[test]
    fn signing_in_to_agy_says_to_paste_google_s_code() {
        assert!(sign_in_how(ProviderId::AntigravityCli).contains("code Google shows"));
        assert!(sign_in_how(ProviderId::ClaudeCode).contains("browser that opens"));
    }
}
