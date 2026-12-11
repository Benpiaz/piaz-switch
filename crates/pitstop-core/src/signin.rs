//! Adding an account through the tool's own sign-in, run in a private
//! directory so the login in use is never touched or revoked.
//!
//! As measured (Claude Code 2.1.289, Codex 0.160.0):
//! - `claude auth login` with `CLAUDE_CONFIG_DIR=<dir>` opens the browser,
//!   prints `If the browser didn't open, visit: <https address>` and
//!   `Paste code here if prompted > ` on stdout, and reads a pasted
//!   `code#state` from stdin; a refused code gets `Invalid code` on stderr and
//!   it keeps reading.
//! - `codex -c cli_auth_credentials_store=file login` with `CODEX_HOME=<dir>`
//!   opens the browser, prints the https address on stderr and reads nothing.
//!   It revokes whatever login its home holds before it signs in, which is
//!   why that home is always a fresh, empty directory and never the real one.
//! - `agy acp --gemini-dir <dir> --app-data-dir antigravity-acp --login`
//!   (agy 1.5.25, the one T3 Code keeps) with `GEMINI_HOME=<dir>`,
//!   `AGY_ACP_FORCE_FILE_STORAGE=1`, `SSH_CONNECTION=127.0.0.1 0 127.0.0.1 0`
//!   and `AGY_CLI_DISABLE_AUTO_UPDATE=true`, as T3 Code runs it, opens no
//!   browser. It prints `Open this link in a browser to log in with Google:`,
//!   the `https://accounts.google.com/o/oauth2/auth?…` address and `Then
//!   paste the authorization code, or the full URL of the page you land on,
//!   and press Enter:` on stdout, and reads that from stdin. A refused code
//!   gets `couldn't log in: token exchange failed: …` on stdout and it
//!   exits with 1. Its app data, and the login once signed in, go under `<dir>`
//!   (`<dir>/antigravity-acp/antigravity-oauth-token`), whatever directory
//!   it runs in.
//!
//! The editors have no command to sign in with:
//! - Cursor signs in on its site, as its own command line does (see
//!   [`crate::cursor_login`]); the tokens land in the private directory.
//! - Antigravity IDE opens as itself with the private directory as its data
//!   directory, a window apart from the one in daily use; the user signs in
//!   to Google there, and once the login is in its database the window is
//!   closed. Nothing but Antigravity IDE itself talks to Google. The
//!   Antigravity 2 app is never opened for it: it keeps its login in the OS
//!   keyring, where a sign-in would replace the user's (see [`crate::editor`]).

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::cursor_login::{self, Polled};
use crate::editor;
use crate::error::{Error, Result};
use crate::host::{Host, RealHost};
use crate::provider::{provider_for, ProviderId};

/// The command a tool runs as, or for an editor the name it goes by.
pub fn program_name(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::ClaudeCode => "claude",
        ProviderId::Codex => "codex",
        ProviderId::Cursor => "Cursor",
        ProviderId::Antigravity => "Antigravity",
        ProviderId::AntigravityCli => "agy",
        ProviderId::DeepSeek => "opencode",
        ProviderId::Grok => "grok",
    }
}

/// Where installers put the tools, looked at after `PATH`: the native
/// installer's `~/.local/bin`, npm's global directory, Homebrew.
fn install_places(home: &Path) -> Vec<PathBuf> {
    let mut places = vec![home.join(".local").join("bin")];
    if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            places.push(PathBuf::from(appdata).join("npm"));
        }
    } else {
        places.push(PathBuf::from("/opt/homebrew/bin"));
        places.push(PathBuf::from("/usr/local/bin"));
        places.push(home.join(".npm-global").join("bin"));
        if let Ok(versions) = std::fs::read_dir(home.join(".nvm").join("versions").join("node")) {
            places.extend(versions.flatten().map(|v| v.path().join("bin")));
        }
    }
    places
}

/// The directories to look for a tool in: `PATH`, then on macOS the login
/// shell's `PATH` (an app opened from Finder starts with a bare one), then
/// where installers put the tools.
pub fn search_path(home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    #[cfg(target_os = "macos")]
    dirs.extend(login_shell_path());
    dirs.extend(install_places(home));
    let mut seen = HashSet::new();
    dirs.retain(|d| !d.as_os_str().is_empty() && seen.insert(d.clone()));
    dirs
}

/// `$SHELL -l -c 'printf %s "$PATH"'`, bounded so a slow profile cannot hold
/// up a sign-in.
#[cfg(target_os = "macos")]
fn login_shell_path() -> Vec<PathBuf> {
    use std::time::{Duration, Instant};

    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let Ok(mut child) = Command::new(shell)
        .args(["-l", "-c", "printf %s \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return Vec::new();
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Vec::new();
            }
        }
    }
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut out);
    }
    std::env::split_paths(out.trim()).collect()
}

/// The first `name` in `dirs`, with the extensions Windows runs.
pub fn find_in(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|ext| format!("{name}.{ext}"))
            .collect()
    } else {
        vec![name.to_owned()]
    };
    dirs.iter()
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|path| path.is_file())
}

/// Where `provider`'s tool is, if anywhere: a command, or an editor app (for
/// Antigravity, only its editor). `home` is the real home directory, where
/// installers put the tools.
pub fn find_program(provider: ProviderId, home: &Path) -> Option<PathBuf> {
    if let Some(app) = editor::app(provider) {
        return app.find(home).map(|build| build.path);
    }
    match provider {
        // OpenCode is there for DeepSeek once it has made its database,
        // wherever OpenCode itself was installed from.
        ProviderId::DeepSeek => {
            let xdg = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
            let db = crate::opencode_db::path(home, xdg.as_deref());
            db.is_file().then_some(db)
        }
        // Its installer puts it in `~/.grok/bin`, which need not be on PATH.
        ProviderId::Grok => command_in(provider, &search_path(home), home).or_else(|| {
            let bin = home.join(".grok").join("bin");
            find_in(program_name(provider), &[bin])
        }),
        _ => command_in(provider, &search_path(home), home),
    }
}

/// A command tool's program: on `search` (see [`search_path`]), else the one
/// a desktop app or an editor extension carries. The Add dialog and the
/// sign-in both look this way, so a tool shown as there can sign in.
fn command_in(provider: ProviderId, search: &[PathBuf], home: &Path) -> Option<PathBuf> {
    // T3 Code's own agy first: that is the one whose login is switched.
    if provider == ProviderId::AntigravityCli {
        return t3_agy(home).or_else(|| find_in(program_name(provider), search));
    }
    find_in(program_name(provider), search).or_else(|| carried(provider, home))
}

