// The statistics endpoint against a real SQLite database standing in for D1,
// and the contract against its own examples. Run with `node --test` in site/.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";

import schema from "../../telemetry/schema.json" with { type: "json" };
import { DAILY_CAP, fieldsOf, fits, handle, installKey, refusal, sweep, withinLimit } from "./telemetry.js";
import { summary } from "./admin.js";

/** The part of D1's API the Worker uses, over node:sqlite. */
class Statement {
  constructor(db, sql, params = []) {
    this.db = db;
    this.sql = sql;
    this.params = params;
  }
  bind(...params) {
    return new Statement(this.db, this.sql, params);
  }
  runSync() {
    const r = this.db.prepare(this.sql).run(...this.params);
    return { success: true, meta: { changes: Number(r.changes) } };
  }
  async run() {
    return this.runSync();
  }
  async all() {
    return { success: true, results: this.db.prepare(this.sql).all(...this.params).map((row) => ({ ...row })) };
  }
  async first(column) {
    const row = this.db.prepare(this.sql).get(...this.params);
    if (!row) return null;
    return column ? row[column] : { ...row };
  }
}

function d1() {
  const db = new DatabaseSync(":memory:");
  db.exec(readFileSync(new URL("./migrations/0001_telemetry.sql", import.meta.url), "utf8"));
  return {
    raw: db,
    prepare: (sql) => new Statement(db, sql),
    async batch(statements) {
      db.exec("BEGIN");
      try {
        const out = statements.map((s) => s.runSync());
        db.exec("COMMIT");
        return out;
      } catch (error) {
        db.exec("ROLLBACK");
        throw error;
      }
    },
  };
}

const NOW = Date.parse("2026-11-28T05:30:00Z");
const ID = "0b9d8c3e-5a7f-4c21-8e43-1d2f3a4b5c6d";
const env = (db) => ({ TELEMETRY_DB: db, ADMIN_TOKEN: "secret-token" });
const example = (name) => structuredClone(schema.examples.find((e) => e.event === name));

async function post(db, path, body) {
  const request = new Request(`https://openvibecode.dev/api/telemetry${path}`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: typeof body === "string" ? body : JSON.stringify(body),
  });
  return handle(request, env(db));
}

async function batch(events, install) {
  return { schema: schema.schemaVersion, install: install || (await installKey(ID)), events };
}

// The examples are dated 2026-11-28/29; the endpoint takes events from the last 30 days.
const realNow = Date.now;
Date.now = () => NOW;
test.after(() => {
  Date.now = realNow;
});

test("every example in the contract passes, and every format matches its examples", () => {
  for (const event of schema.examples) assert.equal(refusal(event), null, event.event);
  for (const [format, { valid, invalid }] of Object.entries(schema.formatExamples)) {
    const pattern = new RegExp(schema.formats[format]);
    for (const v of valid) assert.ok(pattern.test(v), `${format}: ${v}`);
    for (const v of invalid) assert.ok(!pattern.test(v), `${format}: ${v}`);
  }
});

