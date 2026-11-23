// End-to-end checks of the built site in a real browser. Run after the build:
//
//   node build.mjs && node e2e.mjs
//
// Node built-ins only (Node 22 or later, for the global WebSocket and fetch).
//
// - It starts the system Chrome headless (CHROME_PATH, or the usual install
//   places) and drives it over the DevTools protocol. No Chrome, no pass: it
//   exits 1 saying so.
// - It serves dist/ itself the way Cloudflare's assets do for this site
//   (html_handling "auto-trailing-slash", not_found_handling "404-page").
// - Every request that would leave this computer (PostHog, the GitHub API,
//   Google Fonts, the avatar, a download) is answered locally through the
//   DevTools Fetch domain, so nothing is sent anywhere.
//
// It checks the hint bar rules, the VI/EN link, and on every page with both an
// en-US and a vi-VN browser: one load with no redirect or navigation, no
// navigation the page asks for itself (now, on a timer, or scheduled by a meta
// refresh) for the whole time the page is open, and no sideways scrolling at
// 360px. Then the Windows download flow in both languages, the 404 status and the
// /en → /en/ redirect, and that no page logs an error. It prints every check and
// exits 1 if any failed.

import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, extname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const SITE_DIR = dirname(fileURLToPath(import.meta.url));
const DIST = join(SITE_DIR, "dist");
const TIMEOUT_MS = 20_000;
// How long every page in the sweep is watched after it has loaded and settled,
// so a timer that navigates late (say setTimeout(…, 1500)) fires while we watch.
// Every visit gets it, in both browser languages: a redirect could depend on the
// browser's language.
const NAV_WATCH_MS = 2_000;
// After a navigation away has cut a load short, how long to let the page hold still.
const HOLD_STILL_MS = 400;

function isFile(path) {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

// ---------- the static server ----------

const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".txt": "text/plain; charset=utf-8",
  ".xml": "application/xml; charset=utf-8",
  ".png": "image/png",
  ".webp": "image/webp",
  ".svg": "image/svg+xml",
};

// The nearest 404.html above a path, as Cloudflare's "404-page" handling picks it.
function nearest404(path) {
  let dir = path.slice(0, path.lastIndexOf("/") + 1) || "/";
  for (;;) {
    const file = join(DIST, ...dir.split("/").filter(Boolean), "404.html");
    if (isFile(file)) return file;
    if (dir === "/") return null;
    dir = dir.slice(0, dir.slice(0, -1).lastIndexOf("/") + 1);
  }
}

// What a request for `pathname` gets: a file, a redirect, or the 404 page.
function resolveRequest(pathname) {
  let path;
  try {
    path = decodeURIComponent(pathname);
  } catch {
    return { status: 400 };
  }
  const parts = path.split("/").filter(Boolean);
  if (parts.some((p) => p === ".." || p === "." || p.includes("\\") || p.includes("\0"))) return { status: 404, file: nearest404("/") };
  if (path.endsWith("/")) {
    const file = join(DIST, ...parts, "index.html");
    if (isFile(file)) return { status: 200, file };
  } else {
    const file = join(DIST, ...parts);
    if (isFile(file)) {
      if (parts.at(-1) === "index.html") return { status: 307, location: path.slice(0, -"index.html".length) };
      return { status: 200, file };
    }
    if (isFile(join(DIST, ...parts, "index.html"))) return { status: 307, location: `${path}/` };
  }
  return { status: 404, file: nearest404(path) };
}

function startServer() {
  const server = createServer((req, res) => {
    const { pathname, search } = new URL(req.url, "http://localhost");
    const answer = resolveRequest(pathname);
    if (answer.location) {
      res.writeHead(answer.status, { Location: answer.location + search });
      return res.end();
    }
    if (!answer.file) {
      res.writeHead(answer.status, { "Content-Type": "text/plain; charset=utf-8" });
      return res.end("Not found");
    }
    res.writeHead(answer.status, { "Content-Type": TYPES[extname(answer.file)] ?? "application/octet-stream", "Cache-Control": "no-store" });
    res.end(req.method === "HEAD" ? undefined : readFileSync(answer.file));
  });
  return new Promise((resolve) => server.listen(0, "127.0.0.1", () => resolve(server)));
}

