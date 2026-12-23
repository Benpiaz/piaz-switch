// What the window says about the age of its numbers (ui/reading.js). Run from
// the repository's root: node --test "crates/pitstop-app/ui-test/*.test.mjs"

import assert from "node:assert/strict";
import { beforeEach, describe, test } from "node:test";

import { load, plain, source } from "./scripts.mjs";

const run = load("i18n.js", "logos.js", "reading.js");
const [t, setLanguage, readingNote, readingIsOld, resetNote, headerNote] = ["t", "setLanguage", "readingNote", "readingIsOld", "resetNote", "headerNote"].map(run);
const STRINGS = plain(run("STRINGS"));

// Built from local times, as the window words them, so the tests hold in any
// time zone.
const at = (hours, minutes, day = 23) => new Date(2026, 11, day, hours, minutes).getTime() / 1000;
const MIN = 60;
const NOW = at(12, 53);

const say = (note) => note && t(note.key, note.vars);
const ok = { status: "ok", windows: [{ label: "5h", percent: 32 }] };

/** An account whose numbers are `minutes` old and whose last read failed. */
const late = (why, minutes, more) => ({ usage: ok, readAt: NOW - minutes * MIN, late: { why, message: "the service said no" }, nextReadAt: at(13, 5), ...more });
const failed = (more, nextReadAt = null) => ({ readAt: null, late: null, nextReadAt, usage: { status: "failed", rateLimited: false, offline: false, message: "the service said no", ...more } });

beforeEach(() => setLanguage("en"));

describe("a row whose last read failed", () => {
  test("says nothing while its numbers are under 10 minutes old", () => {
    for (const why of ["rateLimited", "offline", "failed"]) {
      assert.equal(readingNote(late(why, 0), "claude-code", NOW), null);
      assert.equal(readingNote({ ...late(why, 10), readAt: NOW - 10 * MIN + 1 }, "claude-code", NOW), null);
      assert.notEqual(readingNote(late(why, 10), "claude-code", NOW), null);
    }
  });

  test("says nothing when the last read worked, however old", () => {
    assert.equal(readingNote({ usage: ok, readAt: NOW - 25 * MIN, late: null, nextReadAt: at(13, 5) }, "claude-code", NOW), null);
  });

  test("turned away: when the numbers are from, who turns reads away, when the next one is", () => {
    const note = readingNote(late("rateLimited", 33), "claude-code", NOW);
    assert.equal(say(note), "Numbers from 12:20 · Anthropic is limiting reads; next read at 13:05");
    assert.equal(note.tone, "");
    assert.equal(note.title, undefined);
    setLanguage("vi");
    assert.equal(say(readingNote(late("rateLimited", 33), "claude-code", NOW)), "Số liệu lúc 12:20 · Anthropic đang giới hạn lượt đọc, app đọc lại lúc 13:05");
  });

  test("turned away, the next read not known or already due: no time is promised", () => {
    for (const nextReadAt of [null, undefined, NOW, NOW - 5]) {
      const account = late("rateLimited", 33, { nextReadAt });
      setLanguage("en");
      assert.equal(say(readingNote(account, "codex", NOW)), "Numbers from 12:20 · OpenAI is limiting reads; the app reads again by itself");
      setLanguage("vi");
      assert.equal(say(readingNote(account, "codex", NOW)), "Số liệu lúc 12:20 · OpenAI đang giới hạn lượt đọc, app tự đọc lại sau");
    }
  });

  test("offline", () => {
    const note = readingNote(late("offline", 33), "claude-code", NOW);
    assert.equal(say(note), "Numbers from 12:20 · no network; the app reads again by itself");
    assert.equal(note.tone, "");
    setLanguage("vi");
    assert.equal(say(readingNote(late("offline", 33), "claude-code", NOW)), "Số liệu lúc 12:20 · chưa có mạng, app tự đọc lại");
  });

  test("failed otherwise: what was said is the tooltip", () => {
    const note = readingNote(late("failed", 33), "claude-code", NOW);
    assert.equal(say(note), "Numbers from 12:20 · the last read didn’t work");
    assert.equal(note.tone, "");
    assert.equal(note.title, "the service said no");
    setLanguage("vi");
    assert.equal(say(readingNote(late("failed", 33), "claude-code", NOW)), "Số liệu lúc 12:20 · lần đọc gần nhất không được");
  });

  test("numbers from another day say which", () => {
    const morning = at(8, 15);
    const account = late("offline", 0, { readAt: at(23, 10, 22) });
    assert.equal(say(readingNote(account, "codex", morning)), "Numbers from yesterday 23:10 · no network; the app reads again by itself");
    assert.equal(say(readingNote({ ...account, readAt: at(23, 10, 20) }, "codex", morning)), "Numbers from 20 Dec 23:10 · no network; the app reads again by itself");
    setLanguage("vi");
    assert.equal(say(readingNote(account, "codex", morning)), "Số liệu lúc 23:10 hôm qua · chưa có mạng, app tự đọc lại");
    assert.match(say(readingNote({ ...account, readAt: at(23, 10, 20) }, "codex", morning)), /^Số liệu lúc 23:10 ngày 20.12 · /);
  });

  test("a login that needs something else says that instead", () => {
    for (const status of ["expired", "unauthorized"]) assert.equal(readingNote(late("failed", 33, { usage: { status } }), "claude-code", NOW), null);
    assert.equal(readingNote(late("failed", 33, { usage: null }), "claude-code", NOW), null);
  });
});