/// The agy to read the limits of Antigravity in T3 Code with: T3 Code's own, else
/// one on the search path (looked for only when T3 Code has none).
pub fn agy_program(home: &Path) -> Option<PathBuf> {
    let provider = ProviderId::AntigravityCli;
    t3_agy(home).or_else(|| find_in(program_name(provider), &search_path(home)))
}

/// The folder T3 Code keeps this computer's tools in, named as Node names a
/// platform and a processor: `win32-x64`, `darwin-arm64`, `linux-x64`.
fn t3_platform() -> String {
    let os = match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os}-{arch}")
}

/// The agy T3 Code keeps for itself: `~/.t3/tools/antigravity-acp/
/// <platform>/active.json` names the release in use, `{"releaseId":"<id>"}`,
/// and the program is `<platform>/versions/<id>/agy` (seen in T3 Code Beta,
/// `win32-x64`, agy 1.5.25). Any platform folder with an `active.json`, this
/// computer's first.
fn t3_agy(home: &Path) -> Option<PathBuf> {
    let file = if cfg!(windows) { "agy.exe" } else { "agy" };
    let mut platforms = subdirs(&home.join(".t3").join("tools").join("antigravity-acp"));
    platforms.sort();
    let ours = t3_platform();
    platforms.sort_by_key(|p| p.file_name().is_none_or(|name| name != ours.as_str()));
    platforms.into_iter().find_map(|platform| {
        let active = std::fs::read(platform.join("active.json")).ok()?;
        let active: serde_json::Value = serde_json::from_slice(&active).ok()?;
        let id = active.get("releaseId")?.as_str()?;
        // A plain folder name, never a way out of T3 Code's folder.
        let plain = !id.is_empty()
            && id != "."
            && id != ".."
            && !id.contains(['/', '\\', ':'])
            && Path::new(id).components().count() == 1;
        let program = platform.join("versions").join(id).join(file);
        (plain && program.is_file()).then_some(program)
    })
}

/// The Codex app's package family in the Microsoft Store.
#[cfg(windows)]
const CODEX_PACKAGE: &str = "OpenAI.Codex_2p2nqsd0c76g0";

/// The command something else carries, for a machine with that but no
/// command of its own: the Codex app runs its own `codex`, the Claude app and
/// the Claude Code extension of VS Code and its kin their own `claude`, and
/// each signs in as the command line does. A command on `PATH` comes first.
fn carried(provider: ProviderId, home: &Path) -> Option<PathBuf> {
    let programs = match provider {
        ProviderId::ClaudeCode => claude_carried(&claude_app_folders(home), home),
        ProviderId::Codex => codex_app_programs(home),
        ProviderId::Cursor
        | ProviderId::Antigravity
        | ProviderId::AntigravityCli
        | ProviderId::DeepSeek
        | ProviderId::Grok => return None,
    };
    newest_runnable(programs)
}

/// Of `programs`, the one written last that this process may run; of two
/// written at the same time, the first (the Codex app's copy keeps the time
/// of the file in its package, which is listed first).
fn newest_runnable(programs: Vec<PathBuf>) -> Option<PathBuf> {
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for program in programs {
        let Some(written) = runnable(&program) else {
            continue;
        };
        if newest.as_ref().is_none_or(|(at, _)| written > *at) {
            newest = Some((written, program));
        }
    }
    newest.map(|(_, program)| program)
}

/// When `program` was written, if it is a file this process may run. On some
/// machines Windows lets only the Codex app into its own package: the `codex`
/// in there shows, but starting it is "Access is denied".
fn runnable(program: &Path) -> Option<SystemTime> {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // What starting it takes: FILE_GENERIC_READ | FILE_EXECUTE.
        options.access_mode(0x0012_00a9);
    }
    #[cfg(not(windows))]
    options.read(true);
    let meta = options
        .open(program)
        .and_then(|file| file.metadata())
        .ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    meta.is_file()
        .then(|| meta.modified().unwrap_or(SystemTime::UNIX_EPOCH))
}

/// The directories in `dir`; none when it can't be read.
fn subdirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect()
        })
        .unwrap_or_default()
}

/// Where the Codex app keeps its `codex`. On Windows, in its Store package,
/// `…\WindowsApps\OpenAI.Codex_…\app\resources\codex.exe` (seen in 26.1013),
/// and in the copies the app makes to run, which run where the package
/// doesn't (see [`codex_app_copies`]).
#[cfg(windows)]
fn codex_app_programs(_home: &Path) -> Vec<PathBuf> {
    let mut programs: Vec<PathBuf> = crate::store::package_roots(CODEX_PACKAGE)
        .into_iter()
        .map(|root| root.join("app").join("resources").join("codex.exe"))
        .collect();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let bin = PathBuf::from(local)
            .join("OpenAI")
            .join("Codex")
            .join("bin");
        programs.extend(codex_app_copies(&bin));
    }
    programs
}

/// The copies of its `codex` the Codex app made in `bin`
/// (`%LOCALAPPDATA%\OpenAI\Codex\bin`): one per build,
/// `bin\<build>\codex.exe` (seen in 26.1016), and `bin\codex.exe` from older
/// apps.
#[cfg(windows)]
fn codex_app_copies(bin: &Path) -> Vec<PathBuf> {
    let mut copies: Vec<PathBuf> = subdirs(bin)
        .into_iter()
        .map(|build| build.join("codex.exe"))
        .collect();
    copies.push(bin.join("codex.exe"));
    copies
}

/// On macOS, in the app bundle, where its Windows build says the Mac one
/// runs it from (not seen on a Mac); the Windows app goes by ChatGPT since
/// 26.1016, so the Mac one may too. Then where Piaz Switch 0.5.1 looked.
#[cfg(target_os = "macos")]
fn codex_app_programs(home: &Path) -> Vec<PathBuf> {
    let mut programs = Vec::new();
    for apps in [PathBuf::from("/Applications"), home.join("Applications")] {
        for app in ["Codex.app", "ChatGPT.app"] {
            programs.push(
                apps.join(app)
                    .join("Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex"),
            );
        }
        programs.push(apps.join("Codex.app/Contents/Resources/codex"));
    }
    programs
}