// ---------- Chrome ----------

function findChrome() {
  if (process.env.CHROME_PATH) {
    if (isFile(process.env.CHROME_PATH)) return process.env.CHROME_PATH;
    throw new Error(`CHROME_PATH is set to ${process.env.CHROME_PATH}, which is not a file.`);
  }
  const env = process.env;
  const candidates =
    process.platform === "win32"
      ? [env.PROGRAMFILES, env["PROGRAMFILES(X86)"], env.LOCALAPPDATA].filter(Boolean).map((dir) => join(dir, "Google", "Chrome", "Application", "chrome.exe"))
      : process.platform === "darwin"
        ? ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/Applications/Chromium.app/Contents/MacOS/Chromium"]
        : ["/usr/bin/google-chrome", "/usr/bin/google-chrome-stable", "/usr/bin/chromium", "/usr/bin/chromium-browser", "/snap/bin/chromium"];
  const found = candidates.find(isFile);
  if (!found) throw new Error(`no Chrome found. Install Google Chrome or set CHROME_PATH to its program. Looked in:\n  ${candidates.join("\n  ")}`);
  return found;
}

async function launchChrome(program) {
  const profile = mkdtempSync(join(tmpdir(), "piaz-e2e-chrome-"));
  const args = [
    "--headless=new",
    "--remote-debugging-port=0",
    `--user-data-dir=${profile}`,
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-default-apps",
    "--disable-extensions",
    "--disable-sync",
    "--metrics-recording-only",
    "--mute-audio",
    "--hide-scrollbars",
    "about:blank",
  ];
  // CI runners don't allow Chrome's sandbox (no unprivileged user namespaces);
  // the pages here are our own, with every outside request answered locally.
  if (process.platform === "linux" && process.env.CI) args.push("--no-sandbox");
  const child = spawn(program, args, { stdio: ["ignore", "ignore", "pipe"] });
  let stderr = "";
  child.stderr.on("data", (chunk) => (stderr = (stderr + chunk).slice(-4000)));
  const exited = new Promise((resolve) => child.once("exit", (code) => resolve(code)));

  const portFile = join(profile, "DevToolsActivePort");
  const deadline = Date.now() + 30_000;
  for (;;) {
    if (isFile(portFile)) {
      const [port, path] = readFileSync(portFile, "utf8").split(/\r?\n/);
      if (port && path) return { child, profile, exited, url: `ws://127.0.0.1:${port}${path}` };
    }
    if (child.exitCode != null) throw new Error(`Chrome exited (${child.exitCode}) before it was ready:\n${stderr}`);
    if (Date.now() > deadline) throw new Error(`Chrome did not open its DevTools port within 30 s:\n${stderr}`);
    await new Promise((r) => setTimeout(r, 100));
  }
}

// A DevTools protocol connection to the browser, with flat sessions per page.
class Cdp {
  constructor(url) {
    this.url = url;
    this.nextId = 0;
    this.pending = new Map();
    this.listeners = new Set();
  }
  open() {
    return new Promise((resolve, reject) => {
      this.ws = new WebSocket(this.url);
      this.ws.onopen = () => resolve();
      this.ws.onerror = () => reject(new Error(`could not connect to Chrome at ${this.url}`));
      this.ws.onmessage = (event) => this.receive(JSON.parse(event.data));
      this.ws.onclose = () => {
        for (const call of this.pending.values()) call.reject(new Error(`${call.method}: Chrome closed the connection`));
        this.pending.clear();
      };
    });
  }
  receive(message) {
    if (message.id) {
      const call = this.pending.get(message.id);
      if (!call) return;
      this.pending.delete(message.id);
      if (message.error) call.reject(new Error(`${call.method}: ${message.error.message}`));
      else call.resolve(message.result);
      return;
    }
    for (const listener of [...this.listeners]) listener(message);
  }
  send(method, params = {}, sessionId) {
    const id = ++this.nextId;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject, method });
      this.ws.send(JSON.stringify(sessionId ? { id, method, params, sessionId } : { id, method, params }));
    });
  }
  on(listener) {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  close() {
    this.ws?.close();
  }
}