describe("a row with no numbers at all", () => {
  test("turned away: who turns reads away, and when the next one is", () => {
    const usage = { rateLimited: true };
    const note = readingNote(failed(usage, at(13, 5)), "claude-code", NOW);
    assert.equal(say(note), "No usage read yet: Anthropic is limiting reads; next read at 13:05");
    assert.equal(note.tone, "warn");
    assert.equal(say(readingNote(failed(usage), "claude-code", NOW)), "No usage read yet: Anthropic is limiting reads; the app reads again by itself");
    assert.equal(say(readingNote(failed(usage, NOW - 5), "claude-code", NOW)), "No usage read yet: Anthropic is limiting reads; the app reads again by itself");
    setLanguage("vi");
    assert.equal(say(readingNote(failed(usage, at(13, 5)), "claude-code", NOW)), "Chưa đọc được usage: Anthropic đang giới hạn lượt đọc, app đọc lại lúc 13:05");
    assert.equal(say(readingNote(failed(usage), "claude-code", NOW)), "Chưa đọc được usage: Anthropic đang giới hạn lượt đọc, app tự đọc lại sau");
  });

  test("offline, a reason with words of its own, and any other failure", () => {
    assert.equal(readingNote(failed({ offline: true }), "codex", NOW).key, "usageOffline");
    assert.equal(readingNote(failed({ why: "agyTooOld" }), "antigravity-cli", NOW).key, "usageAgyTooOld");
    for (const usage of [{}, { why: "newerThanThisWindow" }]) {
      const note = readingNote(failed(usage), "codex", NOW);
      assert.equal(say(note), "Couldn’t read usage: the service said no");
      assert.equal(note.tone, "warn");
      assert.equal(note.title, "the service said no");
    }
  });
});

test("every tool the window has a mark for has its service named", () => {
  const named = (tool) => readingNote(late("rateLimited", 33), tool, NOW).vars.service;
  assert.deepEqual(Object.fromEntries(Object.keys(run("TOOL_LOGOS")).map((tool) => [tool, named(tool)])), {
    "claude-code": "Anthropic",
    codex: "OpenAI",
    cursor: "Cursor",
    grok: "xAI",
    deepseek: "DeepSeek",
    antigravity: "Google",
    "antigravity-cli": "Google",
  });
});

