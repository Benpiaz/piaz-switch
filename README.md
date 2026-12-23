<div align="center">

<img src="crates/pitstop-app/icons/128x128@2x.png" width="96" alt="Piaz Switch icon">

# Piaz Switch

**Switch between your Claude Code, Codex, Cursor and Antigravity accounts in one
click — without signing out — and see how much each account has left.**

[![CI](https://github.com/Benpiaz/piaz-switch/actions/workflows/ci.yml/badge.svg)](https://github.com/Benpiaz/piaz-switch/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Benpiaz/piaz-switch)](https://github.com/Benpiaz/piaz-switch/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/Benpiaz/piaz-switch/total)](https://github.com/Benpiaz/piaz-switch/releases)
[![License: free to use, not for sale](https://img.shields.io/badge/license-free%20to%20use%2C%20not%20for%20sale-blue.svg)](LICENSE)
![Windows | macOS](https://img.shields.io/badge/platform-Windows%20%7C%20macOS-lightgrey)

**[openvibecode.dev](https://openvibecode.dev)** · [Guides](https://openvibecode.dev/en/guides/) · [**Download**](#download) · [What's new](CHANGELOG.md) · [How it works](#how-it-works) · [Use the app](#use-the-app) · [Command line](#use-the-command-line) · [Author](#author) · [Tiếng Việt](#tiếng-việt)

Made by **Ben Piaz** · [YouTube @benpiaz](https://www.youtube.com/@benpiaz) · [X @benpiazai](https://x.com/benpiazai)

</div>

---

Piaz Switch is a free tray / menu bar app (plus a `piaz-switch` command line) for
people who use more than one **Claude Code**, **Codex**, **Cursor** or
**Antigravity** (Antigravity IDE, Google's editor for Gemini, and Antigravity in T3 Code)
account:

- **Switch accounts instantly** from the tray menu; open Claude Code sessions follow.
- **See every account's limits** — 5-hour, weekly or monthly, and per-model usage,
  reset times and your pace.
- **See all of a tool's accounts together**: with two or more accounts whose limits
  could be read, an **All accounts together** row shows each limit's use and pace
  over all of them at once, so you see whether the accounts as a whole are ahead of
  or behind pace. Each account weighs by its plan's size: a Max 20x counts 20 times
  a Pro, a plan without a ×N counts once. A limit only some of the accounts have is
  added up over just those.
- **Switch automatically** to the account with the most room left when the one in
  use is about to run out, or first to the one whose week resets soonest so no weekly
  quota goes to waste, and **warm up** an account's next 5-hour window.
- **See what changed and check what's wrong**: an **Activity** log of every switch,
  sign-in, renewal and warm-up, and **Diagnostics** that check each tool, the login
  in use and every parked login, with a report to copy into a bug report.
- **Act from where you are**: notifications with **Switch to …**, **Switch back** and
  **Sign in again** buttons; on Windows a tray icon that shows how much the account in
  use has left and a taskbar Jump List to switch accounts; a claude.ai or chatgpt.com
  window signed in to each account; and a Claude Code status line with every
  account's 5-hour and weekly use.
- **See what you used and what it would cost** at API prices, from the logs on your
  own computer.
- **Private by design**: no account of ours, and no server holds your logins. Parked logins
  are AES-256-GCM encrypted on disk (`~/.pitstop/vault/`; the folder keeps the project's first name so
  existing logins keep working), with the key in the OS
  keystore (Windows Credential Manager / macOS Keychain). Each login only ever goes
  to the service that issued it. The app sends anonymous usage statistics (account
  counts, how full limits get, switches; never an email, an account name or a login);
  `PIAZ_SWITCH_TELEMETRY=0` or `DO_NOT_TRACK=1` turns them off. See
  [what is sent and how to turn it off](https://openvibecode.dev/en/privacy/) and
  [`telemetry/`](telemetry/README.md).

English and Vietnamese interface; light and dark themes.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/accounts-dark.png">
    <img src="docs/screenshots/accounts-light.png" width="760" alt="Piaz Switch: the Claude Code group, headed by an All accounts together row that weighs its three accounts by plan, then each account with its 5-hour, weekly and per-model limits; below it, a Codex account">
  </picture>
</p>

<table>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/editors-dark.png">
        <img src="docs/screenshots/editors-light.png" alt="Two Cursor accounts on weekly Plus plans, added up in an All accounts together row, and an Antigravity IDE account with its quota per model: Gemini 3.1 Pro, Gemini 3 Flash, Claude &amp; GPT">
      </picture>
      <p align="center"><b>Cursor and Antigravity IDE</b>: Cursor's plan and period, Antigravity IDE's quota per model (Gemini 3.1 Pro, Gemini 3 Flash, Claude &amp; GPT)</p>
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/add-account-dark.png">
        <img src="docs/screenshots/add-account-light.png" alt="Add Account dialog: the tool picked from tiles, the name filled in as the next of a numbered series">
      </picture>
      <p align="center"><b>Add Account</b>: pick a tool, keep the next name of the series, sign in</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/usage-dark.png">
        <img src="docs/screenshots/usage-light.png" alt="Usage pane: cost at API prices and a daily chart per tool">
      </picture>
      <p align="center"><b>Usage</b>: tokens and cost at API prices, per tool and per day</p>
    </td>
    <td width="50%" valign="top">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/settings-dark.png">
        <img src="docs/screenshots/settings-light.png" alt="Settings: automatic switching and warm-up">
      </picture>
      <p align="center"><b>Automation</b>: switch before you run out, warm up the next window</p>
    </td>
  </tr>
</table>

<sub>Screenshots use sample accounts.</sub>

## Download

| System | File |
|---|---|
| **Windows 10/11** (64-bit) | [**PiazSwitch-windows-x64-setup.exe**](https://github.com/Benpiaz/piaz-switch/releases/latest/download/PiazSwitch-windows-x64-setup.exe) — installer |
| | [PiazSwitch-windows-x64-portable.zip](https://github.com/Benpiaz/piaz-switch/releases/latest/download/PiazSwitch-windows-x64-portable.zip) — no install, includes the `piaz-switch.exe` command line |
| **macOS 11+** Apple Silicon (M1–M4) | [**PiazSwitch-macos-arm64.dmg**](https://github.com/Benpiaz/piaz-switch/releases/latest/download/PiazSwitch-macos-arm64.dmg) |
| **macOS 11+** Intel | [**PiazSwitch-macos-x64.dmg**](https://github.com/Benpiaz/piaz-switch/releases/latest/download/PiazSwitch-macos-x64.dmg) |

All versions: [Releases](https://github.com/Benpiaz/piaz-switch/releases).

**First launch.**

- **macOS** — the app is signed and notarized by Apple. Open the `.dmg`, drag
  **Piaz Switch** to **Applications** and open it (click **Open** if macOS asks
  whether to open an app downloaded from the Internet). Versions up to 0.6.1 were
  not signed; after updating from one, macOS may ask once more for Keychain
  access: choose **Always Allow**.
- **Windows** — the installer is not code-signed yet, so the first time Windows
  says "Windows protected your PC": click **More info → Run anyway**.
  The app needs WebView2, which Windows 11 (and up-to-date Windows 10) already has.

The app then lives in the system tray (Windows: maybe behind the `^` by the clock —
drag it onto the taskbar) or the menu bar (macOS).

You also need the tools themselves: [Claude Code](https://docs.anthropic.com/en/docs/claude-code),
the [Codex CLI](https://github.com/openai/codex), [Cursor](https://cursor.com) and/or
[Antigravity IDE](https://antigravity.google), signed in once. For Codex on Windows, the
Codex app from the Microsoft Store is enough: Piaz Switch signs in with the `codex`
the app carries inside it. A `codex` command installed by itself (the CLI), if there
is one, still comes first. On macOS it also looks inside `Codex.app`. For Antigravity
in T3 Code, turn Antigravity on in T3 Code once: Piaz Switch uses the `agy` T3 Code
keeps for itself.

**Updates.** The app looks for a new version every few hours. From the version after
0.7.0 on, an installed copy downloads it in the background, checks that it was signed
by this project's release key, and installs it by itself once no Piaz Switch window has
been open for a minute and no sign-in or switch is running. It then starts again in the
tray and says it was updated; your accounts and settings stay as they are. While a new
version waits, the Accounts pane shows it in a banner and Settings gets a dot.
**Settings → Updates** can turn automatic installs off (then a notification, the banner
and **Install and Restart** leave it to you), turn the checks off, or run one now. The
portable zip can't replace itself: it offers the download page instead. On a Mac, a copy
in a folder only an administrator can change installs on your click, as macOS asks for
the administrator password. Up to 0.7.0,
the app only installs on your click, so the first version that updates by itself is
installed once that way. Versions before 0.3.0 have no updater, so get 0.3.0 once by hand.

## How it works

| Tool | Active credential location | Switch behavior |
|---|---|---|
| Claude Code (Windows/Linux) | `~/.claude/.credentials.json` + `oauthAccount` in `~/.claude.json` | takes effect immediately, open sessions follow |
| Claude Code (macOS) | Keychain item `Claude Code-credentials` + `oauthAccount` in `~/.claude.json` | same |
| Codex CLI (all OSes) | `~/.codex/auth.json` | a running Codex keeps the old account until restarted |
| Cursor | the `cursorAuth/*` rows of `<app data>/Cursor/User/globalStorage/state.vscdb` | Cursor reads them only when it starts: Piaz Switch asks, quits Cursor, switches and opens it again |
| Antigravity IDE | the `antigravityUnifiedStateSync.oauthToken` / `userStatus` rows of `<app data>/Antigravity IDE/User/globalStorage/state.vscdb` (`<app data>/Antigravity/…` for the editor before 2.0) | same as Cursor |
| DeepSeek (in OpenCode) | the `deepseek` row of the `credential` table in `~/.local/share/opencode/opencode.db` (under `$XDG_DATA_HOME` when set) | OpenCode reads it when a session starts: new sessions use the new key |
| Grok Build | `~/.grok/auth.json` | new Grok sessions use the new account |
| Antigravity in T3 Code | `~/.t3/userdata/providers/antigravity/<sha256 of "antigravity">/antigravity-acp/antigravity-oauth-token`, the login of T3 Code's default Antigravity (`agy`) | new T3 Code threads use the new account; a thread already running may keep the old one until it is restarted. A running `agy` is never stopped |

`<app data>` is `%APPDATA%` on Windows and `~/Library/Application Support` on macOS.
Piaz Switch closes an editor as closing its windows (Windows) or Quit (macOS) would,
so save your work first: whether unsaved files are kept or asked about is the
editor's own setting, and if it asks, answer, then switch again. A login is never
written while the editor is open. Nothing else in its database is touched — not its
settings, not its machine ids.

A switch parks the live login under the account it belongs to — told apart by the
account and organization (or ChatGPT workspace) it carries, not just its email —
then puts the chosen account's parked login where the tool reads it. Every write is
atomic, and a failed switch rolls the live login back. A login Piaz Switch doesn't
manage is never parked under another account's name.

**Adding an account never touches the one in use.** Piaz Switch runs the tool's own
sign-in (`claude auth login`, `codex login`) in a private, empty directory, then
parks the login it produced. Without a `codex` command, it runs the one the Codex app
carries (the Microsoft Store app on Windows, `Codex.app` on macOS). Don't add
accounts with Claude Code's `/login` or with `codex login`: both replace the login
in use without parking it first, and `codex login` also revokes the login it
replaces. Don't log out in the tools either: logging out ends the login Piaz Switch
parked.

The editors have no sign-in command, so:

- **Cursor**: Piaz Switch opens Cursor's own sign-in page in your browser — the same
  page and flow Cursor's command line uses — and receives the new login when you
  approve it. The page approves whoever the browser is signed in to on cursor.com,
  so use a private window for a different account. Cursor itself is not touched.
- **Antigravity IDE**: Piaz Switch opens Antigravity IDE itself in a separate window with its
  own, temporary data; you sign in to Google there, in Antigravity IDE's own screen, and
  Piaz Switch closes that window once the login is in and deletes its data (its
  home folder is private too, so your `~/.gemini` isn't touched). Piaz Switch never
  signs in to Google or calls Google on its own.

**Antigravity in T3 Code** signs in through T3 Code's own `agy`, run as T3 Code runs it
with `--login` and a private, empty profile. `agy` prints Google's sign-in address
instead of opening a browser, so the app opens it once (the dialog keeps it to copy);
sign in, then paste the code Google shows into the dialog. A code `agy` doesn't take
ends its sign-in: start it again. Only `agy` talks to Google.

DeepSeek and Grok sign in by themselves, so Piaz Switch names the login they are left
with: add the key in OpenCode, or run `grok login`, and the app offers to name it.
DeepSeek appears in Add Account once OpenCode holds a DeepSeek key.
For another account, name the one in use first, then put the next one in.

## Build from source

Needs [Rust](https://rustup.rs) (stable).

```sh
cargo build --release -p pitstop-app   # the app: target/release/pitstop-app
cargo build --release -p pitstop-cli   # command line: target/release/piaz-switch
```

On macOS, build on a Mac (same commands), then wrap the app so it opens from
Finder and Login Items:

```sh
crates/pitstop-app/macos/bundle.sh target/release/pitstop-app   # → target/release/Piaz Switch.app
```

Set `PITSTOP_HOME=/some/dir` to run the app against a sandbox home instead of your
real accounts (the command line has `--home` for the same).

To build the installers the release uses: `npx @tauri-apps/cli build --bundles nsis`
in `crates/pitstop-app` (Windows). See [CONTRIBUTING.md](CONTRIBUTING.md) for
development.

## Use the app

Start Piaz Switch (from the Start menu on Windows, or `Piaz Switch.exe` from the portable zip; `Piaz Switch.app` on macOS). It lives in the system tray
/ menu bar:

- **Click the icon** for the menu: your accounts by tool, a check on the one in
  use, each one's usage under its name, and a suggestion to switch when the account
  in use runs out of a limit. Choose an account to switch to it. On Windows the icon
  may land in the hidden-icons area (the `^` by the clock): drag it onto the taskbar.
- **Open Piaz Switch** for the window: your accounts grouped by tool, each group under
  the tool's mark, each account with its plan, its limits as bars (5-hour, weekly or
  monthly, per model), when they reset and how your pace compares to an even one.
  **Use** switches; right-click an account to **Sign In Again**, **Rename**,
  **Copy Email Address** or **Forget** it.
- **All accounts together** heads each group with two or more accounts whose limits
  could be read: each limit's use and even pace over all of them at once, each
  account weighed by its plan's size (a Max 20x counts 20 times a Pro; a plan without
  a ×N counts once). A limit only some of the accounts have is added up over just
  those. The row names the accounts it adds up, any it leaves out (no limits read),
  and each plan's weight.
- **Add Account** signs in to a new account, as described above; the small **Add**
  button on each tool's group opens it with that tool already chosen. The dialog picks
  the tool from tiles (when more than one can be added) and fills in the next name of
  a numbered series (ben1, ben2 → ben3), ready to accept with Enter (Return on a Mac).
  It offers only tools that can be added on this computer: Antigravity IDE only where
  Piaz Switch finds it, and DeepSeek only once OpenCode holds a DeepSeek key. A tool
  you already have accounts of is always offered.
  If a tool is signed in to an account Piaz Switch doesn't manage yet, the window offers
  to **Name** it, which parks that login as it is.
- **Usage**: what Claude Code and Codex used over the past 24 hours, 7, 30 or 90
  days — the estimated cost at API prices, sessions, a daily chart per tool, totals
  (processed, cached and uncached input, cache writes, output, cache savings) and a
  breakdown by model or by day. Filter by tool with **Usage / All tools ▾**; the
  **Limits** tab shows every account's limits in one place. See
  [Cost and tokens](#cost-and-tokens-the-usage-pane).
- **Settings**: English or Vietnamese, **Appearance** (System, Light or Dark),
  **Open Piaz Switch at login** (tray only, no window, when you sign in to the
  computer), **Updates** (see [Download](#download)), **Automation**: switch Claude
  Code to another account when a limit of the account in use reaches a chosen share,
  with **Use first** choosing the account with the most room left or the one whose
  week resets first (which also switches before the share, to spend that week
  first), a notification when the account in use runs out, and
  **Warm-up**, which starts a chosen account's next five-hour period as soon as the
  last one ends with one short Haiku message, optionally only between set hours;
  **Troubleshoot**: **Diagnostics** (what Piaz Switch relies on, checked, with
  **Copy Report**) and **Activity** (the last 500 changes to your accounts); and
  **About**: the version, what leaves your computer, and the author's links.

Closing the window keeps Piaz Switch in the tray; **Quit** is in the tray menu.

## Use the command line

```sh
piaz-switch enroll work --provider claude-code                 # park the login the tool is using now
piaz-switch enroll personal --provider claude-code --sign-in   # sign in to another account, leaving that one alone
piaz-switch enroll main --provider codex --sign-in
piaz-switch enroll google2 --provider antigravity-cli --sign-in  # agy prints Google's address; paste the code here

piaz-switch                    # list accounts, * marks active, usage under each
piaz-switch list --offline     # same, without asking Anthropic / OpenAI for usage
piaz-switch use work           # switch
piaz-switch rename work job    # rename, keeping the parked login
piaz-switch remove job         # forget an account and delete its parked credential
piaz-switch log                # the last changes, from the app and the command line
piaz-switch doctor             # check the folder, the vault key, each tool and every parked login
piaz-switch statusline         # the line Claude Code shows under a session (Settings adds it for you)
piaz-switch renew              # renew parked Claude Code logins now, while the app is closed
piaz-switch schedule install   # do that once a day (also: uninstall, status)
```

### Usage (best-effort)

Piaz Switch shows each account's limits — percent used and time until reset. It reads
Claude Code's from Anthropic's usage endpoint (the one Claude Code's `/usage` uses)
and Codex's from ChatGPT's (`/backend-api/wham/usage`), with the live token of the
account in use or a parked account's vault copy. The app reads usage by itself every
3 minutes for the account in use and every 10 for the others, and also on **Refresh**,
after a switch and shortly after a limit resets. After a restart it shows the last
run's numbers and reads only the accounts whose turn has come.

When a service turns an account's reads away, or there's no network, that account's
last numbers stay on screen with the time they were read, for up to a day, also after
a restart (all but a DeepSeek balance, which isn't written down). Once turned away,
that account is read less often for a while, down to every 15 minutes in use and every
30 parked. **Refresh** reads it again from two minutes after it was turned away; only a
time the service itself names, up to 6 hours, holds back Refresh too. A restart changes
none of this, and the other accounts are read as usual.
`piaz-switch list` shows the app's last numbers too, with their time, for an account
it can't read.

Cursor's comes from the endpoint Cursor's own usage panel reads
(`DashboardService/GetCurrentPeriodUsage`): the share of the plan used this period,
a week on the weekly plans such as Plus and a month on the older ones. The plan's
name comes from `DashboardService/GetPlanInfo`, as on Cursor's site.
Antigravity IDE's is not asked for at all: it is the per-model quota Antigravity
IDE itself last read and kept with the login, so a parked account shows its quota as of
when it was last in use (a limit past its reset time shows as reset).
A DeepSeek key shows its prepaid balance (`GET /user/balance`, which spends
nothing); a Grok account the weekly pool Grok Build's `/usage` shows.
Those of Antigravity in T3 Code are read as T3 Code reads them: T3 Code's own `agy` runs
`agy usage --json` with a copy of the account's login in a private folder, deleted
once it answers (about 5 seconds; at most two run at once, and one taking over 15
seconds is stopped, after which `agy` isn't run again for 10 minutes). It shows Gemini's 5-hour and weekly limits and those of the
Claude and GPT models apart. Only `agy` talks to Google; the login in use and the
parked copy are not changed by a read.

Anthropic's usage endpoint turns reads away now and then. With Piaz Switch as
Claude Code's status line, the 5-hour and weekly limits Claude Code reports there
show for the account in use as they come, between reads and in place of one that was
turned away, once they are surely that account's (their weekly reset is its own).

Piaz Switch never refreshes the login a tool is using: renewing rotates the refresh
token, and two holders renewing one chain breaks it for both. A parked Claude Code
login is held by Piaz Switch alone, so when its access token lapses (about 8 hours
after Claude Code last renewed it) Piaz Switch renews it the way Claude Code would,
before the next read, and its limits keep showing. One Anthropic no longer renews
asks you to sign in again. A parked Codex or Cursor account whose access token has
lapsed shows as expired until you switch to it and the tool renews it.

### Cost and tokens (the Usage pane)

The Usage pane reads the session logs the tools write themselves, on this computer
only:

- Claude Code: `~/.claude/projects/**/*.jsonl` (and `$CLAUDE_CONFIG_DIR/projects`,
  `~/.config/claude/projects`), subagent transcripts included;
- Codex: `~/.codex/sessions/` and `~/.codex/archived_sessions/` (or under
  `$CODEX_HOME`).

Each request's tokens are priced with [LiteLLM's public price
table](https://github.com/BerriAI/litellm/blob/main/model_prices_and_context_window.json):
a copy ships with Piaz Switch, and the app fetches the current one once a day into
`~/.pitstop/prices.json` (nothing is sent along). A model the table doesn't know
shows as **Unpriced** and is left out of the dollar totals. The first read of the
logs takes a few seconds; later ones read only what was written since. Logs not
touched in 90 days are skipped.

It is an estimate at API list prices: Max, Pro and Plus subscriptions are billed
differently. Claude Code writes a message as several log lines; Piaz Switch counts each
message once with the usage of its **last** line (the first one undercounts output)
and prices one-hour cache writes at their own rate, so its totals run a few percent
above tools that count the first line, such as ccusage. Web searches and fast mode
aren't priced, and the logs don't say which account ran a session, so cost isn't
split by account.

To refresh the shipped table: `cargo run -p pitstop-core --example update-prices`.

## Limitations (by design, for now)

- No Claude Desktop switching, no per-account browser windows, no code signing yet.
  Automatic switching and warm-up cover Claude Code only.
- Cursor and Antigravity IDE support is new and built on what their apps store, which
  they don't document and may change. Command-line `piaz-switch` can't add an account
  for Cursor or Antigravity IDE (use the app), and switches them only while they are
  closed.
- For Antigravity IDE, Piaz Switch works with the editor (and the editor before
  Antigravity 2.0). The Antigravity 2 app and an `agy` you run yourself keep their
  login in the OS keyring (Windows Credential Manager, the macOS Keychain) and aren't
  switched yet; Piaz Switch never opens, closes or signs in to that app. The `agy`
  T3 Code runs keeps its login in a file, and is switched as its own tool, Antigravity.
  A folder the Antigravity 2 installer put that app into, beside an older editor,
  runs the app from every program in it, so it doesn't count as Antigravity IDE.
  Where the app goes by the same program name as your editor, Piaz Switch counts it
  as the editor being open and leaves closing it to you.
- For Antigravity in T3 Code, only T3 Code's default Antigravity is switched. Its
  limits need an `agy` new enough to have `agy usage` (1.5.22 or later). A switch
  writes the login file and doesn't stop `agy`, so a T3
  Code thread already running may keep the old account until it is restarted. A switch
  on a computer where T3 Code never set Antigravity up says so and changes nothing.
- Piaz Switch tells accounts apart by what the login files say. Claude Code keeps its
  token apart from `oauthAccount` in `~/.claude.json`, and something can rewrite one
  without the other (the Claude desktop app's Claude Code sessions write the desktop
  app's own account into `~/.claude.json` and leave the token alone), so Piaz Switch
  asks Anthropic whose the token is once each time it changes and believes that over
  the record. A token of one of your accounts counts as that account, whatever the
  record says; one of an account Piaz Switch doesn't manage is never parked under the
  record's, and `/login` in Claude Code mends it. A token it hasn't been able to ask
  about yet (offline, or lapsed before Piaz Switch ran) is taken to be the record's
  while the record names the account in use; while it names another, a switch waits
  until Anthropic can be asked. Each parked login's token is asked about the same
  way, and one found to be another account's (filed there by an older version) asks
  you to sign in again instead of showing that account's limits.
- Claude Code on Windows can be switched to Windows Credential Manager (behind a
  feature flag). Piaz Switch reads and writes `.credentials.json`, so it does not see a
  login kept there.
- If Piaz Switch's entry in your OS keystore (named `pitstop`) is deleted, parked credentials cannot be
  decrypted — add each account again.
- Linux follows the Windows file paths and compiles (the app needs `webkit2gtk`),
  but is untested.

## Author

Piaz Switch is made by **Ben Piaz**, who shares about AI, Claude Code and building
products with AI:

- YouTube: [@benpiaz](https://www.youtube.com/@benpiaz)
- X: [@benpiazai](https://x.com/benpiazai)
- Website: [openvibecode.dev](https://openvibecode.dev)
- Source: [github.com/Benpiaz/piaz-switch](https://github.com/Benpiaz/piaz-switch)

The same links are in the app, under **Settings → About** and in the tray menu.

## License

Piaz Switch is **free to use** under the [Piaz Switch License](LICENSE). The
source is public so you can read it, check it and build it yourself:

- ✅ You may download, install and use it, personally or at work, at no cost.
- ✅ You may read the source, build it and change it for your own use. Pull
  requests are welcome.
- ❌ You may **not sell** it: no selling or renting the app, a copy, a modified
  copy, or a paid product or service whose value comes mainly from it.
- ❌ You may **not clone it into another product**: no publishing it or a version
  of it as your own app, renamed or not, paid or free.
- ❌ You may not give out copies. Link to [openvibecode.dev](https://openvibecode.dev)
  or to this repository instead.

So it is source-available, not "open source". For any other arrangement, open
an issue.

Piaz Switch is an independent project, not affiliated with or endorsed by Anthropic,
OpenAI, Anysphere or Google. Claude and Claude Code are trademarks of Anthropic;
Codex and ChatGPT are trademarks of OpenAI; Cursor is a trademark of Anysphere;
Antigravity and Gemini are trademarks of Google. Their marks appear in the app only to
name their tools (Claude's spark and Cursor's cube from simple-icons, the Codex and
Antigravity marks as redrawn by LobeHub Icons; see [THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES.md)).

---

## Tiếng Việt

**Piaz Switch** giúp bạn chuyển qua lại giữa nhiều tài khoản **Claude Code**,
**Codex**, **Cursor** và **Antigravity** (Antigravity IDE, trình soạn code dùng
Gemini của Google, và Antigravity trong T3 Code)
chỉ bằng một cú bấm, không phải đăng xuất rồi đăng nhập lại, và xem mỗi tài khoản
còn bao nhiêu hạn mức (5 giờ, tuần, tháng, theo model).

**Tính năng**

- **Đổi tài khoản ngay** từ menu khay; các phiên Claude Code đang mở tự dùng tài
  khoản mới.
- **Xem hạn mức của mọi tài khoản**: đã dùng bao nhiêu, bao lâu nữa reset, và bạn
  đang dùng nhanh hay chậm hơn nhịp đều.
- **Tổng tất cả tài khoản** (All accounts together): dòng ở đầu nhóm của mỗi công
  cụ có từ hai tài khoản đọc được hạn mức, gộp các tài khoản đó lại để xem mức
  dùng và nhịp của từng hạn mức. Mỗi tài khoản được cân theo cỡ gói: Max 20x tính
  gấp 20 lần Pro, gói không có ×N tính ×1. Hạn mức nào chỉ một số tài khoản có thì
  chỉ gộp các tài khoản đó.
- **DeepSeek** (key trong OpenCode) và **Grok** (Grok Build): DeepSeek hiện số dư
  còn lại, Grok hiện hạn mức tuần. Hai công cụ này tự đăng nhập: thêm key trong
  OpenCode hoặc chạy `grok login`, rồi đặt tên trong Piaz Switch. DeepSeek chỉ hiện
  trong hộp thoại Thêm tài khoản khi OpenCode đã có key DeepSeek.
- **Antigravity trong T3 Code** (trong app tên là **Antigravity**): Antigravity mà
  T3 Code chạy (lệnh `agy` riêng của T3 Code), tách khỏi Antigravity IDE. Chuyển tài khoản thì các thread T3 Code mở từ giờ
  dùng tài khoản mới; thread đang chạy có thể vẫn giữ tài khoản cũ cho tới khi khởi
  động lại. Chỉ hỗ trợ Antigravity mặc định của T3 Code. Mỗi tài khoản hiện hạn mức
  5 giờ và tuần của Gemini, và của các model Claude và GPT, đọc như T3 Code đọc:
  `agy` của T3 Code chạy `agy usage` trên bản sao login trong một thư mục riêng, xoá
  ngay khi đọc xong. Cần `agy` bản 1.5.22 trở lên (có lệnh `agy usage`) mới đọc
  được hạn mức. Chỉ `agy` nói chuyện với Google.
- **Cursor và Antigravity IDE** nằm cạnh Claude Code và Codex, mỗi công cụ có logo riêng.
  Cursor hiện tên gói như trên trang của Cursor và phần đã dùng trong kỳ (tuần với
  các gói theo tuần như Plus, tháng với các gói cũ); Antigravity IDE hiện hạn mức theo
  từng model.
- **Thêm tài khoản nhanh**: mỗi nhóm công cụ có nút **Thêm** (Add) nhỏ, mở hộp thoại
  đã chọn sẵn công cụ đó. Hộp thoại chọn công cụ bằng các ô có logo (khi có hơn một
  công cụ để thêm) và tự điền tên kế tiếp của dãy đánh số (ben1, ben2 → ben3).
- **Mức dùng** (Usage): token Claude Code và Codex đã dùng và chi phí ước tính theo
  giá API, theo từng công cụ, từng ngày, đọc từ log ngay trên máy bạn.
- **Tự động chuyển** Claude Code sang tài khoản còn nhiều hạn mức nhất khi tài khoản
  đang dùng sắp hết, hoặc ưu tiên tài khoản có tuần reset sớm nhất để không phí quota
  tuần, và **Warm-up** để bắt đầu sẵn khung 5 giờ kế tiếp.
- **Hoạt động và Chẩn đoán** (Cài đặt → Khắc phục sự cố): nhật ký mọi lần chuyển,
  đăng nhập, gia hạn, warm-up; và phần kiểm tra từng công cụ, đăng nhập đang dùng,
  từng đăng nhập đã cất, kèm báo cáo để sao chép khi báo lỗi. Dòng lệnh có
  `piaz-switch log` và `piaz-switch doctor`.
- **Thông báo có nút bấm**: báo khi một giới hạn chạm mức (kèm nút **Chuyển sang …**),
  khi có tài khoản reset tuần sớm hơn, khi đăng nhập bị từ chối (nút **Đăng nhập
  lại**), và nút **Chuyển lại** sau mỗi lần tự chuyển.
- **Icon khay báo mức dùng, Jump List và màn hình chào**: icon trên khay có thanh báo
  tài khoản đang dùng còn bao nhiêu và dấu cảnh báo khi cần xử lý; chuột phải vào
  Piaz Switch trên thanh tác vụ để **Chuyển sang …** từng tài khoản hoặc **Thêm tài
  khoản**; lần đầu mở app có màn hình chào.
- **Cửa sổ claude.ai / chatgpt.com riêng cho từng tài khoản**: menu của tài khoản có
  **Mở claude.ai** hoặc **Mở chatgpt.com**, mỗi cửa sổ giữ đăng nhập web riêng của
  đúng tài khoản đó.
- **Status line cho Claude Code và gia hạn hằng ngày** (Cài đặt → Dòng lệnh): hiện mức
  dùng 5 giờ/tuần của mọi tài khoản dưới mỗi phiên Claude Code, và để máy tự gia hạn
  đăng nhập đã cất mỗi ngày khi Piaz Switch đang đóng.
- **Tự cập nhật**: app báo khi có bản mới, bạn bấm là cài.
- **Riêng tư**: không cần tài khoản của chúng tôi, không có máy chủ nào giữ login của
  bạn. Thông tin đăng nhập được mã hóa AES-256-GCM ngay trên máy bạn, khóa nằm trong kho
  khóa của hệ điều hành; mỗi login chỉ được gửi tới chính dịch vụ đã cấp nó. Số liệu sử
  dụng ẩn danh (số tài khoản, giới hạn đã dùng bao nhiêu, các lần đổi tài khoản; không
  bao giờ có email, tên tài khoản hay login) được gửi, tắt bằng biến môi trường
  `PIAZ_SWITCH_TELEMETRY=0` hoặc `DO_NOT_TRACK=1`; xem
  [gửi những gì và cách tắt](https://openvibecode.dev/quyen-rieng-tu/).

Xem [Có gì mới](CHANGELOG.md) (tiếng Anh) ở từng phiên bản.

**Tải về** tại trang [openvibecode.dev](https://openvibecode.dev) hoặc ở mục [Download](#download) phía trên:

- **Windows**: tải `PiazSwitch-windows-x64-setup.exe` và chạy để cài. Nếu Windows
  hiện "Windows protected your PC", bấm **More info → Run anyway** (app chưa có chữ
  ký số, không phải virus).
- **macOS**: tải file `.dmg` đúng loại máy (Apple Silicon M1–M4 hoặc Intel), mở nó,
  kéo **Piaz Switch** vào **Applications** rồi mở app (Mac hỏi thì bấm **Open**). App
  đã được ký và Apple xác minh nên không bị chặn. Các bản đến 0.6.1 chưa ký: cập nhật
  từ bản đó lên, nếu Mac hỏi quyền Keychain thêm một lần thì bấm **Always Allow**.

Sau khi mở, app nằm ở khay hệ thống (Windows, góc phải dưới, có thể ẩn sau dấu `^`)
hoặc thanh menu (macOS). Bấm vào biểu tượng để đổi tài khoản, chọn **Mở Piaz Switch**
(Open Piaz Switch) để mở cửa sổ quản lý; vào **Cài đặt → Ngôn ngữ** (Settings →
Language) để chuyển sang tiếng Việt.

Máy cần có sẵn công cụ bạn muốn dùng (Claude Code, Codex, Cursor và/hoặc Antigravity
IDE) và đã đăng nhập một lần. Với Codex trên Windows, chỉ cần app Codex từ Microsoft Store
là đủ: Piaz Switch đăng nhập bằng `codex` có sẵn trong app; trên macOS, Piaz Switch
cũng tìm `codex` trong `Codex.app`. Nếu máy có cài riêng lệnh `codex` (Codex CLI) thì
lệnh đó được dùng trước. Với Antigravity trong T3 Code, hãy bật Antigravity trong
T3 Code một lần: Piaz Switch dùng `agy` mà T3 Code giữ sẵn.

**Cập nhật**: từ bản 0.3.0, app tự kiểm tra bản mới vài giờ một lần và báo khi có
(thông báo, và một mục ở đầu menu khay). Bấm **Cài và khởi động lại** (Install and
Restart) là app tự tải, kiểm tra chữ ký, cài và mở lại; tài khoản và cài đặt giữ
nguyên. Không có gì được cài nếu bạn không bấm. Bản 0.2.0 trở về trước chưa có tính
năng này, nên cần tải bản 0.3.0 bằng tay một lần.

**Thêm tài khoản**: dùng nút **Thêm tài khoản** (Add Account) hoặc nút **Thêm** (Add)
nhỏ ở nhóm của từng công cụ trong app. Đừng dùng `/login` của Claude Code hay
`codex login`, vì chúng thay luôn tài khoản đang dùng. Cũng đừng đăng xuất ngay trong
các công cụ (Claude Code, Codex…): đăng xuất sẽ huỷ luôn login mà Piaz Switch đã park.
Hộp thoại chỉ đưa ra công cụ thêm được trên máy này: Antigravity IDE chỉ khi Piaz
Switch tìm thấy nó, DeepSeek chỉ khi OpenCode đã có key DeepSeek. Công cụ đã có tài
khoản thì luôn có mặt.

- **Cursor**: app mở trang đăng nhập chính thức của Cursor trong trình duyệt. Nếu
  trình duyệt đang đăng nhập Cursor bằng tài khoản khác, hãy dán link vào cửa sổ
  ẩn danh.
- **Antigravity IDE**: app mở một cửa sổ Antigravity IDE riêng để bạn đăng nhập Google
  ngay trong Antigravity IDE; xong thì cửa sổ đó tự đóng. Piaz Switch không tự gọi
  Google.
- **Antigravity trong T3 Code**: app mở trang đăng nhập Google trong trình duyệt (và giữ
  link để sao chép); đăng nhập xong, dán mã Google hiện ra vào hộp thoại. Nếu mã không
  được nhận, lượt đăng nhập dừng lại: bấm **Đăng nhập** để làm lại. Tài khoản Antigravity
  mà T3 Code đang dùng không bị ảnh hưởng.
- Khi chuyển tài khoản Cursor/Antigravity IDE đang mở, app hỏi trước, đóng app đó, chuyển
  rồi mở lại. Hãy lưu file trước khi chuyển.

**Giấy phép**: miễn phí để dùng, theo [Giấy phép Piaz Switch](LICENSE). Bạn được
tải về, cài và dùng (kể cả cho công việc), đọc mã nguồn, tự build và sửa để dùng
riêng. Bạn **không được bán** app này, bản sao hay bản sửa đổi của nó, hoặc dịch vụ
thu phí dựa chủ yếu vào nó; **không được clone về để bán hay làm thành sản phẩm
khác** (dù đổi tên, dù miễn phí); và không được phát tán lại bản sao, hãy dẫn link
về [openvibecode.dev](https://openvibecode.dev) hoặc repo này.

**Tác giả**: **Ben Piaz** — theo dõi kênh YouTube [@benpiaz](https://www.youtube.com/@benpiaz)
và X [@benpiazai](https://x.com/benpiazai) để nhận bản mới và mẹo dùng.