// ---------- requests that would leave the computer ----------

const PNG_1PX = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";
const answeredLocally = [];

function outsideAnswer(request, version) {
  const url = new URL(request.url);
  const json = (data) => ({ status: 200, type: "application/json; charset=utf-8", body: Buffer.from(JSON.stringify(data)).toString("base64") });
  if (request.method === "OPTIONS") return { status: 204 };
  if (url.hostname === "api.github.com" && url.pathname === "/repos/Benpiaz/piaz-switch") return json({ stargazers_count: 321 });
  if (url.hostname === "api.github.com" && url.pathname === "/repos/Benpiaz/piaz-switch/releases") {
    return json([{ tag_name: `v${version}`, draft: false, prerelease: false, assets: [{ name: "PiazSwitch-windows-x64-setup.exe", download_count: 1000 }] }]);
  }
  if (url.hostname === "fonts.googleapis.com") return { status: 200, type: "text/css; charset=utf-8", body: "" };
  if (url.hostname.endsWith("posthog.com")) return { status: 200, type: "text/javascript; charset=utf-8", body: "" };
  if (url.hostname === "github.com" && url.pathname.endsWith(".png")) return { status: 200, type: "image/png", body: PNG_1PX };
  return { status: 204 };
}

// ---------- a page ----------

const UA = {
  windows: {
    userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
    platform: "Win32",
    meta: { platform: "Windows", platformVersion: "10.0.0" },
  },
  linux: {
    userAgent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
    platform: "Linux x86_64",
    meta: { platform: "Linux", platformVersion: "6.0.0" },
  },
};

const consoleErrors = [];

class Page {
  static async open(cdp, origin, version, { language = "en-US", width = 1280, os = "linux" } = {}) {
    const { browserContextId } = await cdp.send("Target.createBrowserContext", { disposeOnDetach: true });
    const { targetId } = await cdp.send("Target.createTarget", { url: "about:blank", browserContextId });
    const { sessionId } = await cdp.send("Target.attachToTarget", { targetId, flatten: true });
    const page = new Page(cdp, origin, version, sessionId, targetId, browserContextId);
    await page.setup(language, width, os);
    return page;
  }

  constructor(cdp, origin, version, sessionId, targetId, browserContextId) {
    Object.assign(this, { cdp, origin, version, sessionId, targetId, browserContextId });
    // Main-frame history: every new document (URL), every same-document URL
    // change (history API, fragment), and every load event.
    this.navigations = [];
    this.sameDocument = [];
    this.loads = 0;
    // Every navigation the page asked for itself (see event()).
    this.requested = [];
    this.mainFrameId = null;
    this.expected404 = new Set();
    this.off = cdp.on((message) => message.sessionId === sessionId && this.event(message));
  }

  send(method, params) {
    return this.cdp.send(method, params, this.sessionId);
  }

  event({ method, params }) {
    if (method === "Fetch.requestPaused") return this.route(params).catch(() => {});
    if (method === "Page.frameNavigated" && !params.frame.parentId) {
      this.mainFrameId = params.frame.id;
      this.navigations.push(params.frame.url);
    }
    // Navigations the page asks for itself, straight from DevTools rather than
    // from what loads after: a script setting or replacing location, a meta or
    // header refresh (scheduled, however far ahead), a form or a scripted click
    // (frameRequestedNavigation, frameScheduledNavigation), and a same-document
    // URL change (history API, fragment). Our own Page.navigate is
    // browser-initiated and shows up in neither of the first two.
    if ((method === "Page.frameRequestedNavigation" || method === "Page.frameScheduledNavigation") && params.frameId === this.mainFrameId) {
      this.requested.push(`${method.slice("Page.".length)} (${params.reason}${params.delay ? `, in ${params.delay} s` : ""}) → ${params.url}`);
    }
    if (method === "Page.navigatedWithinDocument" && params.frameId === this.mainFrameId) {
      this.sameDocument.push(params.url);
      this.requested.push(`navigatedWithinDocument → ${params.url}`);
    }
    if (method === "Page.loadEventFired") this.loads++;
    const where = this.navigations.at(-1) ?? "about:blank";
    if (method === "Runtime.exceptionThrown") consoleErrors.push(`${where}: ${params.exceptionDetails.exception?.description ?? params.exceptionDetails.text}`);
    if (method === "Runtime.consoleAPICalled" && (params.type === "error" || params.type === "assert")) {
      consoleErrors.push(`${where}: console.${params.type}(${params.args.map((a) => a.value ?? a.description ?? "").join(" ")})`);
    }
    if (method === "Log.entryAdded" && params.entry.level === "error") {
      const { entry } = params;
      const expected = entry.source === "network" && entry.url && this.expected404.has(new URL(entry.url).pathname) && /status of 404/.test(entry.text);
      if (!expected) consoleErrors.push(`${where}: ${entry.text}${entry.url ? ` (${entry.url})` : ""}`);
    }
  }