#[cfg(not(any(windows, target_os = "macos")))]
fn codex_app_programs(_home: &Path) -> Vec<PathBuf> {
    Vec::new()
}

/// Where the Claude app may keep its own folder, as the app itself tells: it
/// is named Claude, Claude-Data or Claude-3p, under `%APPDATA%` or
/// `%LOCALAPPDATA%` on Windows (or where Windows puts what the Store app
/// writes to `%APPDATA%`), under `~/Library/Application Support` on macOS.
fn claude_app_folders(home: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        roots.extend(std::env::var_os("APPDATA").map(PathBuf::from));
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            roots.push(
                local
                    .join("Packages")
                    .join("Claude_pzs8sxrjxfjjc")
                    .join("LocalCache")
                    .join("Roaming"),
            );
            roots.push(local);
        }
    } else if cfg!(target_os = "macos") {
        roots.push(home.join("Library/Application Support"));
    }
    roots
        .iter()
        .flat_map(|root| ["Claude", "Claude-Data", "Claude-3p"].map(|name| root.join(name)))
        .collect()
}

/// The `claude` others carry. The Claude app downloads the one it runs to
/// `<its folder>/claude-code/<version>/<build>/` (an older app straight to
/// `<version>/`), on macOS maybe as `claude.app`, and marks it `.verified`
/// once complete (seen in 3.6556 on Windows; the rest as its code reads). The
/// Claude Code extension of VS Code and the editors built on it keeps one in
/// `resources/native-binary` (seen in 2.1.295).
fn claude_carried(app_folders: &[PathBuf], home: &Path) -> Vec<PathBuf> {
    let file = if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    };
    let installs = app_folders
        .iter()
        .flat_map(|folder| subdirs(&folder.join("claude-code")))
        .flat_map(|version| {
            let mut installs = subdirs(&version);
            installs.push(version);
            installs
        })
        .filter(|install| install.join(".verified").is_file());
    let mut programs = Vec::new();
    for install in installs {
        if cfg!(target_os = "macos") {
            programs.push(install.join("claude.app/Contents/MacOS/claude"));
        }
        programs.push(install.join(file));
    }
    for editor in [
        ".vscode",
        ".vscode-insiders",
        ".vscode-oss",
        ".cursor",
        ".windsurf",
        ".antigravity",
        ".kiro",
    ] {
        programs.extend(
            subdirs(&home.join(editor).join("extensions"))
                .into_iter()
                .filter(|extension| {
                    extension.file_name().is_some_and(|name| {
                        name.to_string_lossy().starts_with("anthropic.claude-code-")
                    })
                })
                .map(|extension| extension.join("resources").join("native-binary").join(file)),
        );
    }
    programs
}

/// The `SSH_CONNECTION` T3 Code gives agy, unless one is set already: with
/// it, agy prints the sign-in address instead of opening a browser on its
/// own.
fn agy_ssh_connection(inherited: Option<&std::ffi::OsStr>) -> Option<&'static str> {
    inherited.is_none().then_some("127.0.0.1 0 127.0.0.1 0")
}

/// The sign-in command for `provider`, with `dir` as the tool's home and
/// `search` as its `PATH` (an npm shim needs `node` on it).
pub fn command(provider: ProviderId, program: &Path, dir: &Path, search: &[PathBuf]) -> Command {
    let mut cmd = Command::new(program);
    match provider {
        ProviderId::ClaudeCode => {
            // Not updating itself: it may be the one the Claude app or an
            // editor extension keeps.
            cmd.args(["auth", "login"])
                .env("CLAUDE_CONFIG_DIR", dir)
                .env("DISABLE_AUTOUPDATER", "1")
                .env_remove("CLAUDE_SECURESTORAGE_CONFIG_DIR");
        }
        ProviderId::Codex => {
            // Unquoted, Codex reads the value as a plain string; quotes would
            // have to survive cmd.exe on the way to an npm shim.
            cmd.args(["-c", "cli_auth_credentials_store=file", "login"])
                .env("CODEX_HOME", dir)
                .current_dir(dir);
        }
        // As T3 Code runs it, `dir` its profile: the login is kept in a file
        // under it, not in the OS keyring.
        ProviderId::AntigravityCli => {
            cmd.arg("acp")
                .arg("--gemini-dir")
                .arg(dir)
                .args(["--app-data-dir", "antigravity-acp", "--login"])
                .env("GEMINI_HOME", dir)
                .env("AGY_ACP_FORCE_FILE_STORAGE", "1")
                .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
            if let Some(ssh) = agy_ssh_connection(std::env::var_os("SSH_CONNECTION").as_deref()) {
                cmd.env("SSH_CONNECTION", ssh);
            }
        }
        // Editors don't sign in through a command, and the tools that sign
        // in by themselves aren't run: see `Session::start`.
        ProviderId::Cursor | ProviderId::Antigravity | ProviderId::DeepSeek | ProviderId::Grok => {}
    }
    if let Ok(path) = std::env::join_paths(search) {
        cmd.env("PATH", path);
    }
    cmd
}

/// What a running sign-in has said so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    /// The sign-in page, to open where no browser opened or to copy elsewhere.
    pub url: Option<String>,
    /// The tool reads a code pasted from the browser.
    pub wants_code: bool,
    /// The tool refused the code sent last.
    pub refused_code: bool,
}

/// Where agy's sign-in address starts.
const GOOGLE_SIGN_IN: &str = "https://accounts.google.com/";

/// Read what the tool printed: `said` is all of it, `since_code` what it
/// printed after the last code was sent.
pub fn progress(provider: ProviderId, said: &str, since_code: &str) -> Progress {
    let said = plain(said);
    let url = first_https(&said);
    match provider {
        ProviderId::ClaudeCode => Progress {
            url,
            wants_code: said.contains("Paste code"),
            refused_code: plain(since_code).contains("Invalid code"),
        },
        // It reads the code from stdin once it has said where to sign in.
        // A refused code ends it, so it is never asked for again.
        ProviderId::AntigravityCli => {
            let url = said
                .find(GOOGLE_SIGN_IN)
                .and_then(|start| first_https(&said[start..]));
            Progress {
                wants_code: url.is_some(),
                url,
                refused_code: false,
            }
        }
        ProviderId::Codex
        | ProviderId::Cursor
        | ProviderId::Antigravity
        | ProviderId::DeepSeek
        | ProviderId::Grok => Progress {
            url,
            ..Progress::default()
        },
    }
}

