// Piaz Switch's anonymous usage statistics, received: POST /api/telemetry/v1/events
// takes a batch, POST /api/telemetry/v1/delete deletes one install's events,
// GET /api/telemetry/v1/admin answers Ben's dashboard (behind ADMIN_TOKEN).
//
// What a batch may hold is telemetry/schema.json, the same file the app
// compiles in: an unknown event, an unknown field or a value out of range
// is refused. No IP address, header or user agent is stored: the address is
// only the key Cloudflare's rate limiter counts a minute's requests under.

import schema from "../../telemetry/schema.json" with { type: "json" };
import { summary } from "./admin.js";

export const PREFIX = "/api/telemetry";
const MAX_BODY = 256 * 1024;
const DAY = 86_400_000;
/** Events stored per install per day at most; more are dropped quietly. */
export const DAILY_CAP = 5000;
/** Days events are kept. */
export const KEEP_DAYS = 180;

/** The rate limiters (wrangler.jsonc `ratelimits`) each route counts against. */
const LIMITERS = { "/v1/events": "SEND_LIMIT", "/v1/delete": "DELETE_LIMIT", "/v1/admin": "ADMIN_LIMIT" };

const formats = Object.fromEntries(Object.entries(schema.formats).map(([name, pattern]) => [name, new RegExp(pattern)]));

/** The values a field spec's enum allows: listed in place, or named under `enums`. */
function allowed(spec) {
  if (Array.isArray(spec.enum)) return spec.enum;
  if (typeof spec.enum === "string") return schema.enums[spec.enum] || [];
  return null;
}

/** Whether a value (not null) is what `spec` allows. */
export function fits(spec, value) {
  switch (spec.type) {
    case "string": {
      if (typeof value !== "string") return false;
      const list = allowed(spec);
      if (list) return list.includes(value);
      const pattern = spec.format && formats[spec.format];
      return Boolean(pattern) && pattern.test(value);
    }
    case "integer": {
      if (!Number.isInteger(value)) return false;
      const step = spec.step || 1;
      return value >= (spec.min ?? -Infinity) && value <= (spec.max ?? Infinity) && value % step === 0;
    }
    case "boolean":
      return typeof value === "boolean";
    default:
      return false;
  }
}

/** An event's own fields; one whose `fields` names another event has that one's. */
export function fieldsOf(name) {
  if (typeof name !== "string" || !Object.hasOwn(schema.events, name)) return null;
  const spec = schema.events[name];
  return typeof spec.fields === "string" ? schema.events[spec.fields].fields : spec.fields;
}

/** Why an event is refused, or null: strict, nothing unknown allowed. */
export function refusal(event) {
  if (!event || typeof event !== "object" || Array.isArray(event)) return "not_an_object";
  const fields = fieldsOf(event.event);
  if (!fields) return "unknown_event";
  // Own keys only: `toString` or `__proto__` is an unknown field like any other.
  for (const key of Object.keys(event)) {
    if (!Object.hasOwn(schema.envelope, key) && !Object.hasOwn(fields, key)) return `unknown_field:${key}`.slice(0, 80);
  }
  for (const [name, spec] of [...Object.entries(schema.envelope), ...Object.entries(fields)]) {
    if (name === "event") continue;
    const value = event[name];
    if (value === undefined || value === null) {
      if (spec.required) return `missing:${name}`;
      if (value === null && !spec.nullable) return `bad:${name}`;
      continue;
    }
    if (!fits(spec, value)) return `bad:${name}`;
  }
  return null;
}

/** `piaz-switch-telemetry-v1:` + the raw ID, hashed: what events carry instead of the ID. */
export async function installKey(id) {
  const bytes = new TextEncoder().encode(`piaz-switch-telemetry-v1:${id}`);
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

function json(body, status = 200, headers = {}) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store", "x-content-type-options": "nosniff", ...headers },
  });
}

/** The body as text, or null past MAX_BODY bytes: read a chunk at a time, so a
 * body with no length (or a false one) is cut off there, not held whole. */
async function readText(request) {
  if (Number(request.headers.get("content-length") || 0) > MAX_BODY) return null;
  if (!request.body) return "";
  const reader = request.body.getReader();
  const chunks = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > MAX_BODY) {
      await reader.cancel().catch(() => {});
      return null;
    }
    chunks.push(value);
  }
  const bytes = new Uint8Array(size);
  let at = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, at);
    at += chunk.byteLength;
  }
  return new TextDecoder().decode(bytes);
}

async function readJson(request) {
  const text = await readText(request);
  if (text === null) return { status: 413 };
  try {
    return { body: JSON.parse(text) };
  } catch {
    return { status: 400 };
  }
}

/** Whether this request's address is within its route's rate limit. Counted by
 * Cloudflare per location, a minute at a time; nothing about it is stored. The
 * count is loose (each machine checks a cached count), so it stops floods, not
 * the odd request over. With no limiter (tests, a local run) or no address, or
 * if the limiter fails, it is. */
export async function withinLimit(limiter, request) {
  const address = request.headers.get("cf-connecting-ip");
  if (!limiter || !address) return true;
  try {
    return (await limiter.limit({ key: address })).success !== false;
  } catch (error) {
    // Only the kind of failure, never the address.
    console.log("rate limit error", error && error.name, error && error.message);
    return true;
  }
}

const day = (ms) => new Date(ms).toISOString().slice(0, 10);