  async route({ requestId, request }) {
    if (request.url.startsWith(this.origin + "/")) return this.send("Fetch.continueRequest", { requestId });
    answeredLocally.push(request.url);
    const answer = outsideAnswer(request, this.version);
    const headers = [
      { name: "Access-Control-Allow-Origin", value: "*" },
      { name: "Access-Control-Allow-Headers", value: "*" },
    ];
    if (answer.type) headers.push({ name: "Content-Type", value: answer.type });
    return this.send("Fetch.fulfillRequest", { requestId, responseCode: answer.status, responseHeaders: headers, body: answer.body ?? "" });
  }

  async setup(language, width, os) {
    await this.send("Fetch.enable", { patterns: [{ urlPattern: "*", requestStage: "Request" }] });
    await this.send("Page.enable");
    // Known before the first load, so a navigation the page asks for is never missed.
    this.mainFrameId = (await this.send("Page.getFrameTree")).frameTree.frame.id;
    await this.send("Runtime.enable");
    await this.send("Log.enable");
    await this.send("Page.addScriptToEvaluateOnNewDocument", {
      source: `(() => {
        const language = ${JSON.stringify(language)};
        Object.defineProperty(Navigator.prototype, "language", { get: () => language, configurable: true });
        Object.defineProperty(Navigator.prototype, "languages", { get: () => [language], configurable: true });
      })();`,
    });
    await this.send("Emulation.setDeviceMetricsOverride", { width, height: 900, deviceScaleFactor: 1, mobile: false });
    const ua = UA[os];
    await this.send("Emulation.setUserAgentOverride", {
      userAgent: ua.userAgent,
      platform: ua.platform,
      acceptLanguage: language,
      userAgentMetadata: {
        brands: [
          { brand: "Chromium", version: "130" },
          { brand: "Not?A_Brand", version: "99" },
        ],
        fullVersion: "130.0.0.0",
        platform: ua.meta.platform,
        platformVersion: ua.meta.platformVersion,
        architecture: "x86",
        model: "",
        mobile: false,
        bitness: "64",
        wow64: false,
      },
    });
  }