/// Text without ANSI escapes: CSI sequences go, and OSC sequences (terminal
/// hyperlinks) go while the text they wrap stays.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' {
                        if chars.peek() == Some(&'\\') {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn first_https(text: &str) -> Option<String> {
    let start = text.find("https://")?;
    Some(
        text[start..]
            .chars()
            .take_while(|c| !c.is_whitespace() && !c.is_control())
            .collect(),
    )
}

/// Read and clean up what a finished sign-in left in `dir`: the login as a
/// vault blob, for `Engine::add_signed_in` or `Engine::sign_in_again`.
pub fn take_login(host: &dyn Host, provider: ProviderId, dir: &Path) -> Result<Vec<u8>> {
    let prov = provider_for(provider);
    let read = prov.read_signed_in(host, dir);
    let _ = prov.discard_signed_in(host, dir);
    match read? {
        Some(login) => Ok(login.blob),
        None => Err(Error::SignIn(format!(
            "{} finished signing in, but Piaz Switch found no login it saved",
            provider.display_name()
        ))),
    }
}

/// A fresh, empty directory only this user can read, for `provider`'s
/// sign-in. Dropping it deletes the directory and whatever the sign-in left
/// outside it (Claude Code's keychain item on macOS), whether the sign-in
/// finished, failed or was cancelled.
pub struct PrivateDir {
    path: PathBuf,
    provider: ProviderId,
}

impl PrivateDir {
    pub fn create(provider: ProviderId) -> Result<PrivateDir> {
        Self::create_for(provider, "signin")
    }

    /// The same, named `pitstop-<purpose>-…` so what it is for shows.
    pub fn create_for(provider: ProviderId, purpose: &str) -> Result<PrivateDir> {
        use aes_gcm::aead::Generate;

        let bytes = <[u8; 8]>::generate();
        let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let path = std::env::temp_dir().join(format!("pitstop-{purpose}-{suffix}"));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path).map_err(|source| Error::Io {
            path: path.clone(),
            source,
        })?;
        // macOS keeps temp under the /var -> /private/var link. The tool gets
        // the resolved path, so the keychain item name Claude Code derives
        // from it is the one Pitstop derives, whether it resolves links or not.
        #[cfg(unix)]
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        Ok(PrivateDir { path, provider })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = provider_for(self.provider).discard_signed_in(&RealHost::new(), &self.path);
        // A just-closed editor can hold its files for a moment, and what it
        // left holds a login: try again before giving up.
        for tries in 1..=12 {
            if std::fs::remove_dir_all(&self.path).is_ok() || !self.path.exists() || tries == 12 {
                break;
            }
            std::thread::sleep(Duration::from_millis(100 * tries));
        }
    }
}

/// What a sign-in runs as.
enum Run {
    /// The tool's own command, its output piped back here.
    Command {
        child: Child,
        stdin: Option<ChildStdin>,
        said: Arc<Mutex<String>>,
        code_sent_at: usize,
    },
    /// The editor itself, with the private directory as its data.
    Editor {
        child: Child,
        /// When its database first held a login.
        got_login: Option<Instant>,
        looked: Option<Instant>,
    },
    /// The sign-in page in the browser, polled for its answer.
    Browser {
        url: String,
        polled: Arc<Mutex<Polled>>,
        stop: Arc<AtomicBool>,
    },
}

/// Delete what sign-ins, warm-ups and limit reads left in the temporary folder when the
/// app or the computer stopped under them: they may hold a login. Only those
/// older than an hour, so one running in another copy is left alone.
pub fn sweep_leftovers() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    let hour = Duration::from_secs(3600);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let ours = ["pitstop-signin-", "pitstop-warm-", "pitstop-usage-"];
        if !ours.iter().any(|prefix| name.starts_with(prefix)) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > hour);
        if old && entry.path().is_dir() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// A sign-in running in a private directory. Dropping it stops it and
/// deletes the directory.
pub struct Session {
    provider: ProviderId,
    run: Run,
    // Last, so the directory goes after the tool has stopped.
    dir: PrivateDir,
}

/// No console window on Windows; on Unix a process group of its own, so
/// [`kill_tree`] reaches what it starts.
pub(crate) fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    // Its own process group, so a cancel reaches what an npm shim starts.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(not(any(windows, unix)))]
    let _ = cmd;
}

impl Session {
    /// Start `provider`'s sign-in. `home` is the real home directory, where
    /// installers put the tools.
    pub fn start(provider: ProviderId, home: &Path) -> Result<Session> {
        match provider {
            ProviderId::Cursor => Self::in_browser(provider),
            ProviderId::Antigravity => Self::in_editor(provider, home),
            ProviderId::ClaudeCode | ProviderId::Codex | ProviderId::AntigravityCli => {
                Self::by_command(provider, home)
            }
            // They sign in by themselves; the login they are left with is
            // then named (see `ProviderId::signs_in_itself`).
            ProviderId::DeepSeek | ProviderId::Grok => Err(Error::SignIn(format!(
                "{} signs in by itself: sign in there, then name that login here",
                provider.display_name()
            ))),
        }
    }