test("bars dim once their numbers are 30 minutes old, whatever the last read said", () => {
  const aged = (seconds, more) => readingIsOld({ usage: ok, readAt: NOW - seconds, late: null, ...more }, NOW);
  assert.equal(aged(30 * MIN - 1), false);
  assert.equal(aged(30 * MIN), true);
  assert.equal(aged(30 * MIN, { late: { why: "offline", message: "" } }), true);
  assert.equal(aged(30 * MIN, { usage: null }), false);
  assert.equal(aged(0, { readAt: null }), false);
});

describe("a limit past its reset", () => {
  const limit = (resetsAt) => ({ label: "5h", percent: 80, resetsAt });

  test("says nothing before it", () => {
    assert.equal(resetNote(limit(NOW + 1), at(12, 0), NOW), null);
    assert.equal(resetNote(limit(null), at(12, 0), NOW), null);
  });

  test("just reset, for 10 minutes", () => {
    assert.equal(say(resetNote(limit(NOW), at(12, 0), NOW)), "just reset");
    assert.equal(say(resetNote(limit(NOW - 10 * MIN), at(12, 0), NOW)), "just reset");
  });

  test("then it waits for new numbers, and says when it reset", () => {
    assert.equal(say(resetNote(limit(at(12, 40)), at(12, 0), NOW)), "reset 12:40, not read since");
    assert.equal(say(resetNote(limit(at(23, 10, 22)), at(22, 0, 22), NOW)), "reset yesterday 23:10, not read since");
    setLanguage("vi");
    assert.equal(say(resetNote(limit(at(12, 40)), at(12, 0), NOW)), "đã reset lúc 12:40, chờ số mới");
    assert.equal(say(resetNote(limit(at(23, 10, 22)), at(22, 0, 22), NOW)), "đã reset lúc 23:10 hôm qua, chờ số mới");
  });

  test("numbers read after the reset wait for nothing", () => {
    assert.equal(say(resetNote(limit(at(12, 0)), at(12, 50), NOW)), "just reset");
    assert.equal(say(resetNote(limit(at(12, 0)), null, NOW)), "just reset");
  });
});

describe("the header", () => {
  test("keeps the time of the last numbers while it reads", () => {
    assert.equal(say(headerNote({ reading: true, updatedAt: NOW }, NOW)), "Updated 12:53 · reading…");
    assert.equal(say(headerNote({ reading: false, updatedAt: NOW }, NOW)), "Updated 12:53");
    setLanguage("vi");
    assert.equal(say(headerNote({ reading: true, updatedAt: NOW }, NOW)), "Cập nhật lúc 12:53 · đang đọc…");
    assert.equal(say(headerNote({ reading: false, updatedAt: NOW }, NOW)), "Cập nhật lúc 12:53");
  });

  test("with nothing read yet", () => {
    assert.equal(say(headerNote({ reading: true, updatedAt: null }, NOW)), "Reading…");
    assert.equal(say(headerNote({ reading: false, updatedAt: null }, NOW)), "Not read yet");
  });

  test("numbers from yesterday say so", () => {
    assert.equal(say(headerNote({ reading: false, updatedAt: at(23, 10, 22) }, at(8, 15))), "Updated yesterday 23:10");
    setLanguage("vi");
    assert.equal(say(headerNote({ reading: false, updatedAt: at(23, 10, 22) }, at(8, 15))), "Cập nhật lúc 23:10 hôm qua");
  });
});

test("every word reading.js uses exists in both languages", () => {
  const text = source("reading.js");
  const keys = [...text.matchAll(/\bkey: "(\w+)"/g), ...text.matchAll(/\bt\("(\w+)"/g)].map(([, key]) => key);
  keys.push(...Object.values(plain(run("USAGE_WHY"))));
  assert.ok(keys.length > 15, `only ${keys.length} found: has reading.js changed how it names them?`);
  for (const key of keys) {
    assert.ok(key in STRINGS.en, `${key} has no English`);
    assert.ok(key in STRINGS.vi, `${key} has no Vietnamese`);
  }
});