test("an unknown event, an unknown field or a value out of range is refused", () => {
  const snapshot = example("quota.snapshot");
  assert.equal(refusal({ ...snapshot, email: "ben@x.com" }), "unknown_field:email");
  assert.equal(refusal({ ...snapshot, fiveHour: 47 }), "bad:fiveHour");
  assert.equal(refusal({ ...snapshot, provider: "github" }), "bad:provider");
  assert.equal(refusal({ ...snapshot, event: "account.hacked" }), "unknown_event");
  const { slot, ...noSlot } = snapshot;
  assert.equal(refusal(noSlot), "missing:slot");
  assert.equal(refusal({ ...snapshot, ts: "2026-11-28T05:12:00Z" }), "bad:ts");
  assert.ok(fits({ type: "integer", min: 0, max: 100, step: 5 }, 45));
  // A field named like an object's own property is still unknown.
  for (const name of ["toString", "constructor", "__proto__", "hasOwnProperty"]) {
    const event = JSON.parse(JSON.stringify(snapshot).replace(/^\{/, `{"${name}":"ben@example.com",`));
    assert.equal(refusal(event), `unknown_field:${name}`, name);
    assert.equal(refusal({ ...snapshot, event: name }), "unknown_event", name);
  }
  assert.deepEqual(fieldsOf("app.heartbeat"), fieldsOf("app.started"));
});

test("no event has a banned field", () => {
  for (const name of Object.keys(schema.events)) {
    for (const field of Object.keys(fieldsOf(name))) assert.ok(!schema.banned.includes(field), `${name}.${field}`);
  }
});

test("a batch is stored under the hashed ID, with no address or header", async () => {
  const db = d1();
  const events = schema.examples.map((e) => structuredClone(e));
  const res = await post(db, "/v1/events", await batch(events));
  assert.equal(res.status, 200);
  const body = await res.json();
  assert.equal(body.accepted, events.length);
  assert.deepEqual(body.rejected, []);
  const rows = db.raw.prepare("SELECT * FROM events").all();
  assert.equal(rows.length, events.length);
  const key = await installKey(ID);
  assert.ok(rows.every((r) => r.install === key && r.install !== ID));
  const columns = Object.keys(rows[0]);
  for (const forbidden of ["ip", "user_agent", "headers", "country"]) assert.ok(!columns.includes(forbidden));
  const snap = rows.find((r) => r.event === "quota.snapshot");
  assert.deepEqual(JSON.parse(snap.props), { provider: "claude-code", slot: 2, plan: "max-5x", inUse: true, fiveHour: 45, week: 60, weekModel: 15, month: null });
});

test("a retried batch is stored once", async () => {
  const db = d1();
  const body = await batch([example("feature.used")]);
  await post(db, "/v1/events", body);
  await post(db, "/v1/events", body);
  assert.equal(db.raw.prepare("SELECT count(*) AS n FROM events").get().n, 1);
});

test("bad events are refused one by one and the rest kept", async () => {
  const db = d1();
  const bad = { ...example("feature.used"), id: "1c0e9d4f-6b8a-4d32-9f54-2e3a4b5c6d70", path: "C:\\Users\\ben" };
  const old = { ...example("feature.used"), id: "1c0e9d4f-6b8a-4d32-9f54-2e3a4b5c6d71", ts: "2026-01-01T00:00:00Z" };
  const res = await post(db, "/v1/events", await batch([example("feature.used"), bad, old]));
  const body = await res.json();
  assert.equal(body.accepted, 1);
  assert.deepEqual(body.rejected.map((r) => r.reason), ["unknown_field:path", "ts_out_of_range"]);
});

test("a malformed batch is refused whole", async () => {
  const db = d1();
  assert.equal((await post(db, "/v1/events", "{not json")).status, 400);
  assert.equal((await post(db, "/v1/events", { schema: 1, install: ID, events: [] })).status, 400, "the raw ID is not a key");
  const tooMany = await batch(Array.from({ length: 101 }, () => example("feature.used")));
  assert.equal((await post(db, "/v1/events", tooMany)).status, 400);
  assert.equal((await post(db, "/v1/events", "x".repeat(300 * 1024))).status, 413);
});

test("an install past its daily cap is answered 200 and the rest dropped", async () => {
  const db = d1();
  const key = await installKey(ID);
  const insert = db.raw.prepare("INSERT INTO events (id, install, event, ts, day, schema, app, channel, os, arch, lang, props, received_day) VALUES (?, ?, 'feature.used', '2026-11-28T05:00:00Z', '2026-11-28', 1, '0.7.0', 'release', 'windows', 'x64', 'vi', '{}', '2026-11-28')");
  db.raw.exec("BEGIN");
  for (let i = 0; i < DAILY_CAP; i++) insert.run(`id-${i}`, key);
  db.raw.exec("COMMIT");
  const res = await post(db, "/v1/events", await batch([example("feature.used")]));
  const body = await res.json();
  assert.equal(res.status, 200);
  assert.equal(body.accepted, 0);
  assert.equal(body.dropped, 1);
});

test("delete removes an install's events, and its old queue is then refused with 410", async () => {
  const db = d1();
  await post(db, "/v1/events", await batch([example("feature.used"), example("app.started")]));
  const res = await post(db, "/v1/delete", { install: ID });
  assert.equal(res.status, 200);
  assert.equal((await res.json()).deleted, 2);
  assert.equal(db.raw.prepare("SELECT count(*) AS n FROM events").get().n, 0);
  const again = await post(db, "/v1/events", await batch([example("feature.used")]));
  assert.equal(again.status, 410);
  // Deleting what isn't there says the same as deleting what is.
  const other = await post(db, "/v1/delete", { install: "1c0e9d4f-6b8a-4d32-9f54-2e3a4b5c6d7e" });
  assert.equal(other.status, 200);
  assert.equal((await post(db, "/v1/delete", { install: "not-an-id" })).status, 400);
});

test("the dashboard's numbers need the token and count over installs", async () => {
  const db = d1();
  await post(db, "/v1/events", await batch(schema.examples.map((e) => structuredClone(e))));
  const ask = (token, query = "?days=7") =>
    handle(new Request(`https://openvibecode.dev/api/telemetry/v1/admin${query}`, { headers: token ? { authorization: `Bearer ${token}` } : {} }), env(db));
  assert.equal((await ask(null)).status, 401);
  assert.equal((await ask("wrong-token!")).status, 401);
  assert.equal((await ask("secret-token", "?days=5")).status, 400);
  const res = await ask("secret-token");
  assert.equal(res.status, 200);
  const d = await res.json();
  assert.equal(d.totals.installs, 1);
  assert.equal(d.resets[0].avgPeak, 100);
  assert.equal(d.hits[0].window, "week-model");
  assert.equal(d.setup.accountsClaude["2"], 1, "the latest start (the heartbeat) counts");
  assert.equal(d.switches[0].by, "auto");
  const page = await handle(new Request("https://openvibecode.dev/api/telemetry/admin"), env(db));
  assert.equal(page.status, 200);
  assert.match(page.headers.get("content-type"), /text\/html/);
  assert.equal(page.headers.get("x-robots-tag"), "noindex");
});

test("the dashboard page runs only its own script and never stores the token", async () => {
  const page = await handle(new Request("https://openvibecode.dev/api/telemetry/admin"), env(d1()));
  const csp = page.headers.get("content-security-policy");
  const html = await page.text();
  const nonce = /script-src 'nonce-([^']+)'/.exec(csp)[1];
  assert.ok(nonce.length >= 16);
  assert.ok(html.includes(`<script nonce="${nonce}">`));
  assert.equal(html.match(/<script/g).length, 1, "one script, the page's own");
  for (const part of ["default-src 'none'", "connect-src 'self'", "frame-ancestors 'none'", "form-action 'none'", "base-uri 'none'"]) assert.ok(csp.includes(part), part);
  assert.equal(page.headers.get("x-frame-options"), "DENY");
  assert.equal(page.headers.get("x-content-type-options"), "nosniff");
  assert.ok(!/sessionStorage\.setItem|localStorage/.test(html), "the token stays in the page's memory");
  const again = await handle(new Request("https://openvibecode.dev/api/telemetry/admin"), env(d1()));
  assert.notEqual(/nonce-([^']+)/.exec(again.headers.get("content-security-policy"))[1], nonce, "a new nonce each time");
});

test("each route is rate limited per address, and a missing or failing limiter lets requests through", async () => {
  const counts = new Map();
  const limiter = (limit) => ({
    async limit({ key }) {
      counts.set(key, (counts.get(key) || 0) + 1);
      return { success: counts.get(key) <= limit };
    },
  });
  const db = d1();
  const limited = { ...env(db), SEND_LIMIT: limiter(2), DELETE_LIMIT: limiter(5), ADMIN_LIMIT: limiter(5) };
  const send = async (address) =>
    handle(
      new Request("https://openvibecode.dev/api/telemetry/v1/events", {
        method: "POST",
        headers: { "content-type": "application/json", "cf-connecting-ip": address },
        body: JSON.stringify(await batch([example("feature.used")])),
      }),
      limited,
    );
  assert.equal((await send("203.0.113.7")).status, 200);
  assert.equal((await send("203.0.113.7")).status, 200);
  const over = await send("203.0.113.7");
  assert.equal(over.status, 429);
  assert.equal(over.headers.get("retry-after"), "60");
  assert.equal((await send("198.51.100.9")).status, 200, "another address has its own count");
  const columns = db.raw.prepare("SELECT * FROM events").all().flatMap((r) => Object.values(r));
  assert.ok(!columns.some((v) => String(v).includes("203.0.113.7")), "the address is not stored");

  const request = (address) => new Request("https://x/", { headers: address ? { "cf-connecting-ip": address } : {} });
  assert.equal(await withinLimit(undefined, request("203.0.113.7")), true);
  assert.equal(await withinLimit(limiter(0), request(null)), true);
  assert.equal(await withinLimit({ limit: async () => { throw new Error("down"); } }, request("203.0.113.7")), true);
});

test("a body past the cap is cut off while it streams in", async () => {
  const chunk = new TextEncoder().encode("x".repeat(64 * 1024));
  let pulled = 0;
  const body = new ReadableStream({
    pull(controller) {
      pulled += 1;
      controller.enqueue(chunk);
      if (pulled > 100) controller.close();
    },
  });
  const res = await handle(
    new Request("https://openvibecode.dev/api/telemetry/v1/events", { method: "POST", body, duplex: "half" }),
    env(d1()),
  );
  assert.equal(res.status, 413);
  assert.ok(pulled <= 6, `stopped after ${pulled} chunks`);
});

test("the dashboard leaves out dev builds unless asked", async () => {
  const db = d1();
  const dev = { ...example("feature.used"), channel: "dev" };
  await post(db, "/v1/events", await batch([dev]));
  assert.equal((await summary(db, 7, NOW)).totals.installs, 0);
  assert.equal((await summary(db, 7, NOW, "dev")).totals.installs, 1);
});

test("the sweep drops events past their time", async () => {
  const db = d1();
  db.raw.exec("INSERT INTO events (id, install, event, ts, day, schema, app, channel, os, arch, lang, props, received_day) VALUES ('old', 'k', 'feature.used', '2026-01-01T00:00:00Z', '2026-01-01', 1, '0.7.0', 'release', 'windows', 'x64', 'vi', '{}', '2026-01-01')");
  await post(db, "/v1/events", await batch([example("feature.used")]));
  await sweep(db, NOW);
  assert.deepEqual(db.raw.prepare("SELECT id FROM events").all().map((r) => r.id), [example("feature.used").id]);
});

test("the hash matches the app's", async () => {
  // crates/pitstop-core/src/telemetry/store.rs: sha256("piaz-switch-telemetry-v1:" + id)
  const { createHash } = await import("node:crypto");
  assert.equal(await installKey(ID), createHash("sha256").update(`piaz-switch-telemetry-v1:${ID}`).digest("hex"));
  // The pair crates/pitstop-core/src/telemetry/store.rs pins too.
  assert.equal(await installKey(ID), "05079680d12e8707073f25e43504c3ff89c5557dffc394ab0f684941f6d71327");
});