    fn by_command(provider: ProviderId, home: &Path) -> Result<Session> {
        let search = search_path(home);
        let program = command_in(provider, &search, home)
            .ok_or_else(|| Error::ToolNotFound(program_name(provider).into()))?;
        let dir = PrivateDir::create(provider)?;
        let mut cmd = command(provider, &program, dir.path(), &search);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        no_window(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| Error::SignIn(format!("could not start {}: {e}", program.display())))?;

        let said = Arc::new(Mutex::new(String::new()));
        let pipes: [Option<Box<dyn Read + Send>>; 2] = [
            child
                .stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>),
            child
                .stderr
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>),
        ];
        for mut pipe in pipes.into_iter().flatten() {
            let said = Arc::clone(&said);
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n @ 1..) = pipe.read(&mut buf) {
                    if let Ok(mut said) = said.lock() {
                        said.push_str(&String::from_utf8_lossy(&buf[..n]));
                    }
                }
            });
        }
        Ok(Session {
            provider,
            run: Run::Command {
                stdin: child.stdin.take(),
                child,
                said,
                code_sent_at: 0,
            },
            dir,
        })
    }

    fn in_editor(provider: ProviderId, home: &Path) -> Result<Session> {
        let app = editor::app(provider).expect("an editor");
        let dir = PrivateDir::create(provider)?;
        let mut cmd = app.private_command(home, dir.path())?;
        // Its own process group on Unix, so closing it reaches its helpers.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd.spawn().map_err(|e| {
            Error::SignIn(format!("could not open {}: {e}", provider.display_name()))
        })?;
        Ok(Session {
            provider,
            run: Run::Editor {
                child,
                got_login: None,
                looked: None,
            },
            dir,
        })
    }

    fn in_browser(provider: ProviderId) -> Result<Session> {
        let dir = PrivateDir::create(provider)?;
        let pkce = cursor_login::Pkce::new();
        let url = pkce.login_url();
        let stop = Arc::new(AtomicBool::new(false));
        let polled = cursor_login::poll(pkce, dir.path().to_path_buf(), Arc::clone(&stop));
        // The page can still be opened from the window if this fails.
        let _ = editor::open_in_browser(&url);
        Ok(Session {
            provider,
            run: Run::Browser { url, polled, stop },
            dir,
        })
    }

    pub fn provider(&self) -> ProviderId {
        self.provider
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    fn said(&self) -> String {
        match &self.run {
            Run::Command { said, .. } => said.lock().map(|s| s.clone()).unwrap_or_default(),
            Run::Editor { .. } => String::new(),
            Run::Browser { polled, .. } => match polled.lock().map(|p| p.clone()) {
                Ok(Polled::Failed(why)) => why,
                _ => String::new(),
            },
        }
    }

    pub fn progress(&self) -> Progress {
        match &self.run {
            Run::Command { code_sent_at, .. } => {
                let said = self.said();
                let since = said.get(*code_sent_at..).unwrap_or("");
                progress(self.provider, &said, since)
            }
            Run::Editor { .. } => Progress::default(),
            Run::Browser { url, .. } => Progress {
                url: Some(url.clone()),
                ..Progress::default()
            },
        }
    }

    /// What the tool printed, escapes removed, for a failure message.
    pub fn output(&self) -> String {
        plain(&self.said())
    }

    /// What the tool printed after the last code was sent, escapes removed:
    /// its answer to that code, without the address and prompt before it.
    pub fn output_since_code(&self) -> String {
        match &self.run {
            Run::Command { code_sent_at, .. } => {
                plain(self.said().get(*code_sent_at..).unwrap_or(""))
            }
            Run::Editor { .. } | Run::Browser { .. } => String::new(),
        }
    }

    /// Type the code from the browser into the tool.
    pub fn send_code(&mut self, code: &str) -> Result<()> {
        let Run::Command {
            stdin,
            said,
            code_sent_at,
            ..
        } = &mut self.run
        else {
            return Err(Error::SignIn("this sign-in reads no code".into()));
        };
        *code_sent_at = said.lock().map(|s| s.len()).unwrap_or(0);
        let stdin = stdin
            .as_mut()
            .ok_or_else(|| Error::SignIn("the sign-in no longer reads a code".into()))?;
        writeln!(stdin, "{}", code.trim())
            .and_then(|()| stdin.flush())
            .map_err(|e| Error::SignIn(format!("could not send the code: {e}")))
    }

    /// `Some(true)` once the sign-in left a login, `Some(false)` once it gave
    /// up, `None` while it runs.
    pub fn try_finish(&mut self) -> Result<Option<bool>> {
        let provider = self.provider;
        let dir = self.dir.path().to_path_buf();
        match &mut self.run {
            Run::Command { child, .. } => child
                .try_wait()
                .map(|status| status.map(|s| s.success()))
                .map_err(|e| Error::SignIn(format!("lost track of the sign-in: {e}"))),
            Run::Browser { polled, .. } => Ok(match polled.lock().map(|p| p.clone()) {
                Ok(Polled::Done) => Some(true),
                Ok(Polled::Failed(_)) => Some(false),
                _ => None,
            }),
            Run::Editor {
                child,
                got_login,
                looked,
            } => {
                // Its database is opened at most once a second.
                if looked.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) {
                    return Ok(None);
                }
                *looked = Some(Instant::now());
                let login = provider_for(provider)
                    .read_signed_in(&RealHost::new(), &dir)
                    .ok()
                    .flatten();
                // The address follows the tokens: a login is taken only with
                // it, since without it nobody can tell whose it is.
                if let Some(login) = login {
                    got_login.get_or_insert_with(Instant::now);
                    if login.details.label.is_some() {
                        return Ok(Some(true));
                    }
                    return Ok(None);
                }
                // Closed before signing in.
                match child.try_wait() {
                    Ok(Some(_)) => Ok(Some(false)),
                    Ok(None) => Ok(None),
                    Err(e) => Err(Error::SignIn(format!("lost track of the sign-in: {e}"))),
                }
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        match &mut self.run {
            Run::Command { child, .. } | Run::Editor { child, .. } => {
                if let Ok(None) = child.try_wait() {
                    kill_tree(child);
                }
                let _ = child.wait();
            }
            Run::Browser { stop, .. } => stop.store(true, Ordering::SeqCst),
        }
    }
}

/// Stop the tool and whatever it started: an npm shim is cmd.exe or node with
/// the real tool under it, and killing the shim alone leaves the tool running.
pub fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    let _ = Command::new("kill")
        .args(["-KILL", &format!("-{}", child.id())])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    let _ = child.kill();
}

