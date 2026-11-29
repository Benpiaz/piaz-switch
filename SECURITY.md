# Security

Piaz Switch handles sign-in tokens for Claude Code and Codex, so security reports
are taken seriously.

## Reporting a vulnerability

Please **do not open a public issue**. Report it privately through
[GitHub's security advisories](https://github.com/Benpiaz/piaz-switch/security/advisories/new)
with the steps to reproduce and the version affected. You will get an answer
within a few days, and credit in the release notes if you want it.

Never include real tokens or credential files in a report.

## What Piaz Switch does with your logins

- Parked logins are encrypted with AES-256-GCM in `~/.pitstop/vault/`; the key is
  kept in Windows Credential Manager or the macOS Keychain.
- A login is only ever sent to the service that issued it (Anthropic, OpenAI or
  Cursor), to read that account's usage. No Piaz Switch server ever receives a login.
- The other requests are a daily download of LiteLLM's public price table, and,
  with Updates on, a look at the latest release on GitHub; nothing is sent with them.
- Anonymous usage statistics go to `https://openvibecode.dev/api/telemetry` unless
  they are turned off (`PIAZ_SWITCH_TELEMETRY=0`, `DO_NOT_TRACK=1`,
  `"telemetry": false` in `~/.pitstop/app.json`, or a machine policy file). They are built from the closed list in
  [`telemetry/schema.json`](telemetry/schema.json), carry a hashed random ID, and
  never include a login, a token, an email or an account's name. The code that makes
  them is checked by a test never to reach the vault, a keychain or a login
  (`crates/pitstop-core/src/telemetry/audit.rs`). See
  [telemetry/README.md](telemetry/README.md).

## Supported versions

Only the latest release gets fixes.