  waitFor(method, what) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        off();
        reject(new Error(`timed out waiting for ${what}`));
      }, TIMEOUT_MS);
      const off = this.cdp.on((message) => {
        if (message.sessionId !== this.sessionId || message.method !== method) return;
        clearTimeout(timer);
        off();
        resolve(message.params);
      });
    });
  }

  // Lets the page's own timers and fetches (GitHub numbers, the hint bar) run.
  async settle() {
    await this.eval("document.fonts.ready.then(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(r, 150)))))");
  }

  async goto(path, { expect404 = false } = {}) {
    if (expect404) this.expected404.add(new URL(path, this.origin).pathname);
    const loaded = this.waitFor("Page.loadEventFired", `${path} to load`);
    const result = await this.send("Page.navigate", { url: this.origin + path });
    if (result.errorText) throw new Error(`${path}: ${result.errorText}`);
    await loaded;
    await this.settle();
  }

  // Loads `path`, watches it for NAV_WATCH_MS, and reports what happened on the
  // way: a page that redirects or navigates on load shows up as a second
  // main-frame navigation, a second load, a same-document URL change, or a final
  // path other than the one asked for. `mark` is where this visit starts in the
  // page's records, for requestedSince().
  async gotoOnce(path, options) {
    const mark = { navigations: this.navigations.length, sameDocument: this.sameDocument.length, loads: this.loads, requested: this.requested.length };
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    let error = null;
    try {
      await this.goto(path, options);
      // Time for anything the page's scripts might do late (a timer, a fetch).
      await sleep(NAV_WATCH_MS);
    } catch (e) {
      // A navigation away cuts the page's settling short ("Inspected target
      // navigated"). Wait for every document it started to load, so the next
      // checks run on a page that holds still, and report it.
      error = e.message;
      const deadline = Date.now() + TIMEOUT_MS;
      while (this.loads - mark.loads < this.navigations.length - mark.navigations && Date.now() < deadline) await sleep(50);
      await sleep(HOLD_STILL_MS);
    }
    const navigations = this.navigations.slice(mark.navigations);
    const sameDocument = this.sameDocument.slice(mark.sameDocument);
    const loads = this.loads - mark.loads;
    const finalPath = await this.eval("location.pathname").catch((e) => `(unreadable: ${e.message})`);
    const ok = !error && navigations.length === 1 && navigations[0] === this.origin + path && sameDocument.length === 0 && loads === 1 && finalPath === path;
    return { mark, ok, detail: JSON.stringify({ navigations, sameDocument, loads, finalPath, ...(error ? { error } : {}) }) };
  }

  // Every navigation the page asked for itself since `mark` (from gotoOnce):
  // call it last, just before leaving the page, so it covers the whole time the
  // page was open. The round trip first lets every event sent before it arrive.
  async requestedSince(mark) {
    await this.eval("0").catch(() => {});
    return this.requested.slice(mark.requested);
  }

  async eval(expression) {
    const { result, exceptionDetails } = await this.send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
    if (exceptionDetails) throw new Error(`${expression.slice(0, 80)}: ${exceptionDetails.exception?.description ?? exceptionDetails.text}`);
    return result.value;
  }

  // A real mouse click in the middle of the element, after checking nothing
  // covers it there.
  async click(selector) {
    const box = await this.eval(`(() => {
      const el = document.querySelector(${JSON.stringify(selector)});
      if (!el) return null;
      el.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
      const r = el.getBoundingClientRect();
      const x = r.left + r.width / 2, y = r.top + r.height / 2;
      const hit = document.elementFromPoint(x, y);
      return { x, y, onTop: !!hit && (hit === el || el.contains(hit)) };
    })()`);
    if (!box) throw new Error(`${selector} is not on the page`);
    if (!box.onTop) throw new Error(`${selector} is covered by another element`);
    for (const type of ["mousePressed", "mouseReleased"]) {
      await this.send("Input.dispatchMouseEvent", { type, x: box.x, y: box.y, button: "left", clickCount: 1 });
    }
  }

  async clickAndLoad(selector) {
    const loaded = this.waitFor("Page.loadEventFired", `the page after clicking ${selector}`);
    await this.click(selector);
    await loaded;
    await this.settle();
  }

  async close() {
    this.off();
    await this.cdp.send("Target.closeTarget", { targetId: this.targetId }).catch(() => {});
    await this.cdp.send("Target.disposeBrowserContext", { browserContextId: this.browserContextId }).catch(() => {});
  }
}

// ---------- checks ----------

const results = [];
function check(name, ok, detail = "") {
  results.push({ name, ok: !!ok, detail });
}
async function step(name, fn) {
  try {
    await fn();
  } catch (error) {
    check(name, false, error.message);
  }
}

const HINT = `(() => {
  const bar = document.querySelector(".lang-hint");
  if (!bar) return null;
  const link = bar.querySelector("a");
  return { lang: bar.getAttribute("lang"), text: bar.querySelector("p").textContent, href: link.getAttribute("href"), close: bar.querySelector("button").getAttribute("aria-label") };
})()`;
const SAVED = `(() => { try { return localStorage.getItem("lang"); } catch (e) { return "error: " + e.message; } })()`;