/// Run the sign-in attached to this terminal, for the command line: the tool
/// prints its own address and reads its own code. Returns the directory
/// holding what it saved.
pub fn run_in_terminal(provider: ProviderId, home: &Path) -> Result<PrivateDir> {
    if provider.is_editor() {
        return Err(Error::SignIn(format!(
            "add {} accounts in the Piaz Switch window",
            provider.display_name()
        )));
    }
    if provider.signs_in_itself() {
        return Err(Error::SignIn(format!(
            "{} signs in by itself: sign in there, then run `piaz-switch enroll <name> --provider {provider}` without --sign-in",
            provider.display_name()
        )));
    }
    let search = search_path(home);
    let program = command_in(provider, &search, home)
        .ok_or_else(|| Error::ToolNotFound(program_name(provider).into()))?;
    let dir = PrivateDir::create(provider)?;
    let status = command(provider, &program, dir.path(), &search)
        .status()
        .map_err(|e| Error::SignIn(format!("could not start {}: {e}", program.display())))?;
    if !status.success() {
        return Err(Error::SignIn(format!(
            "{} did not finish signing in ({status})",
            program_name(provider)
        )));
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeHost;

    /// The manual address Claude Code 2.1.289 prints, values made up.
    const CLAUDE_ADDRESS: &str = "https://claude.com/cai/oauth/authorize?code=true&client_id=9d1c250a&response_type=code&redirect_uri=https%3A%2F%2Fplatform.claude.com%2Foauth%2Fcode%2Fcallback&scope=user%3Aprofile&state=s";

    fn claude_said(address: &str) -> String {
        format!(
            "Opening browser to sign in\u{2026}\nIf the browser didn't open, visit: {address}\nPaste code here if prompted > "
        )
    }

    #[test]
    fn claude_offers_its_address_and_a_code_field_together() {
        assert_eq!(
            progress(ProviderId::ClaudeCode, &claude_said(CLAUDE_ADDRESS), ""),
            Progress {
                url: Some(CLAUDE_ADDRESS.into()),
                wants_code: true,
                refused_code: false,
            }
        );
    }

    #[test]
    fn nothing_is_offered_before_the_tool_prints_it() {
        assert_eq!(
            progress(
                ProviderId::ClaudeCode,
                "Opening browser to sign in\u{2026}\n",
                ""
            ),
            Progress::default()
        );
    }

    #[test]
    fn an_address_printed_as_a_terminal_hyperlink_is_read_once() {
        let said = format!("visit: \x1b]8;;{CLAUDE_ADDRESS}\x07{CLAUDE_ADDRESS}\x1b]8;;\x07\n");
        assert_eq!(
            progress(ProviderId::ClaudeCode, &said, "").url.as_deref(),
            Some(CLAUDE_ADDRESS)
        );
    }

    #[test]
    fn a_refused_code_counts_only_after_the_last_code_sent() {
        let said = claude_said(CLAUDE_ADDRESS);
        assert!(!progress(ProviderId::ClaudeCode, &said, "").refused_code);
        let refused = "Invalid code. Please make sure the full code was copied.\n";
        assert!(progress(ProviderId::ClaudeCode, &said, refused).refused_code);
    }

    #[test]
    fn codex_offers_its_https_address_not_its_local_server() {
        let said = "Starting local login server on http://localhost:1455.\nIf your browser did not open, navigate to this URL to authenticate:\n\nhttps://auth.openai.com/oauth/authorize?response_type=code&client_id=app_x&state=y\n";
        assert_eq!(
            progress(ProviderId::Codex, said, ""),
            Progress {
                url: Some(
                    "https://auth.openai.com/oauth/authorize?response_type=code&client_id=app_x&state=y"
                        .into()
                ),
                wants_code: false,
                refused_code: false,
            }
        );
    }

    fn args(cmd: &Command) -> Vec<String> {
        cmd.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn env(cmd: &Command, key: &str) -> Option<Option<PathBuf>> {
        cmd.get_envs()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.map(PathBuf::from))
    }

    #[test]
    fn claude_signs_in_with_its_config_in_the_private_directory() {
        let dir = Path::new("/tmp/pitstop-signin-1");
        let cmd = command(
            ProviderId::ClaudeCode,
            Path::new("/bin/claude"),
            dir,
            &[PathBuf::from("/bin")],
        );
        assert_eq!(args(&cmd), ["auth", "login"]);
        assert_eq!(env(&cmd, "CLAUDE_CONFIG_DIR"), Some(Some(dir.into())));
        assert_eq!(env(&cmd, "DISABLE_AUTOUPDATER"), Some(Some("1".into())));
        // it would pin the login back to the real keychain item
        assert_eq!(env(&cmd, "CLAUDE_SECURESTORAGE_CONFIG_DIR"), Some(None));
    }

    #[test]
    fn codex_signs_in_with_its_home_and_a_file_store_in_the_private_directory() {
        let dir = Path::new("/tmp/pitstop-signin-2");
        let cmd = command(
            ProviderId::Codex,
            Path::new("/bin/codex"),
            dir,
            &[PathBuf::from("/bin")],
        );
        assert_eq!(
            args(&cmd),
            ["-c", "cli_auth_credentials_store=file", "login"]
        );
        assert_eq!(env(&cmd, "CODEX_HOME"), Some(Some(dir.into())));
        assert_eq!(cmd.get_current_dir(), Some(dir));
    }

    #[test]
    fn the_tool_runs_with_the_search_path_as_its_path() {
        let search = [
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ];
        let cmd = command(
            ProviderId::Codex,
            Path::new("/bin/codex"),
            Path::new("/tmp/x"),
            &search,
        );
        let path = env(&cmd, "PATH").flatten().unwrap();
        assert_eq!(
            std::env::split_paths(&path).collect::<Vec<_>>(),
            search.to_vec()
        );
    }

    #[test]
    fn the_first_directory_holding_the_program_wins() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        };
        std::fs::write(a.path().join("other"), "").unwrap();
        std::fs::write(b.path().join(file), "").unwrap();
        let dirs = [a.path().to_path_buf(), b.path().to_path_buf()];
        assert_eq!(find_in("claude", &dirs), Some(b.path().join(file)));
        assert_eq!(find_in("codex", &dirs), None);
    }

    #[test]
    fn an_editor_carries_no_command() {
        let home = Path::new("/nowhere");
        assert_eq!(carried(ProviderId::Cursor, home), None);
        assert_eq!(carried(ProviderId::Antigravity, home), None);
    }

    #[test]
    fn a_command_on_the_search_path_comes_before_an_app_s() {
        let dir = tempfile::tempdir().unwrap();
        let file = if cfg!(windows) { "codex.cmd" } else { "codex" };
        std::fs::write(dir.path().join(file), "").unwrap();
        let search = [dir.path().to_path_buf()];
        let nowhere = Path::new("/nowhere");
        assert_eq!(
            command_in(ProviderId::Codex, &search, nowhere),
            Some(dir.path().join(file))
        );
    }

    /// A program file written at `written`.
    fn program_at(path: &Path, written: SystemTime) {
        let file = std::fs::File::create(path).unwrap();
        file.set_modified(written).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
    }

    #[test]
    fn of_the_carried_programs_the_one_written_last_is_run() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        program_at(&path("old"), at);
        program_at(&path("new"), at + Duration::from_secs(60));
        program_at(&path("same"), at + Duration::from_secs(60));
        assert_eq!(
            newest_runnable(vec![path("gone"), path("old"), path("new")]),
            Some(path("new"))
        );
        assert_eq!(
            newest_runnable(vec![path("new"), path("old")]),
            Some(path("new"))
        );
        // of two written at once, the first
        assert_eq!(
            newest_runnable(vec![path("same"), path("new")]),
            Some(path("same"))
        );
        // a folder, written since, is not a program
        assert_eq!(
            newest_runnable(vec![dir.path().to_path_buf(), path("old")]),
            Some(path("old"))
        );
        assert_eq!(newest_runnable(vec![path("gone")]), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_nobody_may_run_is_not_a_program() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("codex");
        std::fs::write(&file, "").unwrap();
        assert_eq!(newest_runnable(vec![file]), None);
    }

    #[test]
    fn claude_comes_with_the_claude_app_and_the_editor_extension() {
        let (data, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = if cfg!(windows) {
            "claude.exe"
        } else {
            "claude"
        };
        let done = data.path().join("claude-code/2.1.304/aed62990b91e");
        let downloading = data.path().join("claude-code/2.1.308/c17a819afb40");
        let older = data.path().join("claude-code/2.1.200");
        let extensions = home.path().join(".vscode/extensions");
        let extension =
            extensions.join("anthropic.claude-code-2.1.295-win32-x64/resources/native-binary");
        let other = extensions.join("someone.else-1.0.0/resources/native-binary");
        for folder in [&done, &downloading, &older, &extension, &other] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join(file), "").unwrap();
        }
        for install in [&done, &older] {
            std::fs::write(install.join(".verified"), "").unwrap();
        }

        let folders = [
            Path::new("/nowhere").to_path_buf(),
            data.path().to_path_buf(),
        ];
        let mut found = claude_carried(&folders, home.path());
        found.sort();
        let mut expected = vec![extension.join(file)];
        for install in [&done, &older] {
            if cfg!(target_os = "macos") {
                expected.push(install.join("claude.app/Contents/MacOS/claude"));
            }
            expected.push(install.join(file));
        }
        expected.sort();
        assert_eq!(found, expected);
        assert_eq!(
            claude_carried(&[], Path::new("/nowhere")),
            Vec::<PathBuf>::new()
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_codex_app_runs_copies_of_its_codex_out_of_its_package() {
        let bin = tempfile::tempdir().unwrap();
        std::fs::create_dir(bin.path().join("6257d9e8f63c0f2b")).unwrap();
        assert_eq!(
            codex_app_copies(bin.path()),
            [
                bin.path().join("6257d9e8f63c0f2b").join("codex.exe"),
                bin.path().join("codex.exe"),
            ]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_codex_app_keeps_codex_in_its_bundle() {
        let cli = "Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex";
        let programs = codex_app_programs(Path::new("/Users/u"));
        assert_eq!(programs[0], Path::new("/Applications/Codex.app").join(cli));
        assert_eq!(
            programs[1],
            Path::new("/Applications/ChatGPT.app").join(cli)
        );
        assert!(programs.contains(&PathBuf::from(
            "/Users/u/Applications/Codex.app/Contents/Resources/codex"
        )));
    }

    #[cfg(windows)]
    #[test]
    fn windows_finds_an_npm_cmd_shim() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("codex.cmd"), "").unwrap();
        assert_eq!(
            find_in("codex", &[dir.path().to_path_buf()]),
            Some(dir.path().join("codex.cmd"))
        );
    }

    /// Against the real `claude`, opt-in: `cargo test -p pitstop-core
    /// real_claude -- --ignored`. It may open a sign-in tab in the browser;
    /// nothing is signed in, and the login in use must not change.
    #[test]
    #[ignore = "runs the real claude; opens a browser tab"]
    fn real_claude_sign_in_prints_its_address_and_leaves_the_login_in_use_alone() {
        use crate::host::{Host, RealHost};
        use crate::provider::claude_code::ClaudeCode;

        let host = RealHost::new();
        let live_before = std::fs::read(ClaudeCode::credentials_path(&host)).ok();
        let home = dirs::home_dir().unwrap();
        let session = Session::start(ProviderId::ClaudeCode, &home).unwrap();
        let dir = session.dir().to_path_buf();
        assert!(dir.is_dir());

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut seen = session.progress();
        while seen.url.is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(200));
            seen = session.progress();
        }
        println!("claude said:\n{}", session.output());
        let url = seen.url.expect("claude printed no sign-in address");
        assert!(url.starts_with("https://"), "{url}");
        assert!(seen.wants_code);

        drop(session);
        assert!(!dir.exists(), "private directory left behind");
        assert_eq!(
            std::fs::read(ClaudeCode::credentials_path(&host)).ok(),
            live_before,
            "the login in use changed"
        );
        let _ = host.home();
    }

    #[test]
    fn take_login_hands_over_what_the_sign_in_saved() {
        let host = FakeHost::new();
        let dir = Path::new("/tmp/pitstop-signin-3");
        host.put_file(
            dir.join("auth.json"),
            r#"{"tokens":{"access_token":"SECRET"}}"#,
        );
        assert_eq!(
            take_login(&host, ProviderId::Codex, dir).unwrap(),
            br#"{"tokens":{"access_token":"SECRET"}}"#
        );
    }

    // ---- Antigravity in T3 Code

    /// What agy 1.5.25 printed for `acp --login`, its address cut short and
    /// its values made up.
    const AGY_ADDRESS: &str = "https://accounts.google.com/o/oauth2/auth?access_type=offline&client_id=1-x.apps.googleusercontent.com&code_challenge=c&code_challenge_method=S256&prompt=consent&redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code&state=s";

    fn agy_said(address: &str) -> String {
        format!(
            "Open this link in a browser to log in with Google:\n\n  {address}\n\nThen paste the authorization code, or the full URL of the page you land on, and press Enter:\n"
        )
    }

    #[test]
    fn agy_offers_googles_address_and_reads_the_code_once_it_said_it() {
        let p = ProviderId::AntigravityCli;
        assert_eq!(progress(p, "", ""), Progress::default());
        assert_eq!(
            progress(p, &agy_said(AGY_ADDRESS), ""),
            Progress {
                url: Some(AGY_ADDRESS.into()),
                wants_code: true,
                refused_code: false,
            }
        );
        // only Google's address is the sign-in page
        let other = "see https://antigravity.google/docs first\n";
        assert_eq!(progress(p, other, ""), Progress::default());
        assert_eq!(
            progress(p, &format!("{other}{}", agy_said(AGY_ADDRESS)), "")
                .url
                .as_deref(),
            Some(AGY_ADDRESS)
        );
        // a refused code ends agy (exit 1): it is not asked for again
        let refused =
            "\ncouldn't log in: token exchange failed: oauth2: \"invalid_grant\" \"Malformed auth code.\"\n";
        assert!(!progress(p, &agy_said(AGY_ADDRESS), refused).refused_code);
    }

    #[test]
    fn agy_signs_in_as_t3_code_runs_it_with_the_private_directory_as_its_profile() {
        let dir = Path::new("/tmp/pitstop-signin-agy");
        let cmd = command(
            ProviderId::AntigravityCli,
            Path::new("/t3/agy"),
            dir,
            &[PathBuf::from("/bin")],
        );
        assert_eq!(cmd.get_program(), "/t3/agy");
        assert_eq!(
            args(&cmd),
            [
                "acp",
                "--gemini-dir",
                &dir.to_string_lossy(),
                "--app-data-dir",
                "antigravity-acp",
                "--login",
            ]
        );
        assert_eq!(env(&cmd, "GEMINI_HOME"), Some(Some(dir.into())));
        assert_eq!(
            env(&cmd, "AGY_ACP_FORCE_FILE_STORAGE"),
            Some(Some("1".into()))
        );
        assert_eq!(
            env(&cmd, "AGY_CLI_DISABLE_AUTO_UPDATE"),
            Some(Some("true".into()))
        );
        let ssh = env(&cmd, "SSH_CONNECTION");
        match std::env::var_os("SSH_CONNECTION") {
            None => assert_eq!(ssh, Some(Some("127.0.0.1 0 127.0.0.1 0".into()))),
            Some(_) => assert_eq!(ssh, None, "an SSH_CONNECTION already set is kept"),
        }
        assert_eq!(program_name(ProviderId::AntigravityCli), "agy");
    }

    #[test]
    fn an_ssh_connection_already_set_is_kept() {
        assert_eq!(agy_ssh_connection(None), Some("127.0.0.1 0 127.0.0.1 0"));
        assert_eq!(
            agy_ssh_connection(Some("10.0.0.1 22 10.0.0.2 22".as_ref())),
            None
        );
    }

    fn agy_file() -> &'static str {
        if cfg!(windows) {
            "agy.exe"
        } else {
            "agy"
        }
    }

    /// T3 Code's own agy under `home`, release `id`, for `platform`.
    fn t3_agy_at(home: &Path, platform: &str, id: &str) -> PathBuf {
        let root = home.join(".t3/tools/antigravity-acp").join(platform);
        let version = root.join("versions").join(id);
        std::fs::create_dir_all(&version).unwrap();
        std::fs::write(
            root.join("active.json"),
            format!(r#"{{"releaseId":"{id}"}}"#),
        )
        .unwrap();
        let program = version.join(agy_file());
        std::fs::write(&program, "").unwrap();
        program
    }

    #[test]
    fn t3_codes_own_agy_comes_before_one_on_the_search_path() {
        let (home, bin) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(bin.path().join(agy_file()), "").unwrap();
        let search = [bin.path().to_path_buf()];
        let p = ProviderId::AntigravityCli;

        // none of T3 Code's: the one on the search path
        assert_eq!(
            command_in(p, &search, home.path()),
            Some(bin.path().join(agy_file()))
        );
        assert_eq!(command_in(p, &[], home.path()), None);

        // a platform folder without active.json is no install
        std::fs::create_dir_all(
            home.path()
                .join(".t3/tools/antigravity-acp/linux-arm64/versions/x"),
        )
        .unwrap();
        std::fs::write(
            home.path()
                .join(".t3/tools/antigravity-acp/linux-arm64/versions/x")
                .join(agy_file()),
            "",
        )
        .unwrap();
        assert_eq!(
            command_in(p, &search, home.path()),
            Some(bin.path().join(agy_file()))
        );

        let t3 = t3_agy_at(home.path(), "win32-x64", "e1fed5a7");
        assert_eq!(command_in(p, &search, home.path()), Some(t3.clone()));
        assert_eq!(command_in(p, &[], home.path()), Some(t3));
    }

    #[test]
    fn of_two_platform_folders_this_computers_agy_is_the_one_taken() {
        let home = tempfile::tempdir().unwrap();
        // Named to sort ahead of every real platform.
        let other = t3_agy_at(home.path(), "aaa-other", "one");
        assert_eq!(
            command_in(ProviderId::AntigravityCli, &[], home.path()),
            Some(other),
            "the only one there is taken, whatever its platform"
        );
        let ours = t3_agy_at(home.path(), &t3_platform(), "two");
        assert_eq!(
            command_in(ProviderId::AntigravityCli, &[], home.path()),
            Some(ours)
        );
    }

    #[test]
    fn limits_are_read_with_t3_codes_own_agy_first() {
        let home = tempfile::tempdir().unwrap();
        // none of T3 Code's: whatever the search path holds, if anything
        assert_eq!(
            agy_program(home.path()),
            find_in("agy", &search_path(home.path()))
        );
        let t3 = t3_agy_at(home.path(), &t3_platform(), "r1");
        assert_eq!(agy_program(home.path()), Some(t3));
    }

    #[test]
    fn a_release_id_that_leaves_t3_codes_folder_is_not_followed() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".t3/tools/antigravity-acp/win32-x64");
        std::fs::create_dir_all(&root).unwrap();
        // an agy where `..` would lead
        std::fs::write(root.join(agy_file()), "").unwrap();
        for id in ["..", "", "../..", "a/b", "a\\b"] {
            std::fs::write(
                root.join("active.json"),
                serde_json::json!({ "releaseId": id }).to_string(),
            )
            .unwrap();
            assert_eq!(
                command_in(ProviderId::AntigravityCli, &[], home.path()),
                None,
                "{id}"
            );
        }
        std::fs::write(root.join("active.json"), "not json").unwrap();
        assert_eq!(
            command_in(ProviderId::AntigravityCli, &[], home.path()),
            None
        );
    }

    #[test]
    fn take_login_hands_over_the_login_agy_left_in_its_profile() {
        let host = FakeHost::new();
        let dir = Path::new("/tmp/pitstop-signin-agy");
        let login = r#"{"token":{"access_token":"fake","refresh_token":"fake-refresh"},"id_token_email":"a@x.com"}"#;
        host.put_file(
            dir.join("antigravity-acp").join("antigravity-oauth-token"),
            login,
        );
        assert_eq!(
            take_login(&host, ProviderId::AntigravityCli, dir).unwrap(),
            login.as_bytes()
        );
    }
}
