// How old the numbers on screen are, in words: the note a row gets when its
// last read failed, when its bars dim, what a limit past its reset says and
// what the header reads. Nothing here touches the page: app.js draws the
// answers, and the tests in ui-test/ run this file as it is. A note is the key
// of its words (i18n.js) and what fills them in.
"use strict";

// A read that fails now and then is no news: a row says when its numbers are
// from once they are this old.
const NOTE_AFTER = 10 * 60;
// Numbers this old dim their bars.
const DIM_AFTER = 30 * 60;
// How long a limit past its reset has just reset. After that it is waiting
// for new numbers.
const JUST_RESET_FOR = 10 * 60;

/** Whose service a tool's usage is read from, so who turns reads away. */
const SERVICES = {
  "claude-code": "Anthropic",
  codex: "OpenAI",
  cursor: "Cursor",
  grok: "xAI",
  deepseek: "DeepSeek",
  antigravity: "Google",
  "antigravity-cli": "Google",
};

/** The failed reads the window words itself, by the reason the read gave. */
const USAGE_WHY = {
  agyNotFound: "usageAgyNotFound",
  agyTooOld: "usageAgyTooOld",
  agyTooSlow: "usageAgyTooSlow",
  agyUnknownLogin: "usageAgyUnknownLogin",
};

function clockTime(at) {
  return new Date(at * 1000).toLocaleTimeString(LANG === "vi" ? "vi-VN" : "en-GB", {
    hour: "2-digit",
    minute: "2-digit",
  });
}

/** How many days before today `at` was: 0 for today, 1 for yesterday. */
function daysBefore(at, now) {
  const midnight = (secs) => new Date(secs * 1000).setHours(0, 0, 0, 0);
  return Math.round((midnight(now) - midnight(at)) / 86400000);
}

/** A past moment: the time alone today, with its day before that. */
function pastTime(at, now) {
  const time = clockTime(at);
  const days = daysBefore(at, now);
  if (days <= 0) return time;
  if (days === 1) return t("timeYesterday", { time });
  const day = new Date(at * 1000).toLocaleDateString(LANG === "vi" ? "vi-VN" : "en-GB", { day: "numeric", month: LANG === "vi" ? "numeric" : "short" });
  return t("timeOnDay", { time, day });
}

/** Seconds since an account's numbers were read; 0 when it has none. */
function readingAge(account, now) {
  const shown = account.usage && account.usage.status === "ok" && account.readAt;
  return shown ? Math.max(0, now - account.readAt) : 0;
}

/** Whether an account's numbers are old enough to dim its bars. */
function readingIsOld(account, now) {
  return readingAge(account, now) >= DIM_AFTER;
}

/** What a row says of a read that failed: { key, vars, tone, title }, or null
 * with nothing to say. With numbers still on screen it is calm: when they
 * are from, and when there will be new ones. With none it says why not. */
function readingNote(account, toolId, now) {
  const { usage, late } = account;
  const service = SERVICES[toolId] || toolId;
  // A time already past would promise what didn't happen.
  const next = account.nextReadAt > now ? clockTime(account.nextReadAt) : null;

  if (usage && usage.status === "failed") {
    const warn = { tone: "warn", title: usage.message };
    if (usage.rateLimited && next) return { key: "usageRateLimited", vars: { service, next }, ...warn };
    if (usage.rateLimited) return { key: "usageRateLimitedSoon", vars: { service }, ...warn };
    if (usage.offline) return { key: "usageOffline", vars: {}, ...warn };
    if (USAGE_WHY[usage.why]) return { key: USAGE_WHY[usage.why], vars: {}, ...warn };
    return { key: "usageFailed", vars: { message: usage.message }, ...warn };
  }

  if (!late || readingAge(account, now) < NOTE_AFTER) return null;
  const time = pastTime(account.readAt, now);
  if (late.why === "rateLimited" && next) return { key: "lateRateLimited", vars: { time, service, next }, tone: "" };
  if (late.why === "rateLimited") return { key: "lateRateLimitedSoon", vars: { time, service }, tone: "" };
  if (late.why === "offline") return { key: "lateOffline", vars: { time }, tone: "" };
  return { key: "lateFailed", vars: { time }, tone: "", title: late.message };
}

/** What a limit says once past its reset, its numbers read at `readAt`; null
 * before it. The limit has started afresh, but how much of it was used since
 * is not known until the next read. */
function resetNote(limit, readAt, now) {
  if (!limit.resetsAt || limit.resetsAt > now) return null;
  const waiting = readAt && limit.resetsAt > readAt && now - limit.resetsAt > JUST_RESET_FOR;
  if (waiting) return { key: "resetWaiting", vars: { time: pastTime(limit.resetsAt, now) } };
  return { key: "justReset" };
}

/** The line under the title: when the newest numbers are from, kept while
 * others are being read. */
function headerNote(snapshot, now) {
  const { reading, updatedAt } = snapshot;
  if (!updatedAt) return reading ? { key: "reading" } : { key: "notReadYet" };
  const vars = { time: pastTime(updatedAt, now) };
  if (reading) return { key: "updatedReading", vars };
  return { key: "updated", vars };
}