async function run() {
  if (typeof WebSocket !== "function" || typeof fetch !== "function") throw new Error(`Node ${process.version} has no global WebSocket or fetch: use Node 22 or later.`);
  if (!isFile(join(DIST, "index.html"))) throw new Error(`${DIST} has no index.html: run \`node build.mjs\` first.`);
  const { GUIDES } = await import(pathToFileURL(join(SITE_DIR, "pages.mjs")).href);
  const { parseChangelog } = await import(pathToFileURL(join(SITE_DIR, "build.mjs")).href);
  const { version } = parseChangelog(readFileSync(join(SITE_DIR, "..", "CHANGELOG.md"), "utf8"));

  const program = findChrome();
  const server = await startServer();
  const origin = `http://127.0.0.1:${server.address().port}`;
  const chrome = await launchChrome(program).catch(async (error) => {
    await new Promise((r) => server.close(r));
    throw error;
  });
  const cdp = new Cdp(chrome.url);
  try {
    await cdp.open();
    const { product } = await cdp.send("Browser.getVersion");
    console.log(`e2e.mjs: ${product} (${program}), serving ${DIST} at ${origin}`);
    await cdp.send("Browser.setDownloadBehavior", { behavior: "deny" });
    const open = (options) => Page.open(cdp, origin, version, options);

    // (6) Status codes and redirects, as Cloudflare serves them.
    await step("status codes", async () => {
      for (const [path, status, marker] of [
        ["/", 200, '<html lang="vi" data-lang="vi">'],
        ["/en/", 200, '<html lang="en" data-lang="en">'],
        ["/does-not-exist", 404, "Không có trang này"],
        ["/en/does-not-exist", 404, "This page doesn't exist"],
        ["/en/guides/no-such-guide/", 404, "This page doesn't exist"],
      ]) {
        const res = await fetch(origin + path, { redirect: "manual" });
        const body = await res.text();
        check(`${path} answers ${status}`, res.status === status && body.includes(marker), `got ${res.status}`);
      }
      for (const [path, location] of [
        ["/en", "/en/"],
        ["/guides", "/guides/"],
        [`/en/guides/${GUIDES[0].slug}`, `/en/guides/${GUIDES[0].slug}/`],
      ]) {
        const res = await fetch(origin + path, { redirect: "manual" });
        check(`${path} redirects to ${location}`, res.status >= 300 && res.status < 400 && res.headers.get("location") === location, `got ${res.status} ${res.headers.get("location")}`);
      }
      const page = await open({ language: "en-US" });
      await page.goto("/en");
      check("a browser asking for /en lands on /en/", (await page.eval("location.pathname")) === "/en/" && (await page.eval("document.documentElement.lang")) === "en");
      await page.close();
    });

    // (1) The hint bar.
    await step("hint bar", async () => {
      let page = await open({ language: "en-US" });
      await page.goto("/");
      let hint = await page.eval(HINT);
      check("en-US on / shows the English hint linking to /en/", hint && hint.lang === "en" && hint.text === "This page is also in English." && hint.href === "/en/" && hint.close === "Close", JSON.stringify(hint));
      await new Promise((r) => setTimeout(r, 400));
      const loads = page.navigations.filter((url) => url.startsWith(origin));
      const requested = await page.requestedSince({ requested: 0 });
      check("no redirect or navigation on load", (await page.eval("location.pathname")) === "/" && loads.length === 1 && loads[0] === `${origin}/` && requested.length === 0, [...loads, ...requested].join(", "));
      await page.close();

      page = await open({ language: "vi-VN" });
      await page.goto("/");
      check("vi-VN on / shows no hint", (await page.eval(HINT)) === null);
      await page.goto("/en/");
      hint = await page.eval(HINT);
      check("vi-VN on /en/ shows the Vietnamese hint linking to /", hint && hint.lang === "vi" && hint.text === "Trang này có bản tiếng Việt." && hint.href === "/" && hint.close === "Đóng", JSON.stringify(hint));
      await page.close();

      page = await open({ language: "en-US" });
      await page.goto("/");
      await page.click(".lang-hint-close");
      check("closing the hint saves the page's language and removes the bar", (await page.eval(SAVED)) === "vi" && (await page.eval(HINT)) === null);
      await page.goto("/guides/");
      check("after closing it, the next Vietnamese page shows no hint", (await page.eval(HINT)) === null);
      await page.close();

      page = await open({ language: "en-US" });
      await page.goto("/");
      await page.clickAndLoad(".lang-hint a");
      check("the hint link goes to /en/ and saves English", (await page.eval("location.pathname")) === "/en/" && (await page.eval(SAVED)) === "en" && (await page.eval(HINT)) === null);
      await page.close();
    });

    // (2) The VI/EN link on a guide.
    await step("language link", async () => {
      const slug = "codex-multiple-accounts";
      const page = await open({ language: "en-US" });
      await page.goto(`/en/guides/${slug}/`);
      await page.clickAndLoad(".lang-toggle");
      check(`the VI/EN link on /en/guides/${slug}/ opens /guides/${slug}/ and saves Vietnamese`, (await page.eval("location.pathname")) === `/guides/${slug}/` && (await page.eval("document.documentElement.lang")) === "vi" && (await page.eval(SAVED)) === "vi");
      await page.close();
    });

    // (3) Every page, at 360px, with a browser in each language: no sideways
    // scrolling (with the hint bar showing where it can: the browser speaks the
    // other language), the hint bar only on a language mismatch, and (1) no
    // redirect or navigation on load, and no navigation the page asks for at any
    // time while it is open (each page is watched for NAV_WATCH_MS at least).
    await step("every page at 360px", async () => {
      const paths = {
        vi: ["/", "/guides/", ...GUIDES.map((g) => `/guides/${g.slug}/`), "/does-not-exist"],
        en: ["/en/", "/en/guides/", ...GUIDES.map((g) => `/en/guides/${g.slug}/`), "/en/does-not-exist"],
      };
      for (const language of ["en-US", "vi-VN"]) {
        const page = await open({ language, width: 360 });
        for (const [lang, list] of Object.entries(paths)) {
          const mismatch = !language.startsWith(lang);
          for (const path of list) {
            const missing = path.endsWith("does-not-exist");
            const load = await page.gotoOnce(path, { expect404: missing });
            const where = `${path} (browser ${language})`;
            check(`${where}: one load, no redirect or navigation`, load.ok, load.detail);
            const { scrollWidth, hint, h1 } = await page.eval(`({ scrollWidth: document.documentElement.scrollWidth, hint: !!document.querySelector(".lang-hint"), h1: document.querySelector("h1")?.textContent.trim() })`);
            check(`${where} at 360px: no sideways scroll`, scrollWidth <= 360, `scrollWidth ${scrollWidth}`);
            if (missing) check(`${where}: the ${lang === "vi" ? "Vietnamese" : "English"} 404 page, with no hint bar`, h1 === (lang === "vi" ? "Không có trang này" : "This page doesn't exist") && !hint, JSON.stringify({ h1, hint }));
            else check(`${where}: the hint bar ${mismatch ? "shows" : "doesn't show"}`, hint === mismatch);
            // Last, just before the next page: from the request through the watch and the checks above.
            const requested = await page.requestedSince(load.mark);
            check(`${where}: the page never asks to navigate while it is open`, requested.length === 0, requested.join("\n      "));
          }
        }
        await page.close();
      }
      // The home pages again as Windows sees them: the hero button says "Download for Windows".
      for (const [path, language] of [
        ["/", "vi-VN"],
        ["/en/", "en-US"],
      ]) {
        const page = await open({ language, width: 360, os: "windows" });
        await page.goto(path);
        const scrollWidth = await page.eval("document.documentElement.scrollWidth");
        check(`${path} at 360px on Windows: no sideways scroll`, scrollWidth <= 360, `scrollWidth ${scrollWidth}`);
        await page.close();
      }
    });

    // (4) The Windows download flow, in both languages.
    await step("Windows download", async () => {
      for (const [path, language, words] of [
        ["/en/", "en-US", { label: "Download for Windows", title: "Downloading Piaz Switch…", guide: "Install on Windows" }],
        ["/", "vi-VN", { label: "Tải cho Windows", title: "Đang tải Piaz Switch…", guide: "Cài đặt trên Windows" }],
      ]) {
        const page = await open({ language, os: "windows" });
        await page.goto(path);
        const hero = await page.eval(`(() => { const a = document.querySelector(".hero [data-primary-download]"); return { href: a.href, label: a.querySelector("[data-primary-label]").textContent.trim() }; })()`);
        check(`${path} on Windows: the hero button downloads the installer`, hero.href.endsWith("/releases/latest/download/PiazSwitch-windows-x64-setup.exe") && hero.label === words.label, JSON.stringify(hero));
        // Keep the browser from following the download link; the page's own
        // click handlers still run.
        await page.eval(`window.__e2e = { prevented: [] }; window.addEventListener("click", (e) => {
          const a = e.target.closest && e.target.closest('a[href*="/releases/latest/download/"]');
          if (a) { e.preventDefault(); window.__e2e.prevented.push(a.href); }
        }, true); true`);
        const before = page.navigations.length;
        await page.click(".hero [data-primary-download]");
        const dialog = await page.eval(`new Promise((resolve) => {
          const start = Date.now();
          (function poll() {
            const d = document.getElementById("install-dialog");
            if (d.open || Date.now() - start > 3000) return resolve({
              open: d.open,
              title: d.querySelector("#install-title").textContent.trim(),
              guides: [...d.querySelectorAll("[data-guide]")].map((b) => [b.getAttribute("data-guide"), !b.hidden && b.getClientRects().length > 0]),
              heading: d.querySelector('[data-guide="win-setup"] h3').textContent.trim(),
              retry: d.querySelector("[data-install-retry]").href,
              prevented: window.__e2e.prevented,
            });
            setTimeout(poll, 50);
          })();
        })`);
        const visible = Object.fromEntries(dialog.guides);
        check(`${path} on Windows: clicking it opens the install dialog in the page's language`, dialog.open && dialog.title === words.title && dialog.heading === words.guide, JSON.stringify({ open: dialog.open, title: dialog.title, heading: dialog.heading }));
        check(`${path} on Windows: only the win-setup guide is visible`, visible["win-setup"] === true && visible["win-portable"] === false && visible.mac === false, JSON.stringify(dialog.guides));
        check(`${path} on Windows: the retry link is the installer, and the page didn't navigate`, dialog.retry === hero.href && dialog.prevented.length === 1 && page.navigations.length === before, JSON.stringify({ retry: dialog.retry, prevented: dialog.prevented }));
        await page.close();
      }
    });

    // (5) Not one console error or uncaught exception on any page.
    check("no console errors or uncaught exceptions on any page", consoleErrors.length === 0, consoleErrors.join("\n      "));
  } finally {
    await cdp.send("Browser.close").catch(() => {});
    cdp.close();
    if (chrome.child.exitCode == null) {
      const timer = setTimeout(() => chrome.child.kill(), 5000);
      await chrome.exited;
      clearTimeout(timer);
    }
    rmSync(chrome.profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    await new Promise((r) => server.close(r));
  }
}

const watchdog = setTimeout(() => {
  console.error("e2e.mjs: gave up after 5 minutes");
  process.exit(1);
}, 300_000);

run()
  .then(() => {
    clearTimeout(watchdog);
    for (const r of results) console.log(`${r.ok ? "PASS" : "FAIL"}  ${r.name}${r.ok || !r.detail ? "" : `\n      ${r.detail}`}`);
    const failed = results.filter((r) => !r.ok).length;
    const hosts = [...new Set(answeredLocally.map((u) => new URL(u).hostname))].sort();
    console.log(`e2e.mjs: ${results.length} checks, ${results.length - failed} passed, ${failed} failed; ${answeredLocally.length} outside requests answered locally (${hosts.join(", ") || "none"}), none sent.`);
    process.exit(failed || !results.length ? 1 : 0);
  })
  .catch((error) => {
    clearTimeout(watchdog);
    console.error(`e2e.mjs: ${error.message}`);
    process.exit(1);
  });