/** POST /v1/events */
export async function receive(request, db, now = Date.now()) {
  const read = await readJson(request);
  if (read.status) return json({ error: read.status === 413 ? "too_large" : "not_json" }, read.status);
  const batch = read.body;
  if (!batch || typeof batch !== "object") return json({ error: "not_a_batch" }, 400);
  for (const [name, spec] of Object.entries(schema.batch)) {
    if (spec.type === "array") {
      if (!Array.isArray(batch[name]) || batch[name].length > spec.maxItems) return json({ error: `bad:${name}` }, 400);
    } else if (!fits(spec, batch[name])) {
      return json({ error: `bad:${name}` }, 400);
    }
  }
  const install = batch.install;
  const forgotten = await db.prepare("SELECT 1 AS gone FROM forgotten WHERE install = ?").bind(install).first("gone");
  if (forgotten) return json({ forgotten: true }, 410);

  const today = day(now);
  const stored = (await db.prepare("SELECT count(*) AS n FROM events WHERE install = ? AND received_day = ?").bind(install, today).first("n")) || 0;
  let room = Math.max(0, DAILY_CAP - stored);
  const rejected = [];
  const rows = [];
  let dropped = 0;
  for (const event of batch.events) {
    const why = refusal(event);
    if (why) {
      rejected.push({ id: typeof event?.id === "string" ? event.id.slice(0, 36) : null, reason: why });
      continue;
    }
    const at = Date.parse(event.ts);
    if (!(at >= now - 30 * DAY && at <= now + DAY)) {
      rejected.push({ id: event.id, reason: "ts_out_of_range" });
      continue;
    }
    if (room === 0) {
      dropped += 1;
      continue;
    }
    room -= 1;
    const own = {};
    for (const key of Object.keys(fieldsOf(event.event))) if (key in event) own[key] = event[key];
    rows.push(
      db
        .prepare(
          "INSERT OR IGNORE INTO events (id, install, event, ts, day, schema, app, channel, os, os_major, arch, lang, props, received_day) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(event.id, install, event.event, event.ts, event.ts.slice(0, 10), batch.schema, event.app, event.channel, event.os, event.osMajor ?? null, event.arch, event.lang, JSON.stringify(own), today),
    );
  }
  if (rows.length) await db.batch(rows);
  return json({ accepted: rows.length, rejected, dropped });
}

/** POST /v1/delete: 200 whether or not anything was there. Only the holder
 * of the raw ID can ask, and only it learns how many events went. */
export async function forget(request, db, now = Date.now()) {
  const read = await readJson(request);
  if (read.status) return json({ error: "not_json" }, read.status);
  const id = read.body && read.body.install;
  if (typeof id !== "string" || !formats.uuid.test(id)) return json({ error: "bad:install" }, 400);
  const install = await installKey(id);
  const [removed] = await db.batch([
    db.prepare("DELETE FROM events WHERE install = ?").bind(install),
    db.prepare("INSERT OR REPLACE INTO forgotten (install, day) VALUES (?, ?)").bind(install, day(now)),
  ]);
  return json({ deleted: removed?.meta?.changes ?? 0 });
}

/** A constant-time comparison of two strings. */
function same(a, b) {
  if (typeof a !== "string" || typeof b !== "string" || a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

/** GET /v1/admin?days=7|30|90, for Ben's dashboard only. */
export async function admin(request, env, now = Date.now()) {
  const token = (request.headers.get("authorization") || "").replace(/^Bearer\s+/i, "");
  if (!env.ADMIN_TOKEN || !same(token, env.ADMIN_TOKEN)) return json({ error: "unauthorized" }, 401);
  const params = new URL(request.url).searchParams;
  const days = Number(params.get("days") || 30);
  if (![1, 7, 30, 90].includes(days)) return json({ error: "bad:days" }, 400);
  const channel = params.get("channel") || "release";
  if (!["release", "dev"].includes(channel)) return json({ error: "bad:channel" }, 400);
  return json(await summary(env.TELEMETRY_DB, days, now, channel));
}

/** The daily sweep: events past their time, and old tombstones. */
export async function sweep(db, now = Date.now()) {
  await db.batch([
    db.prepare("DELETE FROM events WHERE day < ?").bind(day(now - KEEP_DAYS * DAY)),
    db.prepare("DELETE FROM forgotten WHERE day < ?").bind(day(now - 400 * DAY)),
  ]);
}

/** Everything under /api/telemetry. */
export async function handle(request, env) {
  const path = new URL(request.url).pathname.slice(PREFIX.length);
  const db = env.TELEMETRY_DB;
  if (!db) return json({ error: "not_configured" }, 503);
  try {
    if (Object.hasOwn(LIMITERS, path) && !(await withinLimit(env[LIMITERS[path]], request))) {
      // The app keeps its queue and tries again later, waiting longer each time.
      return json({ error: "too_many_requests" }, 429, { "retry-after": "60" });
    }
    if (request.method === "POST" && path === "/v1/events") return await receive(request, db);
    if (request.method === "POST" && path === "/v1/delete") return await forget(request, db);
    if (request.method === "GET" && path === "/v1/admin") return await admin(request, env);
    if (request.method === "GET" && (path === "/admin" || path === "/admin/")) {
      const { page } = await import("./admin.js");
      // Only the page's own script runs (its nonce), it talks only to this
      // site, and no other page can frame it.
      const nonce = btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(16))));
      return new Response(page(nonce), {
        headers: {
          "content-type": "text/html; charset=utf-8",
          "cache-control": "no-store",
          "x-robots-tag": "noindex",
          "referrer-policy": "no-referrer",
          "x-content-type-options": "nosniff",
          "x-frame-options": "DENY",
          "content-security-policy": `default-src 'none'; script-src 'nonce-${nonce}'; style-src 'unsafe-inline'; connect-src 'self'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'`,
        },
      });
    }
    return json({ error: "not_found" }, 404);
  } catch (error) {
    // Only the kind of failure, never a body or a header.
    console.log("telemetry error", error && error.name);
    return json({ error: "server" }, 500);
  }
}
