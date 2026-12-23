# Anonymous usage statistics

Piaz Switch sends anonymous usage statistics **unless they are turned off** (the
environment, `~/.pitstop/app.json`, or a machine policy). The window shows nothing
about them: no prompt and no switch. This folder holds the contract: [`schema.json`](schema.json), the one list of
every event, every field of it and what each field may be. Three things read it, so
they never disagree:

- **the app** (`crates/pitstop-core/src/telemetry/`, compiled in with `include_str!`):
  it drops a field the list doesn't have and refuses an event it doesn't have;
- **the server** (`site/worker/telemetry.js`, the openvibecode.dev Worker): it refuses
  an unknown event, an unknown field, a value out of range or a time too far from now;
- **the privacy page** (`/quyen-rieng-tu/`, `/en/privacy/`), whose table of events is
  built from it (`site/build.mjs`, `eventsTable`).

## The rules

- **On unless turned off.** `telemetry` in `~/.pitstop/app.json` is unset (on)
  unless someone writes `false` there by hand; an `app.json` that can't be read or
  parsed counts as off. The privacy page and the README say what is sent and how to
  turn it off. The first event makes the ID and nothing is sent for the first 10
  minutes (`FIRST_SEND_DELAY`), so someone who reads the privacy page first can turn
  it off before anything leaves. Once off, nothing new is kept and whatever was
  waiting is dropped at the next round.
- **Off over the setting, never on.** A build without an address or made to work on
  the app (`cargo build`, unless `PIAZ_SWITCH_TELEMETRY_DEV=1`), the environment
  (`PIAZ_SWITCH_TELEMETRY=0`, `DO_NOT_TRACK=1`, or a CI machine unless
  `PIAZ_SWITCH_TELEMETRY=1`), and a policy file for the machine
  (`%ProgramData%\PiazSwitch\policy.json`, `/Library/Application Support/PiazSwitch/policy.json`,
  `/etc/piaz-switch/policy.json` with `{"telemetry": false}`) each turn it off
  (`policy.rs`).
- **A random ID, hashed.** The ID is a random UUID made with the first event, in
  `~/.pitstop/telemetry/install-id`. Batches carry
  `sha256("piaz-switch-telemetry-v1:" + id)`; the raw ID only leaves the computer to
  ask the server to delete what it holds.
- **No names.** An account is a slot (1, 2, 3…) kept in `~/.pitstop/telemetry/state.json`;
  its name never leaves the computer. No field is free text: every string has an
  `enum` or a strict `format`. The names in `banned` can never be a field (a test
  checks).
- **Rounded.** `ts` is the hour, UTC. Usage is to the nearest 5% (100 only once
  reached), how far into a period a limit ran out to the nearest 10%, account counts
  are ranges.
- **No extra requests.** Quota events come from the usage reads the app already makes
  (`telemetry::after_read`, once a pass over the accounts is over); switches,
  additions, renewals and warm-ups from the activity log (`app::log`). Nothing is
  asked of Anthropic, OpenAI or Cursor for statistics.
- **Kept away from logins.** `crates/pitstop-core/src/telemetry/audit.rs` fails if
  the statistics code mentions the vault, a keychain, a token or the network calls
  made with a login.

## What the file holds

| Key | What |
|---|---|
| `schemaVersion` | The contract's version; a batch says which one it was made under (`schema`). |
| `formats` | The strict patterns of the string formats. The app writes each one out by hand (`contract.rs`, `format_fits`); `formatExamples` holds both to the same answers. |
| `batch` | The request body: `{ schema, install, events }`, at most 100 events. |
| `envelope` | The fields every event has, filled by the app: `id`, `event`, `ts`, `app`, `channel`, `os`, `osMajor`, `arch`, `lang`. |
| `enums` | Named lists of values a field's `enum` can point to. |
| `events` | Each event: `when` it is sent (vi and en, shown on the privacy page) and its `fields`, or the name of the event whose fields it shares. |
| `banned` | Names no event may have as a field. |
| `examples` | One valid event of each kind; the Rust and the Worker tests check every one. |

A field spec: `type` (`string`, `integer`, `boolean`), then `enum` or `format` for a
string, `min`/`max`/`step` for an integer, and `required` or `nullable`.

## Adding or changing an event

1. Edit `schema.json`: the event under `events`, with its `when` in both languages and
   its fields; a string field needs an `enum` or a `format`. Add its example under
   `examples`.
2. Bump `schemaVersion`.
3. Make the app send it (`crates/pitstop-core/src/telemetry/`, or the app's
   `src/telemetry.rs`), and run `cargo test -p pitstop-core telemetry` and
   `cd site && node --test`.
4. Deploy the Worker (`cd site && npx wrangler deploy`) **before** releasing an app
   that sends the new event: an older server refuses it.

## The server

`site/worker/` is the openvibecode.dev Worker's code; it runs only for `/api/*`, every
other path is a static page as before.

| Route | What |
|---|---|
| `POST /api/telemetry/v1/events` | A batch. `200 {accepted, rejected, dropped}`; `400` a malformed batch, `413` over 256 KiB, `410` an install whose data was deleted. At most 5,000 events per install per day are kept. |
| `POST /api/telemetry/v1/delete` | `{install: <raw ID>}`: deletes that install's events and refuses its old queue. Always `200`. |
| `GET /api/telemetry/admin` | Ben's dashboard; it asks for `ADMIN_TOKEN`. |
| `GET /api/telemetry/v1/admin?days=1\|7\|30\|90&channel=release\|dev` | The dashboard's numbers, with `Authorization: Bearer <ADMIN_TOKEN>`. Totals over installs only. |

Events are stored in the D1 database `piaz-switch-telemetry`
(`site/worker/migrations/`). No IP address, header or user agent is stored; the address is only the key
Cloudflare's per-minute rate limit counts requests under: 20 batches, 5 deletes
and 30 dashboard reads a minute per address (`ratelimits` in
`site/wrangler.jsonc`). Past it the answer is `429`, and the app keeps its batch
and tries again later.
A daily cron deletes events older than 180 days.

- New migration: `cd site && npx wrangler d1 migrations apply piaz-switch-telemetry --remote`.
- The dashboard's token: `npx wrangler secret put ADMIN_TOKEN`.
- Query by hand: `npx wrangler d1 execute piaz-switch-telemetry --remote --command "SELECT event, count(*) FROM events GROUP BY 1"`.

## Trying it end to end

```sh
cd site
npx wrangler d1 migrations apply piaz-switch-telemetry --local
echo ADMIN_TOKEN=local > .dev.vars
npx wrangler dev                      # http://127.0.0.1:8787
# in another terminal, from the repository root:
PIAZ_SWITCH_TELEMETRY_URL=http://127.0.0.1:8787/api/telemetry \
  cargo test -p pitstop-core -- --ignored sends_to_a_real_server
```

A build of the app made with `cargo build` sends to the same address with
`PIAZ_SWITCH_TELEMETRY_DEV=1` and `PIAZ_SWITCH_TELEMETRY_URL` set; its events say
`"channel": "dev"`, which the dashboard leaves out unless asked.
