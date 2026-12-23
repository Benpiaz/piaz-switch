# Contributing

Thanks for helping. Bug reports, ideas and pull requests are welcome — in English
or Vietnamese.

By contributing you agree to section 4 of this project's [license](LICENSE): you
keep your copyright, and the project's owner may use, change, publish and license
your contribution as part of Piaz Switch. The license lets you copy and change the
source to prepare a pull request, not to publish a version of your own.

## Reporting a bug

Open an [issue](https://github.com/Benpiaz/piaz-switch/issues/new/choose) with your
OS, the app version (Settings), which tool (Claude Code / Codex) and what you
expected. **Never paste tokens, `.credentials.json`, `auth.json` or anything from
`~/.pitstop/vault/`.** Security problems go through [SECURITY.md](SECURITY.md)
instead.

## Development

Layout:

| Crate | What |
|---|---|
| `crates/pitstop-core` | accounts, vault, switching, usage, the Usage pane's log reader |
| `crates/pitstop-cli` | the `piaz-switch` command line |
| `crates/pitstop-app` | the Tauri 2 app (tray + window); UI in `ui/` |

```sh
cargo build -p pitstop-app
PITSTOP_HOME=/tmp/sandbox cargo run -p pitstop-app   # against a sandbox, not your real accounts
```

The window's CSS is Tailwind v4: edit `crates/pitstop-app/ui-src/app.css`, then run
`npm install && npm run build` in `crates/pitstop-app/ui-src`; commit the built
`ui/app.css` too. Dark-theme rules use `:root[data-theme="dark"]`.

Before opening a pull request, run what CI runs:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
node --test "crates/pitstop-app/ui-test/*.test.mjs"   # Node 22 or later
```

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/)
(`feat(app): …`, `fix(core): …`), and user-visible changes get a line in
[CHANGELOG.md](CHANGELOG.md).

## Releasing

Bump `version` in the root `Cargo.toml` (the app takes its version from there),
date the section in `CHANGELOG.md`, then push a tag `vX.Y.Z`. The Release workflow
builds the Windows installer and portable zip, the macOS `.dmg`s, and publishes
them with the changelog section as notes.

It also signs what the updater installs (the Windows setup and a
`PiazSwitch-macos-*.app.tar.gz` per Mac) and publishes `latest.json`, which the
apps already out there read from `releases/latest/download/latest.json`. Signing
needs two repository secrets, `TAURI_SIGNING_PRIVATE_KEY` (the key file's content)
and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. The matching public key is
`plugins.updater.pubkey` in `crates/pitstop-app/tauri.conf.json`. Keep the private
key backed up: without it no installed app accepts another update, and a new key
means everyone downloads the next version by hand. Without the secrets the release
still builds, with a warning, but offers no update.

The Mac builds are signed with a Developer ID certificate and notarized by Apple,
so macOS opens them without a warning. That takes six more secrets, and a release
without any of them stops at *Mac signing certificate*:

- `APPLE_CERTIFICATE`: the Developer ID Application certificate with its private
  key, as a `.p12`, base64 on one line (`openssl base64 -A -in developer-id.p12`).
- `APPLE_CERTIFICATE_PASSWORD`: the `.p12`'s password.
- `APPLE_SIGNING_IDENTITY`: the certificate's name,
  `Developer ID Application: <name> (<team ID>)`.
- `APPLE_TEAM_ID`: the 10-character team ID.
- `APPLE_ID` and `APPLE_PASSWORD`: the Apple ID that notarizes, and an
  app-specific password made for it at account.apple.com (not its real password).

The certificate expires: renew it before then, from the same private key, and set
the first two secrets again. Builds already notarized keep opening after it expires.

## macOS checklist (first run on a Mac)

- [ ] `cargo test --workspace` — includes Unix-only file-permission tests
- [ ] `cargo test -p pitstop-core real_claude -- --ignored` — the private sign-in
      prints its address and leaves the login in use alone
- [ ] `Piaz Switch.app` appears in the menu bar with no Dock icon; the Dock icon
      shows only while its window is open
- [ ] The menu lists accounts with usage; choosing one swaps the Keychain item and
      `~/.claude.json#oauthAccount`
- [ ] **Add Account** for Claude Code: the browser sign-in works, the new account is
      parked, and the Keychain item `Claude Code-credentials-<hash>` it created is gone
- [ ] **Open Piaz Switch at login** adds a LaunchAgent and starts the app in the menu bar
