// Tests for build.mjs and the site it builds. Run: node --test (in site/).
// Everything runs offline: the site is built into a temp folder.

import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, test } from "node:test";
import vm from "node:vm";

import {
  BuildError,
  SITE_DIR,
  applyLangAttributes,
  build,
  checkLinks,
  checkPlaceholders,
  isoLocal,
  lastModified,
  newerDate,
  pageDate,
  parseAttributes,
  parseChangelog,
  releaseDateTime,
  resolveIncludes,
  stripLang,
} from "./build.mjs";
import { GUIDES, PAGES, SITE } from "./pages.mjs";

const CHANGELOG = readFileSync(join(SITE_DIR, "..", "CHANGELOG.md"), "utf8");
const VERSION = parseChangelog(CHANGELOG);
const KEY = JSON.parse(readFileSync(join(SITE_DIR, "indexnow.json"), "utf8")).key;
const temps = [];

function tempDir(prefix) {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  temps.push(dir);
  return dir;
}

let out;
let result;
before(async () => {
  out = tempDir("piaz-site-build-");
  result = await build({ outDir: out });
});
after(() => {
  for (const dir of temps) rmSync(dir, { recursive: true, force: true });
});

// ---------- helpers ----------

const read = (rel) => readFileSync(join(out, rel), "utf8");
const pageFile = (path) => (path.endsWith("/") ? path + "index.html" : path).replace(/^\//, "");
const pageHtml = (path) => read(pageFile(path));
const indexable = () => PAGES.filter((p) => !p.noindex);
const everyPage = () => PAGES.flatMap((page) => ["vi", "en"].map((lang) => ({ page, lang, path: page.path[lang] })));
const other = (lang) => (lang === "vi" ? "en" : "vi");

function decode(text) {
  return text
    .replace(/&nbsp;/g, " ")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, "&");
}
function textOf(html) {
  return decode(
    html
      .replace(/<script[\s\S]*?<\/script>/gi, " ")
      .replace(/<style[\s\S]*?<\/style>/gi, " ")
      .replace(/<[^>]+>/g, " "),
  )
    .replace(/\s+/g, " ")
    .trim();
}
const wordCount = (text) => text.split(/\s+/).filter(Boolean).length;
const bodyOf = (html) => html.slice(html.indexOf("<body"), html.lastIndexOf("</body>"));
const headOf = (html) => html.slice(0, html.indexOf("</head>"));
function attr(tag, name) {
  const m = new RegExp(`\\s${name}="([^"]*)"`).exec(tag);
  return m ? decode(m[1]) : null;
}
function meta(html, key, value) {
  const tag = new RegExp(`<meta ${key}="${value}" content="([^"]*)"`).exec(html);
  return tag ? decode(tag[1]) : null;
}
const titleOf = (html) => decode(/<title>([^<]*)<\/title>/.exec(html)[1]);
const canonicalOf = (html) => (/<link rel="canonical" href="([^"]+)"/.exec(html) || [])[1];
function alternates(html) {
  return Object.fromEntries([...html.matchAll(/<link rel="alternate" hreflang="([^"]+)" href="([^"]+)"/g)].map((m) => [m[1], m[2]]));
}
function jsonLd(html) {
  const scripts = [...html.matchAll(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/g)];
  return scripts.map((m) => JSON.parse(m[1]));
}
const nodeOf = (graph, type) => graph["@graph"].find((n) => n["@type"] === type);
function articleOf(html) {
  const m = /<article class="article">([\s\S]*?)<\/article>/.exec(html);
  assert.ok(m, "the page has an <article class=\"article\">");
  return m[1];
}
const sitemapEntries = () => [...read("sitemap.xml").matchAll(/<loc>([^<]+)<\/loc>\s*<lastmod>([^<]+)<\/lastmod>/g)].map((m) => ({ loc: m[1], lastmod: m[2] }));
const W3C_DATETIME = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$/;

// A copy of the site sources (and CHANGELOG) in a temp folder, to break on purpose.
function copySite(change) {
  const root = tempDir("piaz-site-copy-");
  cpSync(SITE_DIR, join(root, "site"), {
    recursive: true,
    filter: (src) => !/[\\/](dist|node_modules|\.wrangler)([\\/]|$)/.test(src.slice(SITE_DIR.length)),
  });
  writeFileSync(join(root, "CHANGELOG.md"), CHANGELOG);
  cpSync(join(SITE_DIR, "..", "telemetry"), join(root, "telemetry"), { recursive: true });
  change(root);
  return root;
}
function runBuild(root) {
  return spawnSync(process.execPath, [join(root, "site", "build.mjs")], { encoding: "utf8" });
}

// ---------- template rules ----------

describe("template rules", () => {
  test("a stripped element takes nested elements with the same tag along", () => {
    const html = '<span lang="en">A <span class="x">B</span> C</span><span lang="vi">D</span>';
    const kept = stripLang(html, "vi", "test.html");
    assert.equal(kept, '<span lang="vi">D</span>');
    for (const gone of ["A", "B", "C"]) assert.ok(!kept.includes(gone));
  });

  test("the strip works on any tag, keeps the page's language and drops void elements", () => {
    const html = '<div lang="en"><div>x</div><p>y</p></div><p lang="vi">z <b>w</b></p><img lang="en" src="/a.png" alt="" />';
    assert.equal(stripLang(html, "vi", "test.html"), '<p lang="vi">z <b>w</b></p>');
    assert.equal(stripLang(html, "en", "test.html"), '<div lang="en"><div>x</div><p>y</p></div><img lang="en" src="/a.png" alt="" />');
  });

  test("hreflang is not a lang attribute", () => {
    const html = '<a href="/en/" hreflang="en">EN</a>';
    assert.equal(stripLang(html, "vi", "test.html"), html);
  });

  test("lang= inside another attribute's value is not a lang attribute", () => {
    for (const html of [`<a title='x lang="en"' href="/">keep</a>`, '<div data-x="foo lang=en">keep</div>', '<a href="/en/" hreflang="en">keep</a>']) {
      assert.equal(stripLang(html, "vi", "test.html"), html);
      assert.equal(stripLang(`<p>${html}</p>`, "vi", "test.html"), `<p>${html}</p>`);
    }
    // A real lang attribute is still found, quoted or not, in any case, beside other attributes.
    assert.equal(stripLang(`<p class="a" lang="en">x</p><p lang=en>y</p><p LANG='en' title="lang=vi">z</p>keep`, "vi", "test.html"), "keep");
    assert.equal(stripLang(`<a title='x lang="en"' lang="vi" href="/">gone</a>keep`, "en", "test.html"), "keep");
  });

  test("attributes are read name by name, values whole", () => {
    assert.deepEqual(
      parseAttributes(` title='x lang="en"' href="/" hidden data-x=y alt:vi="a b"`).map((a) => [a.name, a.value]),
      [
        ["title", 'x lang="en"'],
        ["href", "/"],
        ["hidden", null],
        ["data-x", "y"],
        ["alt:vi", "a b"],
      ],
    );
  });

  test('lang="en-US" and other variants are content, kept on both pages', () => {
    const html = '<p>Trích: <span lang="en-US">“quoted”</span> và <q lang="vi-VN">x</q></p>';
    assert.equal(stripLang(html, "vi", "test.html"), html);
    assert.equal(stripLang(html, "en", "test.html"), html);
  });

  test("NAME:vi / NAME:en attributes become NAME in the page's language", () => {
    const html = '<img src="/a.png" alt:vi="ảnh" alt:en="image" />';
    const en = applyLangAttributes(html, "en", "test.html");
    assert.equal(en, '<img src="/a.png" alt="image" />');
    assert.ok(!/alt:(vi|en)/.test(en));
    assert.equal(applyLangAttributes(html, "vi", "test.html"), '<img src="/a.png" alt="ảnh" />');
    // The other language's attribute may come first; text inside values is left alone.
    assert.equal(applyLangAttributes(`<a title:en="E" data-x='alt:vi="no"' title:vi="V">x</a>`, "vi", "test.html"), `<a data-x='alt:vi="no"' title="V">x</a>`);
  });

  test("a NAME:vi or NAME:en attribute without its partner is an error naming the file and the attribute", () => {
    for (const [html, missing] of [
      ['<img src="/a.png" alt:vi="ảnh" />', /alt:vi.*alt:en/],
      ['<nav aria-label:en="Main"></nav>', /aria-label:en.*aria-label:vi/],
    ]) {
      assert.throws(
        () => applyLangAttributes(html, "en", "partials/x.html"),
        (e) => e instanceof BuildError && /partials\/x\.html/.test(e.message) && missing.test(e.message),
      );
    }
  });

  test("an unknown placeholder is an error naming it and the file", () => {
    assert.throws(() => checkPlaceholders("<p>{{nope}}</p>", "layouts/x.html"), (e) => e instanceof BuildError && /nope/.test(e.message) && /layouts\/x\.html/.test(e.message));
    assert.doesNotThrow(() => checkPlaceholders("{{home}} {{version}} {{updated}}", "x.html"));
  });

  test("a missing include is an error naming the partial", () => {
    assert.throws(() => resolveIncludes("<!-- @include missing -->", "index.html", () => null), /partials\/missing\.html/);
  });

  test("includes nest one level only", () => {
    const partials = { a: "<!-- @include b -->", b: "<!-- @include c -->", c: "c" };
    assert.throws(() => resolveIncludes("<!-- @include a -->", "index.html", (n) => partials[n]), /nested more than one level/);
    assert.equal(resolveIncludes("<!-- @include b -->", "index.html", (n) => partials[n]).html, "c");
  });

  test("an unclosed language element is an error", () => {
    assert.throws(() => stripLang('<p>ok</p>\n<span lang="en">never closed', "vi", "partials/x.html"), /never closed/);
  });

  test("the version comes from the first released heading, skipping [Unreleased]", () => {
    assert.deepEqual(parseChangelog("# Changelog\n\n## [Unreleased]\n\n## [1.2.3] - 2026-01-02\n\n## [1.2.2] - 2025-12-01\n"), { version: "1.2.3", date: "2026-01-02" });
    assert.throws(() => parseChangelog("# Changelog\n\n## [Unreleased]\n- something\n"), /no released version/);
  });
});

describe("the build fails, naming the problem", () => {
  test("unknown placeholder", () => {
    const root = copySite((r) => {
      const file = join(r, "site", "partials", "footer.html");
      writeFileSync(file, readFileSync(file, "utf8") + "\n<p>{{nope}}</p>\n");
    });
    const run = runBuild(root);
    assert.notEqual(run.status, 0);
    assert.match(run.stderr, /nope/);
    assert.match(run.stderr, /partials\/footer\.html/);
  });

  test("missing include", () => {
    const root = copySite((r) => {
      const file = join(r, "site", "index.html");
      writeFileSync(file, readFileSync(file, "utf8").replace("<!-- @include footer -->", "<!-- @include missing -->"));
    });
    const run = runBuild(root);
    assert.notEqual(run.status, 0);
    assert.match(run.stderr, /missing/);
    assert.match(run.stderr, /partials\/missing\.html/);
  });

  test("unclosed language element", () => {
    const root = copySite((r) => {
      const file = join(r, "site", "layouts", "hub.html");
      writeFileSync(file, readFileSync(file, "utf8").replace("</main>", '<span lang="en">never closed\n    </main>'));
    });
    const run = runBuild(root);
    assert.notEqual(run.status, 0);
    assert.match(run.stderr, /layouts\/hub\.html/);
    assert.match(run.stderr, /never closed/);
    assert.ok(!existsSync(join(root, "site", "dist", "guides", "index.html")), "no truncated page is written");
  });

  test("changelog without a release heading", () => {
    const root = copySite((r) => writeFileSync(join(r, "CHANGELOG.md"), "# Changelog\n\n## [Unreleased]\n\n### Added\n- Something.\n"));
    const run = runBuild(root);
    assert.notEqual(run.status, 0);
    assert.match(run.stderr, /no released version/);
  });

  test("a per-language attribute without its partner", () => {
    const root = copySite((r) => {
      const file = join(r, "site", "partials", "footer.html");
      writeFileSync(file, readFileSync(file, "utf8") + '\n<img src="/assets/icon.png" width="8" height="8" alt:vi="chỉ có tiếng Việt" />\n');
    });
    const run = runBuild(root);
    assert.notEqual(run.status, 0);
    assert.match(run.stderr, /partials\/footer\.html/);
    assert.match(run.stderr, /alt:vi/);
    assert.match(run.stderr, /alt:en/);
  });

  test("an internal link to a page that isn't built", () => {
    const root = copySite((r) => {
      const file = join(r, "site", "partials", "footer.html");
      writeFileSync(file, readFileSync(file, "utf8").replace("{{guides}}codex-multiple-accounts/", "{{guides}}no-such-guide/"));
    });
    const run = runBuild(root);
    assert.notEqual(run.status, 0);
    assert.match(run.stderr, /no-such-guide/);
  });
});

// ---------- pages ----------

describe("pages", () => {
  test("every page is built, in both languages", () => {
    const expected = [
      "index.html",
      "en/index.html",
      "guides/index.html",
      "en/guides/index.html",
      ...GUIDES.flatMap((g) => [`guides/${g.slug}/index.html`, `en/guides/${g.slug}/index.html`]),
      "quyen-rieng-tu/index.html",
      "en/privacy/index.html",
      "404.html",
      "en/404.html",
    ];
    for (const rel of expected) assert.ok(existsSync(join(out, rel)), `${rel} exists`);
    assert.equal(result.pages.length, expected.length);
  });

  test("each page is in its own language only", () => {
    for (const { lang, path } of everyPage()) {
      const html = pageHtml(path);
      assert.match(html, new RegExp(`<html lang="${lang}" data-lang="${lang}">`), path);
      assert.ok(!new RegExp(`\\slang="${other(lang)}"`).test(bodyOf(html)), `${path} has no lang="${other(lang)}" element`);
    }
  });

  test("no template syntax is left in the output", () => {
    for (const { path } of everyPage()) {
      const html = pageHtml(path);
      assert.ok(!html.includes("{{"), `${path}: {{`);
      assert.ok(!html.includes("<!-- @"), `${path}: <!-- @`);
      assert.ok(!/:(vi|en)=/.test(html), `${path}: :vi= / :en=`);
    }
  });

  test('a lang="en-US" quote survives the build on both pages', () => {
    const quote = '<p class="test-quote">Trích: <span lang="en-US">“A quote kept on both pages.”</span></p>';
    const root = copySite((r) => {
      const file = join(r, "site", "partials", "footer.html");
      writeFileSync(file, readFileSync(file, "utf8") + `\n${quote}\n`);
    });
    const run = runBuild(root);
    assert.equal(run.status, 0, run.stderr);
    for (const rel of ["index.html", "en/index.html", "guides/codex-multiple-accounts/index.html", "en/guides/codex-multiple-accounts/index.html"]) {
      assert.ok(readFileSync(join(root, "site", "dist", rel), "utf8").includes(quote), rel);
    }
    // And the Vietnamese guides mark their English quotes that way.
    assert.match(pageHtml("/guides/claude-code-usage-limits/"), /<span lang="en-US">“The period starts when you send your first message/);
  });

  test("the hero text is the page's language", () => {
    assert.match(textOf(pageHtml("/")), /Piaz Switch là app miễn phí/);
    assert.ok(!/Piaz Switch is a free/.test(textOf(pageHtml("/"))));
    assert.match(textOf(pageHtml("/en/")), /Piaz Switch is a free/);
  });

  test("the VI/EN control links to the same page in the other language", () => {
    const html = pageHtml("/en/guides/codex-multiple-accounts/");
    const link = /<a class="lang-toggle"[^>]*>/.exec(html)[0];
    assert.equal(attr(link, "href"), "/guides/codex-multiple-accounts/");
    assert.equal(attr(link, "hreflang"), "vi");
    assert.ok(attr(link, "aria-label"));
    assert.match(link, /data-lang-link/);
  });

  test("the VI/EN control's accessible name contains its visible text, in the page's language", () => {
    for (const { lang, path } of everyPage()) {
      const [, open, inner] = /(<a class="lang-toggle"[^>]*>)([\s\S]*?)<\/a>/.exec(pageHtml(path));
      const label = attr(open, "aria-label");
      const visible = textOf(inner).split(" ");
      assert.deepEqual(visible, ["VI", "EN"], path);
      for (const word of visible) assert.ok(label.includes(word), `${path}: "${label}" lacks "${word}"`);
      assert.match(label, lang === "vi" ? /tiếng Anh/ : /in Vietnamese/, path);
    }
  });

  test("the wordmarks scroll to the top on the home pages and lead home everywhere else", () => {
    for (const { page, lang, path } of everyPage()) {
      const html = pageHtml(path);
      const hrefs = [...html.matchAll(/<a class="wordmark" href="([^"]*)"/g)].map((m) => m[1]);
      assert.equal(hrefs.length, 2, `${path}: header and footer wordmarks`);
      const expected = page.type === "home" ? "#top" : lang === "vi" ? "/" : "/en/";
      for (const href of hrefs) assert.equal(href, expected, path);
      assert.ok(html.includes('id="top"'), `${path} has #top`);
    }
  });

  test("the language is in the HTML: no inline language picker, no runtime switch", () => {
    for (const { path } of everyPage()) assert.ok(!/localStorage\.getItem\("lang"\)/.test(headOf(pageHtml(path))), path);
    const js = readFileSync(join(SITE_DIR, "main.js"), "utf8");
    assert.ok(!/setLang|data-lang-toggle/.test(js));
    assert.ok(!/location\.(href|assign|replace)\s*=|location\.(assign|replace)\(/.test(js), "main.js never redirects");
    assert.match(js, /This page is also in English\./);
    assert.match(js, /Trang này có bản tiếng Việt\./);
  });
});

// ---------- head ----------

describe("head metadata", () => {
  test("English home metadata", () => {
    const html = pageHtml("/en/");
    assert.equal(titleOf(html), PAGES[0].en.title);
    assert.equal(meta(html, "name", "description"), PAGES[0].en.description);
    assert.equal(canonicalOf(html), "https://openvibecode.dev/en/");
    assert.equal(meta(html, "property", "og:url"), "https://openvibecode.dev/en/");
    assert.equal(meta(html, "property", "og:locale"), "en_US");
    assert.equal(meta(html, "property", "og:locale:alternate"), "vi_VN");
    assert.equal(meta(html, "property", "og:image:width"), "1200");
    assert.equal(meta(html, "property", "og:image:height"), "630");
    assert.ok(meta(html, "property", "og:image:alt"));
    assert.equal(meta(html, "name", "twitter:card"), "summary_large_image");
    assert.equal(meta(html, "name", "author"), "Ben Piaz");
  });

  test("canonical and hreflang are absolute, reciprocal and self-referencing, with x-default English", () => {
    for (const page of indexable()) {
      const vi = SITE.origin + page.path.vi;
      const en = SITE.origin + page.path.en;
      for (const lang of ["vi", "en"]) {
        const html = pageHtml(page.path[lang]);
        const alt = alternates(html);
        assert.deepEqual(alt, { vi, en, "x-default": en }, page.path[lang]);
        assert.equal(canonicalOf(html), lang === "vi" ? vi : en);
        assert.equal(alt[lang], canonicalOf(html));
        assert.equal(meta(html, "property", "og:locale"), SITE.locale[lang]);
      }
    }
  });

  test("the 404 pages are noindex, without hreflang, canonical, og:url or JSON-LD", () => {
    for (const path of ["/404.html", "/en/404.html"]) {
      const html = pageHtml(path);
      assert.match(html, /<meta name="robots" content="noindex" \/>/);
      assert.ok(!html.includes('<link rel="alternate"'), path);
      assert.ok(!html.includes('rel="canonical"'), path);
      assert.equal(meta(html, "property", "og:url"), null, path);
      assert.equal(jsonLd(html).length, 0);
      // They keep the rest of the head block.
      assert.ok(titleOf(html), path);
      assert.ok(meta(html, "name", "description"), path);
      assert.ok(meta(html, "property", "og:title"), path);
      assert.ok(meta(html, "name", "twitter:card"), path);
    }
  });

  test("every indexable page has a canonical and an og:url equal to it", () => {
    for (const page of indexable()) {
      for (const lang of ["vi", "en"]) {
        const html = pageHtml(page.path[lang]);
        assert.equal(canonicalOf(html), SITE.origin + page.path[lang]);
        assert.equal(meta(html, "property", "og:url"), canonicalOf(html), page.path[lang]);
        assert.ok(!html.includes('name="robots"'), page.path[lang]);
      }
    }
  });

  test("titles are 30–65 and descriptions 120–160 characters, all unique", () => {
    const titles = new Set();
    const descriptions = new Set();
    for (const page of indexable()) {
      for (const lang of ["vi", "en"]) {
        const html = pageHtml(page.path[lang]);
        const title = titleOf(html);
        const description = meta(html, "name", "description");
        assert.ok(title.length >= 30 && title.length <= 65, `${page.path[lang]} title is ${title.length} characters`);
        assert.ok(description.length >= 120 && description.length <= 160, `${page.path[lang]} description is ${description.length} characters`);
        assert.ok(title.endsWith(" — Piaz Switch"), title);
        assert.ok(!description.startsWith(title.replace(" — Piaz Switch", "")), `${page.path[lang]} description repeats the title`);
        assert.ok(!titles.has(title), `duplicate title ${title}`);
        assert.ok(!descriptions.has(description), `duplicate description ${description}`);
        titles.add(title);
        descriptions.add(description);
      }
    }
  });
});

// ---------- structured data ----------

describe("JSON-LD", () => {
  test("every indexable page has one valid graph with the right nodes", () => {
    for (const page of indexable()) {
      for (const lang of ["vi", "en"]) {
        const graphs = jsonLd(pageHtml(page.path[lang]));
        assert.equal(graphs.length, 1, page.path[lang]);
        const [graph] = graphs;
        const types = graph["@graph"].map((n) => n["@type"]);
        const expected = ["WebSite", "Person", "SoftwareApplication", "SoftwareSourceCode", page.type === "hub" ? "CollectionPage" : "WebPage"];
        if (page.type !== "home") expected.push("BreadcrumbList");
        if (page.type === "guide") expected.push("TechArticle");
        if (page.type === "hub") expected.push("ItemList");
        assert.deepEqual([...types].sort(), [...expected].sort(), page.path[lang]);
        const ids = graph["@graph"].map((n) => n["@id"]);
        assert.equal(new Set(ids).size, ids.length, "one entity per @id");
        for (const id of ["https://openvibecode.dev/#website", "https://openvibecode.dev/#ben-piaz", "https://openvibecode.dev/#app", "https://openvibecode.dev/#source"]) assert.ok(ids.includes(id), id);
        const webpage = graph["@graph"].find((n) => n["@id"].endsWith("#webpage"));
        assert.equal(webpage.inLanguage, lang);
        assert.equal(webpage.url, SITE.origin + page.path[lang]);
        assert.match(webpage.dateModified, W3C_DATETIME);
        const urls = JSON.stringify(graph).match(/"(url|item|@id|image|license|codeRepository|downloadUrl)":"[^"]*"/g) ?? [];
        for (const u of urls) assert.match(u, /:"https:\/\//, u);
      }
    }
  });

  test("SoftwareApplication facts on /en/", () => {
    const app = nodeOf(jsonLd(pageHtml("/en/"))[0], "SoftwareApplication");
    assert.equal(app.name, "Piaz Switch");
    assert.equal(app.applicationCategory, "DeveloperApplication");
    assert.match(app.operatingSystem, /Windows/);
    assert.match(app.operatingSystem, /macOS/);
    assert.equal(app.offers["@type"], "Offer");
    assert.equal(app.offers.price, "0");
    assert.equal(app.offers.priceCurrency, "USD");
    assert.equal(app.downloadUrl.length, 4);
    for (const url of app.downloadUrl) assert.match(url, /^https:\/\/github\.com\/Benpiaz\/piaz-switch\/releases\/latest\/download\//);
    assert.equal(app.softwareVersion, VERSION.version);
    assert.equal(app.dateModified, VERSION.date);
    assert.equal(app.description, SITE.app.description.en);
    assert.deepEqual(app.featureList, SITE.app.featureList.en);
    assert.deepEqual(app.author, { "@id": "https://openvibecode.dev/#ben-piaz" });
    assert.equal(app.isAccessibleForFree, true);
  });

  test("the app's license is the one its version shipped under; the source's is the current one", () => {
    for (const page of indexable()) {
      for (const lang of ["vi", "en"]) {
        const graph = jsonLd(pageHtml(page.path[lang]))[0];
        const app = nodeOf(graph, "SoftwareApplication");
        assert.equal(app.softwareVersion, VERSION.version);
        assert.ok(app.license.includes(`/blob/v${VERSION.version}/`), `${page.path[lang]}: ${app.license}`);
        assert.equal(app.license, `https://github.com/Benpiaz/piaz-switch/blob/v${VERSION.version}/LICENSE`);
        assert.equal(nodeOf(graph, "SoftwareSourceCode").license, "https://github.com/Benpiaz/piaz-switch/blob/main/LICENSE");
      }
    }
  });

  test("no ratings, reviews, FAQPage, HowTo or 'open source' in any JSON-LD", () => {
    for (const page of indexable()) {
      for (const lang of ["vi", "en"]) {
        const raw = /<script type="application\/ld\+json">([\s\S]*?)<\/script>/.exec(pageHtml(page.path[lang]))[1];
        for (const word of ["aggregateRating", "review", "FAQPage", "HowTo"]) assert.ok(!raw.includes(word), `${page.path[lang]}: ${word}`);
        assert.ok(!/open[\s-]source|mã nguồn mở|unlimited|bypass/i.test(raw), page.path[lang]);
      }
    }
  });

  test("guide article node and breadcrumb on /guides/codex-multiple-accounts/", () => {
    const path = "/guides/codex-multiple-accounts/";
    const graph = jsonLd(pageHtml(path))[0];
    const article = nodeOf(graph, "TechArticle");
    const guide = GUIDES.find((g) => g.slug === "codex-multiple-accounts");
    assert.equal(article.inLanguage, "vi");
    assert.equal(article.headline, guide.vi.h1);
    assert.ok(article.headline.length <= 110);
    assert.equal(article.datePublished, "2026-11-24");
    const lastmod = sitemapEntries().find((e) => e.loc === SITE.origin + path).lastmod;
    assert.equal(article.dateModified, lastmod);
    assert.deepEqual(article.author, { "@id": "https://openvibecode.dev/#ben-piaz" });
    const crumbs = nodeOf(graph, "BreadcrumbList").itemListElement;
    assert.deepEqual(
      crumbs.map((c) => [c.position, c.item]),
      [
        [1, "https://openvibecode.dev/"],
        [2, "https://openvibecode.dev/guides/"],
        [3, "https://openvibecode.dev/guides/codex-multiple-accounts/"],
      ],
    );
    assert.equal(crumbs[0].name, "Trang chủ");
  });

  test("the hub lists every guide, in the same order as its ItemList", () => {
    const html = pageHtml("/en/guides/");
    const list = nodeOf(jsonLd(html)[0], "ItemList").itemListElement;
    assert.deepEqual(
      list.map((i) => i.url),
      GUIDES.map((g) => `https://openvibecode.dev/en/guides/${g.slug}/`),
    );
    const cards = [...html.matchAll(/<a class="card guide-card" href="([^"]+)"/g)].map((m) => m[1]);
    assert.deepEqual(
      cards,
      GUIDES.map((g) => `/en/guides/${g.slug}/`),
    );
  });
});

// ---------- crawler files ----------

describe("crawler files", () => {
  test("sitemap.xml lists the 14 canonical URLs with valid lastmod and nothing else", () => {
    const xml = read("sitemap.xml");
    assert.match(xml, /^<\?xml version="1\.0" encoding="UTF-8"\?>\n<urlset xmlns="http:\/\/www\.sitemaps\.org\/schemas\/sitemap\/0\.9">/);
    const entries = sitemapEntries();
    assert.equal(entries.length, 14);
    assert.equal((xml.match(/<loc>/g) || []).length, 14);
    const canonicals = indexable().flatMap((p) => ["vi", "en"].map((lang) => canonicalOf(pageHtml(p.path[lang]))));
    assert.deepEqual(entries.map((e) => e.loc).sort(), canonicals.sort());
    for (const e of entries) {
      assert.match(e.loc, /^https:\/\/openvibecode\.dev\/.*\/$|^https:\/\/openvibecode\.dev\/$/);
      assert.match(e.lastmod, W3C_DATETIME);
    }
    assert.ok(!/priority|changefreq|hreflang|404|llms/.test(xml));
  });

  test("robots.txt allows everyone, states the content signals and points to the sitemap", () => {
    assert.equal(read("robots.txt"), "User-agent: *\nContent-Signal: search=yes, ai-input=yes, ai-train=yes\nAllow: /\n\nSitemap: https://openvibecode.dev/sitemap.xml\n");
  });

  test("llms.txt passes the Lighthouse rule and lists the guides", () => {
    const text = read("llms.txt");
    const firstLine = text.split("\n").find((line) => line.trim());
    assert.match(firstLine, /^#\s+.+/);
    assert.match(text, /\[[^\]]+\]\(https:\/\/[^)]+\)/);
    assert.ok(text.length > 50);
    for (const heading of ["## Key facts", "## Guides", "## Download", "## Source", "## Optional"]) assert.ok(text.includes(heading), heading);
    assert.match(text, /^> /m);
    for (const guide of GUIDES) assert.ok(text.includes(`(https://openvibecode.dev/en/guides/${guide.slug}/)`), guide.slug);
    // The exact line, from the CHANGELOG: the license line holds "0.6.2" whatever the version.
    assert.ok(text.split("\n").includes(`- Latest version: ${VERSION.version} (${VERSION.date}).`), "the latest-version line");
    assert.ok(!/open[\s-]source|unlimited/i.test(text));
  });

  test("llms.txt states the license history and Google's Antigravity terms", () => {
    const text = read("llms.txt");
    const license = text.split("\n").find((line) => line.startsWith("- License:"));
    assert.match(license, /everything published after 0\.6\.2 is under the Piaz Switch License 1\.0/);
    assert.match(license, /Versions up to 0\.6\.2 shipped under MIT with the Commons Clause/);
    const antigravity = text.split("\n").find((line) => line.startsWith("- Antigravity and Google's terms:"));
    assert.match(antigravity, /\(https:\/\/antigravity\.google\/docs\/faq\)/);
    assert.match(antigravity, /suspension or termination/);
    assert.match(antigravity, /Piaz Switch is third-party software/);
  });

  test("the IndexNow key file holds exactly the key", () => {
    assert.match(KEY, /^[0-9a-f]{32}$/);
    assert.equal(read(`${KEY}.txt`), KEY);
  });

  test("indexnow.mjs --dry-run prints the payload and sends nothing", () => {
    const run = spawnSync(process.execPath, [join(SITE_DIR, "indexnow.mjs"), "--dry-run"], { encoding: "utf8" });
    assert.equal(run.status, 0, run.stderr);
    const body = JSON.parse(run.stdout.slice(run.stdout.indexOf("{")));
    assert.equal(body.host, "openvibecode.dev");
    assert.equal(body.key, KEY);
    assert.equal(body.keyLocation, `https://openvibecode.dev/${KEY}.txt`);
    assert.equal(body.urlList.length, 14);
  });

  test("indexnow.mjs refuses to submit before the key file is live", async () => {
    const { submit } = await import("./indexnow.mjs");
    for (const keyFile of [
      { status: 404, statusText: "Not Found", text: async () => "" },
      { status: 200, statusText: "OK", text: async () => "an old key" },
      null, // the request itself fails
    ]) {
      const calls = [];
      const logged = [];
      const fakeFetch = async (url, options = {}) => {
        calls.push({ url, method: options.method ?? "GET" });
        if (!keyFile) throw new Error("getaddrinfo ENOTFOUND openvibecode.dev");
        return keyFile;
      };
      const code = await submit({ fetchImpl: fakeFetch, log: (line) => logged.push(line) });
      assert.equal(code, 1);
      assert.deepEqual(
        calls.map((c) => [c.method, c.url]),
        [["GET", `https://openvibecode.dev/${KEY}.txt`]],
        "only the key file is fetched; nothing is POSTed",
      );
      assert.ok(!calls.some((c) => c.method === "POST"));
      assert.match(logged.join("\n"), /deploy first/);
    }
  });

  test("indexnow.mjs submits the 14 URLs once the key is live, and passes on 202", async () => {
    const { submit, ENDPOINT } = await import("./indexnow.mjs");
    const posts = [];
    const fakeFetch = async (url, options = {}) => {
      if (options.method === "POST") {
        posts.push({ url, headers: options.headers, body: JSON.parse(options.body) });
        return { status: 202, statusText: "Accepted", text: async () => "" };
      }
      return { status: 200, statusText: "OK", text: async () => KEY };
    };
    assert.equal(await submit({ fetchImpl: fakeFetch, log: () => {} }), 0);
    assert.equal(posts.length, 1);
    assert.equal(posts[0].url, ENDPOINT);
    assert.equal(posts[0].headers["Content-Type"], "application/json; charset=utf-8");
    assert.equal(posts[0].body.urlList.length, 14);
  });
});

describe("page dates", () => {
  const git = (cwd, ...args) => execFileSync("git", ["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false", ...args], { cwd, encoding: "utf8", env: { ...process.env, GIT_COMMITTER_DATE: "2026-11-20T10:11:12+07:00", GIT_AUTHOR_DATE: "2026-11-20T10:11:12+07:00" } }).trim();

  test("committed, unmodified files take the date of their last commit", () => {
    const repo = tempDir("piaz-site-git-");
    git(repo, "init", "-q");
    writeFileSync(join(repo, "page.html"), "<p>one</p>\n");
    git(repo, "add", "page.html");
    git(repo, "commit", "-q", "-m", "one");
    const expected = git(repo, "log", "-1", "--format=%cI", "--", "page.html");
    assert.equal(lastModified(["page.html"], { cwd: repo }), expected);
  });

  test("files with uncommitted changes take the build time", () => {
    const repo = tempDir("piaz-site-git-");
    git(repo, "init", "-q");
    writeFileSync(join(repo, "page.html"), "<p>one</p>\n");
    git(repo, "add", "page.html");
    git(repo, "commit", "-q", "-m", "one");
    writeFileSync(join(repo, "page.html"), "<p>two</p>\n");
    const now = new Date(2026, 10, 24, 9, 30, 0);
    assert.equal(lastModified(["page.html"], { cwd: repo, now }), isoLocal(now));
  });

  test("without git, the newest file time", () => {
    const dir = tempDir("piaz-site-nogit-");
    writeFileSync(join(dir, "a.html"), "a");
    writeFileSync(join(dir, "b.html"), "b");
    utimesSync(join(dir, "a.html"), new Date(2026, 0, 1), new Date(2026, 0, 1));
    utimesSync(join(dir, "b.html"), new Date(2026, 1, 2, 3, 4, 5), new Date(2026, 1, 2, 3, 4, 5));
    const noGit = () => {
      throw new Error("git: not found");
    };
    assert.equal(lastModified(["a.html", "b.html"], { cwd: dir, git: noGit }), isoLocal(new Date(2026, 1, 2, 3, 4, 5)));
  });

  test("isoLocal is a W3C datetime with the local offset", () => {
    assert.match(isoLocal(new Date()), W3C_DATETIME);
  });

  test("a page that shows the version takes the newer of its files' date and the release date", () => {
    const release = releaseDateTime("2026-11-19");
    assert.match(release, W3C_DATETIME);
    assert.equal(release.slice(0, 10), "2026-11-19");
    assert.equal(newerDate("2026-11-01T10:00:00+07:00", release), release);
    assert.equal(newerDate(release, "2026-11-20T08:00:00+07:00"), "2026-11-20T08:00:00+07:00");
    assert.equal(pageDate("2026-11-01T10:00:00+07:00", { showsVersion: true, releaseDate: "2026-11-19" }), release);
    assert.equal(pageDate("2026-11-20T08:00:00+07:00", { showsVersion: true, releaseDate: "2026-11-19" }), "2026-11-20T08:00:00+07:00");
    assert.equal(pageDate("2026-11-01T10:00:00+07:00", { showsVersion: false, releaseDate: "2026-11-19" }), "2026-11-01T10:00:00+07:00");
  });

  test("a release moves lastmod and dateModified of the pages that show the version", async () => {
    const before = "2026-01-02T03:04:05+00:00";
    const after = "2099-01-02T03:04:05+00:00";
    for (const [committed, expected] of [
      [before, releaseDateTime(VERSION.date)],
      [after, after],
    ]) {
      const git = (args) => (args[0] === "status" ? "" : `${committed}\n`);
      const dir = tempDir("piaz-site-dates-");
      const res = await build({ outDir: dir, git });
      for (const p of res.pages) {
        const html = readFileSync(join(dir, p.out), "utf8");
        // What the visitor sees, not the whole file: the head's JSON-LD license
        // URL (/blob/v<version>/LICENSE) holds the version on every indexable page.
        const showsVersion = textOf(bodyOf(html)).includes(`v${VERSION.version}`);
        if (p.indexable) assert.ok(showsVersion, `${p.path} shows the version`);
        assert.equal(p.lastmod, showsVersion ? expected : committed, p.path);
        if (p.indexable) {
          const webpage = jsonLd(html)[0]["@graph"].find((n) => n["@id"].endsWith("#webpage"));
          assert.equal(webpage.dateModified, p.lastmod, p.path);
        }
      }
      // The 404 pages don't show the version, so they keep their files' date.
      assert.equal(res.pages.find((p) => p.path === "/404.html").lastmod, committed);
      const sitemap = readFileSync(join(dir, "sitemap.xml"), "utf8");
      assert.equal((sitemap.match(new RegExp(`<lastmod>${expected.replace(/[+]/g, "\\+")}</lastmod>`, "g")) || []).length, 14);
    }
  });
});

// ---------- links ----------

describe("links", () => {
  test("every root-absolute href and src resolves, and every #fragment exists", () => {
    assert.doesNotThrow(() =>
      checkLinks(
        out,
        result.pages.map((p) => p.out),
      ),
    );
  });

  test("the link check catches a broken link and a missing fragment", () => {
    const dir = tempDir("piaz-site-links-");
    writeFileSync(join(dir, "index.html"), '<a href="/nope/">x</a><a href="/#missing">y</a><a href="#here" id="here">z</a>');
    assert.throws(() => checkLinks(dir, ["index.html"]), (e) => /\/nope\//.test(e.message) && /#missing/.test(e.message) && !/#here/.test(e.message));
  });

  test("no relative asset or page paths are left", () => {
    for (const { path } of everyPage()) {
      for (const m of pageHtml(path).matchAll(/\s(?:href|src)="([^"]*)"/g)) {
        const value = m[1];
        assert.ok(/^(\/|#|https:\/\/|mailto:)/.test(value), `${path}: ${value}`);
      }
    }
  });
});

// ---------- no redirects ----------

// A static backstop for e2e.mjs, which can only watch each page for a while: no
// built page or script may send the visitor elsewhere by itself, however late.
const REDIRECTS = [
  ["location =", /(?:^|[^\w$-])location\s*=(?!=)/], // also window.location= and document.location =
  ["location.href =", /\blocation\.(?:href|pathname|search|hash|host|hostname|port|protocol)\s*=(?!=)/],
  ["location.assign(", /\blocation\.assign\s*\(/],
  ["location.replace(", /\blocation\.replace\s*\(/],
  ["location.reload(", /\blocation\.reload\s*\(/],
  ["history.pushState( / replaceState(", /\bhistory\.(?:pushState|replaceState)\s*\(/],
  ['http-equiv="refresh"', /http-equiv\s*=\s*["']?refresh\b/i],
];
const redirectsIn = (text) => REDIRECTS.filter(([, pattern]) => pattern.test(text)).map(([name]) => name);
// Every built HTML and JS file under `dir`, and what each would redirect with.
function redirectsUnder(dir) {
  const files = readdirSync(dir, { recursive: true })
    .map((rel) => String(rel).replace(/\\/g, "/"))
    .filter((rel) => /\.(html|js)$/.test(rel))
    .sort();
  return { files, hits: files.flatMap((rel) => redirectsIn(readFileSync(join(dir, rel), "utf8")).map((name) => `${rel}: ${name}`)) };
}

describe("no redirects", () => {
  test("no built page or script, and not main.js, sends the visitor elsewhere by itself", () => {
    const { files, hits } = redirectsUnder(out);
    for (const { path } of everyPage()) assert.ok(files.includes(pageFile(path)), `${pageFile(path)} is scanned`);
    assert.ok(files.includes("main.js"), "the built main.js is scanned");
    hits.push(...redirectsIn(readFileSync(join(SITE_DIR, "main.js"), "utf8")).map((name) => `main.js (source): ${name}`));
    assert.deepEqual(hits, []);
    // Cloudflare applies _headers; a Refresh header would redirect too.
    assert.ok(!/^\s*Refresh\s*:/im.test(read("_headers")), "_headers sets no Refresh header");
  });

  test("the scan catches each way a page can send itself elsewhere, and only those", () => {
    for (const sample of [
      'location = "/en/";',
      'window.location="/en/"',
      'document.location = "/en/"',
      'location.href = "/en/"',
      'window.location.href="/en/"',
      'location.pathname = "/en/"',
      'location.assign("/en/")',
      'setTimeout(() => location.replace("/en/"), 1500)',
      "location.reload()",
      'history.replaceState(null, "", "/en/")',
      '<meta http-equiv="refresh" content="0;url=/en/">',
      "<meta http-equiv='Refresh' content='30'>",
      "<meta http-equiv=refresh content=5>",
    ]) {
      assert.equal(redirectsIn(sample).length, 1, sample);
    }
    for (const sample of ['new URL(href, location.href).pathname', 'if (location.pathname === "/") {}', "location.href == next", "const keyLocation = 1", '<a data-location="x">', '<meta name="refresh">']) {
      assert.deepEqual(redirectsIn(sample), [], sample);
    }
  });

  test("on a copy of the built site, a late redirect, a meta refresh and a redirecting main.js are each found", () => {
    const dir = tempDir("piaz-site-redirects-");
    cpSync(out, dir, { recursive: true });
    const guide = pageFile(`/en/guides/${GUIDES[0].slug}/`);
    const inject = (rel, before, text) => writeFileSync(join(dir, rel), readFileSync(join(dir, rel), "utf8").replace(before, text + before));
    inject(guide, "</body>", '<script>setTimeout(() => location.replace("/en/"), 1500)</script>');
    inject("404.html", "</head>", '<meta http-equiv="refresh" content="30;url=/">');
    writeFileSync(join(dir, "main.js"), readFileSync(join(dir, "main.js"), "utf8") + '\nwindow.location = "/en/";\n');
    assert.deepEqual(redirectsUnder(dir).hits, ["404.html: http-equiv=\"refresh\"", `${guide}: location.replace(`, "main.js: location ="].sort());
  });
});

// ---------- guides ----------

describe("guides", () => {
  const isQuestionOrTask = (lang, text) => (lang === "en" ? /\?$|^How to /.test(text) : /\?$|^Cách /.test(text));

  for (const guide of GUIDES) {
    for (const lang of ["vi", "en"]) {
      const path = lang === "vi" ? `/guides/${guide.slug}/` : `/en/guides/${guide.slug}/`;
      test(`structure of ${path}`, () => {
        const html = pageHtml(path);
        assert.equal((html.match(/<h1[\s>]/g) || []).length, 1, "one <h1>");
        const article = articleOf(html);
        const afterH1 = article.slice(article.indexOf("</h1>"));
        const firstP = /<p( class="[^"]*")?>([\s\S]*?)<\/p>/.exec(afterH1);
        assert.match(firstP[1] ?? "", /answer/, "the first paragraph after the h1 is the answer");
        assert.ok(afterH1.indexOf(firstP[0]) < afterH1.indexOf("<h2"), "the answer comes before the first h2");
        assert.ok(wordCount(textOf(firstP[2])) <= 60, `answer is ${wordCount(textOf(firstP[2]))} words`);
        assert.ok(afterH1.indexOf(firstP[0]) < afterH1.search(/<(figure|table|ul|ol|pre)[\s>]/), "nothing comes before the answer");

        for (const m of article.matchAll(/<h2>([\s\S]*?)<\/h2>/g)) assert.ok(isQuestionOrTask(lang, textOf(m[1])), `h2 "${textOf(m[1])}" is a question or a task`);
        assert.ok(/<ol>/.test(article), "steps are in an <ol>");

        const images = [...article.matchAll(/<img [^>]*>/g)].map((m) => m[0]);
        assert.ok(images.length >= 1, "at least one screenshot");
        for (const img of images) {
          assert.ok(attr(img, "alt")?.trim(), "img has alt");
          assert.ok(attr(img, "width") && attr(img, "height"), "img has width and height");
        }

        const home = lang === "vi" ? "/" : "/en/";
        const hub = lang === "vi" ? "/guides/" : "/en/guides/";
        const byline = /<p class="byline">([\s\S]*?)<\/p>/.exec(article)[1];
        assert.ok(byline.includes(`href="${home}#author"`), "byline links to the author");
        assert.match(textOf(byline), lang === "vi" ? /Cập nhật/ : /Updated/);
        const lastmod = sitemapEntries().find((e) => e.loc === SITE.origin + path).lastmod;
        assert.ok(byline.includes(`<time datetime="${lastmod.slice(0, 10)}">${lastmod.slice(0, 10)}</time>`), "the visible date is the page's dateModified");

        assert.ok(html.includes(`href="${home}#download"`), "download call to action");
        assert.ok(html.includes(`href="${hub}"`), "links to the hub");
        const related = /<nav class="related"[\s\S]*?<\/nav>/.exec(html)[0];
        for (const sibling of GUIDES.filter((g) => g !== guide)) assert.ok(related.includes(`href="${hub}${sibling.slug}/"`), `links to ${sibling.slug}`);
        assert.ok(!related.includes(`href="${path}"`), "does not link to itself");
      });
    }

    test(`length and parity of ${guide.slug}`, () => {
      const en = articleOf(pageHtml(`/en/guides/${guide.slug}/`));
      const vi = articleOf(pageHtml(`/guides/${guide.slug}/`));
      const words = wordCount(textOf(en));
      assert.ok(words >= 600 && words <= 1400, `English body is ${words} words`);
      const h2 = (html) => (html.match(/<h2[\s>]/g) || []).length;
      assert.ok(Math.abs(h2(en) - h2(vi)) <= 1, `H2s: en ${h2(en)}, vi ${h2(vi)}`);
    });
  }

  test("the Cursor guide has one Antigravity section, last, opening with Google's terms", () => {
    for (const [path, warning, thirdParty] of [
      ["/en/guides/cursor-multiple-accounts/", /violation of Google's Terms of Service and can result in suspension or termination of your account/, /Piaz Switch is third-party software that reads and writes Antigravity IDE's stored login/],
      ["/guides/cursor-multiple-accounts/", /vi phạm Điều khoản dịch vụ của Google và có thể dẫn tới việc tạm khoá hoặc chấm dứt tài khoản/, /Piaz Switch là phần mềm bên thứ ba, đọc và ghi login mà Antigravity IDE lưu trên máy/],
    ]) {
      const html = pageHtml(path);
      assert.ok(!/Antigravity/.test(/<h1>([\s\S]*?)<\/h1>/.exec(html)[1]), `${path}: the h1 is about Cursor`);
      const article = articleOf(html);
      const h2s = [...article.matchAll(/<h2>([\s\S]*?)<\/h2>/g)];
      const antigravity = h2s.filter((m) => /Antigravity/.test(textOf(m[1])));
      assert.equal(antigravity.length, 1, `${path}: one Antigravity section`);
      assert.equal(antigravity[0], h2s[h2s.length - 1], `${path}: it is the last section`);
      const section = article.slice(antigravity[0].index + antigravity[0][0].length);
      const first = /<p>([\s\S]*?)<\/p>/.exec(section)[1];
      assert.ok(section.trimStart().startsWith("<p>"), `${path}: the terms come first`);
      assert.ok(first.includes('href="https://antigravity.google/docs/faq"'), `${path}: links Google's FAQ`);
      const firstSentence = textOf(first).split(/(?<=\.)\s/)[0];
      assert.match(firstSentence, warning, path);
      assert.match(textOf(first), thirdParty, path);
      assert.ok(!/employer|công ty cấp/.test(textOf(section)), path);
      assert.ok(html.includes('src="/assets/editors-light.webp" width="1720" height="1478"'), `${path}: the Cursor and Antigravity screenshot`);
    }
  });

  test("the Codex guide says a running Codex keeps the old account until restarted", () => {
    assert.match(textOf(articleOf(pageHtml("/en/guides/codex-multiple-accounts/"))), /running Codex keeps the old account until (you restart it|it is restarted)/);
    assert.match(textOf(articleOf(pageHtml("/guides/codex-multiple-accounts/"))), /Codex đang chạy giữ tài khoản cũ cho tới khi bạn mở lại/);
  });

  test("the Codex guide lists every difference from Claude Code, not 'the one'", () => {
    const en = textOf(articleOf(pageHtml("/en/guides/codex-multiple-accounts/")));
    assert.ok(!/the one difference/.test(en));
    assert.match(en, /automatic switching and warm-up cover Claude Code only/);
    assert.match(en, /never refreshes a Codex login, in use or parked/);
    const vi = textOf(articleOf(pageHtml("/guides/codex-multiple-accounts/")));
    assert.ok(!/điểm khác duy nhất/.test(vi));
    assert.match(vi, /tự đổi và warm-up chỉ có cho Claude Code/);
    assert.match(vi, /không bao giờ làm mới login Codex, dù đang dùng hay đã cất/);
  });

  test("the Vietnamese guides use the app's Vietnamese labels", () => {
    const vi = GUIDES.map((g) => textOf(articleOf(pageHtml(`/guides/${g.slug}/`)))).join("\n");
    for (const english of ["week Opus", "over pace", "(Add Account)", "(Use)", "Status line in Claude Code"]) assert.ok(!vi.includes(english), english);
    for (const label of ["tuần Opus", "vượt nhịp 13%", "Status line trong Claude Code", "Thêm tài khoản", "Tổng tất cả tài khoản", "Ưu tiên dùng trước"]) assert.ok(vi.includes(label), label);
  });
});

// ---------- home ----------

describe("home pages", () => {
  test("the existing anchors stay, and the guides section is new", () => {
    for (const path of ["/", "/en/"]) {
      const html = pageHtml(path);
      for (const id of ["features", "how", "download", "author", "faq", "privacy", "guides"]) assert.ok(html.includes(`id="${id}"`), `${path} #${id}`);
      const guides = html.indexOf('id="guides"');
      assert.ok(guides > 0 && guides < html.indexOf('id="faq"'), "guides come before the FAQ");
    }
  });

  test("the hero opens with a definition naming the four tools in 50 words or fewer", () => {
    for (const [path, start] of [
      ["/en/", "Piaz Switch is"],
      ["/", "Piaz Switch là"],
    ]) {
      const hero = /<div class="hero-actions">\s*<p>([\s\S]*?)<\/p>/.exec(pageHtml(path))[1];
      const text = textOf(hero);
      assert.ok(text.startsWith(start), `${path}: "${text.slice(0, 30)}"`);
      assert.ok(wordCount(text) <= 50, `${path}: ${wordCount(text)} words`);
      for (const tool of ["Claude Code", "Codex", "Cursor", "Antigravity"]) assert.ok(text.includes(tool), `${path}: ${tool}`);
    }
  });

  test("the home pages link to the hub and to every guide", () => {
    for (const [path, prefix] of [
      ["/", "/guides/"],
      ["/en/", "/en/guides/"],
    ]) {
      const html = pageHtml(path);
      assert.ok(html.includes(`href="${prefix}"`), `${path} → ${prefix}`);
      for (const guide of GUIDES) assert.ok(html.includes(`href="${prefix}${guide.slug}/"`), `${path} → ${guide.slug}`);
    }
  });

  test("Cursor and Antigravity are covered: card, step 1, footnote, FAQ, disclaimer", () => {
    for (const path of ["/", "/en/"]) {
      const text = textOf(pageHtml(path));
      const html = pageHtml(path);
      assert.ok(/Cursor (&amp;|&) Antigravity too|Có cả Cursor và Antigravity/.test(html), `${path} features card`);
      const how = textOf(/<section class="section" id="how"[\s\S]*?<\/section>/.exec(html)[0]);
      const foot = textOf(/<p class="dl-foot">[\s\S]*?<\/p>/.exec(html)[0]);
      for (const tool of ["Claude Code", "Codex", "Cursor", "Antigravity"]) {
        assert.ok(how.includes(tool), `${path} step 1: ${tool}`);
        assert.ok(foot.includes(tool), `${path} footnote: ${tool}`);
      }
      for (const owner of ["Anthropic", "OpenAI", "Anysphere", "Google"]) assert.ok(textOf(/<div class="footer-bottom">[\s\S]*?<\/footer>/.exec(html)[0]).includes(owner), `${path} disclaimer: ${owner}`);
      assert.ok(/<details id="faq-open-source">/.test(html), `${path} open-source FAQ`);
      assert.ok(/Which tools does Piaz Switch work with\?|Piaz Switch dùng được với những công cụ nào\?/.test(text), `${path} tools FAQ`);
    }
  });

  test("the feature cards say which tools automation, warm-up and the command line cover", () => {
    // README: automatic switching and warm-up cover Claude Code only; the command
    // line can't add Cursor or Antigravity accounts and switches them only while closed.
    for (const [path, words] of [
      ["/en/", { most: /does most of what the app does/, add: /Add Cursor and Antigravity accounts in the app/, closed: /only while the editor is closed/ }],
      ["/", { most: /làm được phần lớn việc của app/, add: /Tài khoản Cursor và Antigravity thì thêm trong app/, closed: /chỉ đổi được khi trình soạn đang đóng/ }],
    ]) {
      const features = /<section class="section" id="features"[\s\S]*?<\/section>/.exec(pageHtml(path))[0];
      const cards = [...features.matchAll(/<article class="card[^"]*">([\s\S]*?)<\/article>/g)].map((m) => m[1]);
      const card = (icon) => {
        const found = cards.filter((c) => c.includes(`href="#${icon}"`));
        assert.equal(found.length, 1, `${path}: one ${icon} card`);
        return { title: textOf(/<h3>([\s\S]*?)<\/h3>/.exec(found[0])[1]), text: textOf(found[0]) };
      };
      for (const icon of ["i-zap", "i-flame"]) {
        const { title, text } = card(icon);
        assert.ok(title.includes("Claude Code"), `${path} ${icon} title: ${title}`);
        assert.ok(text.replace(title, "").includes("Claude Code"), `${path} ${icon} text: ${text}`);
      }
      const cli = card("i-terminal").text;
      assert.match(cli, words.most, `${path} command-line card`);
      assert.match(cli, words.add, `${path} command-line card`);
      assert.match(cli, words.closed, `${path} command-line card`);
      assert.ok(!/does what the app does|làm được mọi thứ app làm/.test(cli), `${path}: the command line doesn't do everything the app does`);
      assert.ok(card("i-chart").text.includes("Claude Code and Codex") || card("i-chart").text.includes("Claude Code và Codex"), `${path}: cost covers Claude Code and Codex logs`);
    }
  });

  test("automatic switching is described with both Use first choices, and the hero doesn't pick one", () => {
    // README, Settings → Automation: Use first picks the account with the most
    // room left or the one whose week resets first.
    for (const [path, words] of [
      ["/en/", { label: "Use first (Settings → Automation)", most: "the one with the most room left", week: "the one whose week resets first", hero: /most room|most left/ }],
      ["/", { label: "Ưu tiên dùng trước (Cài đặt → Tự động)", most: "tài khoản còn nhiều chỗ nhất", week: "tài khoản có tuần reset sớm nhất", hero: /nhiều chỗ nhất|còn nhiều nhất/ }],
    ]) {
      const html = pageHtml(path);
      const features = /<section class="section" id="features"[\s\S]*?<\/section>/.exec(html)[0];
      const card = [...features.matchAll(/<article class="card[^"]*">([\s\S]*?)<\/article>/g)].map((m) => m[1]).find((c) => c.includes('href="#i-zap"'));
      // textOf turns the <b> tags into spaces: "( Settings → Automation )".
      const text = textOf(card).replace(/\(\s+/g, "(").replace(/\s+\)/g, ")");
      for (const phrase of [words.label, words.most, words.week]) assert.ok(text.includes(phrase), `${path} automation card: "${phrase}" in "${text}"`);
      const hero = textOf(/<div class="hero-actions">\s*<p>([\s\S]*?)<\/p>/.exec(html)[1]);
      assert.ok(!words.hero.test(hero), `${path} hero: ${hero}`);
    }
  });

  test("the limits card names every kind of limit, and the Cursor & Antigravity card points to Google's terms", () => {
    // README: "5-hour, weekly or monthly, and per-model usage"; Google's
    // Antigravity FAQ, worded as in the tools FAQ.
    for (const [path, words] of [
      ["/en/", { limits: "5-hour, weekly or monthly, and per-model usage", terms: /For Antigravity, read Google's Antigravity FAQ first: using third-party software to access it can result in suspension or termination of your account\./ }],
      ["/", { limits: "Mức dùng 5 giờ, tuần hoặc tháng, và theo từng model", terms: /Với Antigravity, hãy đọc phần hỏi đáp của Antigravity trước: Google ghi rằng dùng phần mềm bên thứ ba để truy cập Antigravity có thể dẫn tới việc tạm khoá hoặc chấm dứt tài khoản\./ }],
    ]) {
      const features = /<section class="section" id="features"[\s\S]*?<\/section>/.exec(pageHtml(path))[0];
      const cards = [...features.matchAll(/<article class="card[^"]*">([\s\S]*?)<\/article>/g)].map((m) => m[1]);
      const card = (icon) => cards.find((c) => c.includes(`href="#${icon}"`));
      assert.ok(textOf(card("i-gauge")).includes(words.limits), `${path} limits card: ${textOf(card("i-gauge"))}`);
      const editors = card("i-user");
      assert.match(textOf(editors).replace(/\s+([:.])/g, "$1"), words.terms, path);
      assert.ok(editors.includes('<a href="https://antigravity.google/docs/faq" target="_blank" rel="noopener">'), `${path}: the card links Google's Antigravity FAQ`);
    }
  });

  test('English Windows, Edge and macOS words quoted in the Vietnamese home page are marked lang="en-US"', () => {
    const body = bodyOf(pageHtml("/"));
    const english = [/“Windows protected your PC”/g, /“isn't commonly downloaded”/g, /\bMore info\b/g, /\bRun anyway\b/g, /\bKeep\b/g, /\bExtract All\b/g, /\bAbout This Mac\b/g, /“Chip Apple M…”/g, /\bOpen\b/g, /\bApplications\b/g, /\bDownloads\b/g];
    let seen = 0;
    for (const words of english) {
      for (const m of body.matchAll(words)) {
        const lt = body.lastIndexOf("<", m.index);
        const gt = body.lastIndexOf(">", m.index);
        if (lt > gt) continue; // inside a tag, not text
        const tag = body.slice(lt, gt + 1);
        assert.match(tag, /\slang="en-US"/, `"${m[0]}" in the Vietnamese page sits in ${tag}`);
        seen++;
      }
    }
    assert.ok(seen >= 15, `found ${seen} English words`);
    // The English page keeps them as plain English.
    assert.ok(!bodyOf(pageHtml("/en/")).includes('lang="en-US"'), "no en-US marks on the English page");
  });

  test("llms.txt says what the command line can't do for Cursor and Antigravity", () => {
    const line = read("llms.txt").split("\n").find((l) => l.startsWith("- Adding accounts:"));
    assert.match(line, /can add Claude Code and Codex accounts .* but not Cursor or Antigravity IDE ones \(use the app\), and switches those two editors only while they are closed\./);
  });

  test("the download section and the hero chip show the CHANGELOG version without JavaScript", () => {
    for (const path of ["/", "/en/"]) {
      const html = pageHtml(path);
      assert.ok(html.includes(`<strong data-version-text>v${VERSION.version}</strong>`), path);
      assert.ok(html.includes(`<span class="version-chip" data-version>v${VERSION.version}</span>`), `${path}: the chip is filled and not hidden`);
      assert.ok(!html.includes("v0.4.0"), path);
    }
  });

  test("the tools FAQ points to Google's Antigravity terms", () => {
    for (const [path, words] of [
      ["/en/", /Before you use it with Antigravity, read Google's Antigravity FAQ ?: it says .*suspension or termination of your account\./],
      ["/", /Trước khi dùng với Antigravity, hãy đọc phần hỏi đáp của Antigravity ?: .*tạm khoá hoặc chấm dứt tài khoản\./],
    ]) {
      const item = /<details>\s*<summary>(?:<span[^>]*>)?(?:Which tools|Piaz Switch dùng được)[\s\S]*?<\/details>/.exec(pageHtml(path))[0];
      assert.match(textOf(item), words, path);
      assert.ok(item.includes('href="https://antigravity.google/docs/faq"'), path);
    }
  });

  test("the running-sessions FAQ covers every tool, the editors too", () => {
    // README "How it works": Cursor and Antigravity read their login only at start,
    // so Piaz Switch asks, closes the editor, switches and opens it again.
    for (const [path, question, words] of [
      ["/en/", "Does switching break running sessions?", /Cursor and Antigravity IDE read their login only when they start, so Piaz Switch asks, closes the editor, switches and opens it again — save your work first\./],
      ["/", "Đổi tài khoản có làm mất phiên đang chạy không?", /Cursor và Antigravity IDE thì phải khởi động lại, vì hai trình soạn này chỉ đọc login lúc mở: Piaz Switch hỏi bạn, đóng trình soạn, đổi rồi mở lại — nhớ lưu file trước nhé\./],
    ]) {
      const items = [...pageHtml(path).matchAll(/<details>([\s\S]*?)<\/details>/g)].map((m) => textOf(m[1]));
      const item = items.find((text) => text.startsWith(question));
      assert.ok(item, `${path}: "${question}"`);
      for (const tool of ["Claude Code", "Codex", "Cursor", "Antigravity"]) assert.ok(item.includes(tool), `${path}: ${tool}`);
      assert.match(item, words, path);
    }
  });

  test("the license FAQ items don't put 0.6.2 under the new license", () => {
    const en = textOf(pageHtml("/en/"));
    assert.match(en, /Under the Piaz Switch License, which covers everything published after 0\.6\.2,/);
    assert.match(en, /Versions up to 0\.6\.2 shipped under MIT with the Commons Clause/);
    const vi = textOf(pageHtml("/"));
    assert.match(vi, /áp dụng cho mọi bản phát hành sau 0\.6\.2/);
    assert.match(vi, /Các bản tới 0\.6\.2 được phát hành theo giấy phép MIT kèm Commons Clause/);
  });

  test("the hero screenshot loads first, with a localized alt", () => {
    const vi = /<img data-shot-img[^>]*>/.exec(pageHtml("/"))[0];
    const en = /<img data-shot-img[^>]*>/.exec(pageHtml("/en/"))[0];
    assert.match(vi, /fetchpriority="high"/);
    assert.match(vi, /src="\/assets\/accounts-light\.webp"/);
    assert.notEqual(attr(vi, "alt"), attr(en, "alt"));
    assert.match(attr(en, "alt"), /every account/);
  });

  test("what main.js needs on the home pages is still there", () => {
    for (const path of ["/", "/en/"]) {
      const html = pageHtml(path);
      for (const hook of [
        "data-primary-download",
        'id="install-dialog"',
        'data-guide="win-setup"',
        'data-guide="win-portable"',
        'data-guide="mac"',
        "data-install-retry",
        "data-shot-img",
        "data-shot-caption",
        'id="mobile-menu"',
        'class="menu-toggle"',
        "data-stars",
        "data-downloads",
        'data-os="mac-arm"',
        'data-os="mac-intel"',
        'data-os="windows"',
        "posthog.init(",
        "download_clicked",
        '<script src="/main.js" defer></script>',
      ])
        assert.ok(html.includes(hook), `${path}: ${hook}`);
      assert.equal((html.match(/role="tab"/g) || []).length, 3);
    }
  });
});

// ---------- main.js, run in node:vm ----------

// Runs main.js against the least DOM it needs on a page with no home-page
// parts: <html data-lang>, the hreflang links, <main>, navigator.language and
// localStorage. Returns what the script left behind.
function runMainJs({ pageLang = "vi", saved = null, browser = "en-US", alternates = true, storageFails = false } = {}) {
  class FakeElement {
    constructor(tag) {
      this.tagName = tag.toUpperCase();
      this.attributes = {};
      this.children = [];
      this.listeners = {};
      this.parentNode = null;
      this.textContent = "";
    }
    setAttribute(name, value) {
      this.attributes[name] = String(value);
    }
    getAttribute(name) {
      return name in this.attributes ? this.attributes[name] : null;
    }
    addEventListener(type, handler) {
      (this.listeners[type] ??= []).push(handler);
    }
    appendChild(child) {
      return this.insertBefore(child, null);
    }
    insertBefore(child, ref) {
      child.parentNode = this;
      const at = this.children.indexOf(ref);
      this.children.splice(at === -1 ? this.children.length : at, 0, child);
      return child;
    }
    remove() {
      if (!this.parentNode) return;
      this.parentNode.children.splice(this.parentNode.children.indexOf(this), 1);
      this.parentNode = null;
    }
    click() {
      for (const handler of this.listeners.click ?? []) handler({ target: this, preventDefault() {} });
    }
  }
  const store = new Map(saved ? [["lang", saved]] : []);
  const storage = {
    getItem(key) {
      if (storageFails) throw new Error("SecurityError");
      return store.has(key) ? store.get(key) : null;
    },
    setItem(key, value) {
      if (storageFails) throw new Error("SecurityError");
      store.set(key, String(value));
    },
  };
  const root = new FakeElement("html");
  root.setAttribute("data-lang", pageLang);
  const body = new FakeElement("body");
  const main = body.appendChild(new FakeElement("main"));
  const links = alternates
    ? [
        ["vi", "https://openvibecode.dev/guides/"],
        ["en", "https://openvibecode.dev/en/guides/"],
        ["x-default", "https://openvibecode.dev/en/guides/"],
      ].map(([hreflang, href]) => {
        const link = new FakeElement("link");
        Object.assign(link.attributes, { rel: "alternate", hreflang, href });
        return link;
      })
    : [];
  const document = {
    documentElement: root,
    body,
    querySelector(selector) {
      const m = /^link\[rel="alternate"\]\[hreflang="([\w-]+)"\]$/.exec(selector);
      if (m) return links.find((l) => l.getAttribute("hreflang") === m[1]) ?? null;
      return selector === "main" ? main : null;
    },
    querySelectorAll: () => [],
    getElementById: () => null,
    createElement: (tag) => new FakeElement(tag),
    addEventListener() {},
  };
  const navigations = [];
  const here = "https://openvibecode.dev" + (pageLang === "vi" ? "/guides/" : "/en/guides/");
  const location = {
    get href() {
      return here;
    },
    set href(value) {
      navigations.push(value);
    },
    assign: (value) => navigations.push(value),
    replace: (value) => navigations.push(value),
  };
  const context = {
    document,
    navigator: { language: browser, userAgent: "", platform: "" },
    localStorage: storage,
    sessionStorage: storage,
    location,
    URL,
    matchMedia: () => ({ matches: false }),
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
  };
  context.window = context;
  vm.runInNewContext(readFileSync(join(SITE_DIR, "main.js"), "utf8"), context, { filename: "main.js" });
  const bar = body.children.find((c) => c.className === "lang-hint") ?? null;
  return { hintLang: context.PiazSwitchSite.hintLang, bar, store, navigations, body, main };
}

describe("main.js hint bar (node:vm)", () => {
  test("hintLang follows every rule in design D4", () => {
    const { hintLang } = runMainJs({ alternates: false });
    const cases = [
      // page, saved, browser language → the language offered (null: no bar)
      ["vi", null, "en-US", "en"],
      ["vi", null, "fr-FR", "en"],
      ["vi", null, "", "en"],
      ["vi", null, undefined, "en"],
      ["vi", null, "vi-VN", null],
      ["vi", null, "vi", null],
      ["vi", null, "VI-vn", null],
      ["en", null, "vi-VN", "vi"],
      ["en", null, "vi", "vi"],
      ["en", null, "en-US", null],
      ["en", null, "", null],
      // A saved choice wins over the browser language.
      ["vi", "en", "vi-VN", "en"],
      ["vi", "vi", "en-US", null],
      ["en", "vi", "en-US", "vi"],
      ["en", "en", "vi-VN", null],
      // Anything else saved counts as nothing saved.
      ["vi", "fr", "vi-VN", null],
      ["vi", "fr", "en-US", "en"],
      ["en", "", "vi-VN", "vi"],
    ];
    for (const [page, saved, browser, expected] of cases) {
      assert.equal(hintLang(page, saved, browser), expected, `${page} page, saved ${saved}, browser ${browser}`);
    }
  });

  test("an English browser on a Vietnamese page gets the English hint, linking to the counterpart", () => {
    const { bar, navigations } = runMainJs({ pageLang: "vi", browser: "en-US" });
    assert.ok(bar, "the bar is shown");
    assert.equal(bar.getAttribute("lang"), "en");
    const [text, link, close] = bar.children;
    assert.equal(text.textContent, "This page is also in English.");
    assert.equal(link.href, "/en/guides/");
    assert.equal(link.hreflang, "en");
    assert.equal(link.textContent, "Read in English →");
    assert.equal(close.getAttribute("aria-label"), "Close");
    assert.deepEqual(navigations, [], "no redirect");
  });

  test("a Vietnamese browser on an English page gets the Vietnamese hint", () => {
    const { bar, navigations } = runMainJs({ pageLang: "en", browser: "vi-VN" });
    assert.equal(bar.getAttribute("lang"), "vi");
    assert.equal(bar.children[0].textContent, "Trang này có bản tiếng Việt.");
    assert.equal(bar.children[1].href, "/guides/");
    assert.equal(bar.children[2].getAttribute("aria-label"), "Đóng");
    assert.deepEqual(navigations, []);
  });

  test("no bar when the language matches, when the other language was chosen away, or with no counterpart", () => {
    assert.equal(runMainJs({ pageLang: "vi", browser: "vi-VN" }).bar, null);
    assert.equal(runMainJs({ pageLang: "en", browser: "en-US" }).bar, null);
    assert.equal(runMainJs({ pageLang: "vi", browser: "en-US", saved: "vi" }).bar, null);
    assert.equal(runMainJs({ pageLang: "vi", browser: "en-US", alternates: false }).bar, null);
  });

  test("closing the bar saves the page's language and removes it; the link saves the other", () => {
    const dismissed = runMainJs({ pageLang: "vi", browser: "en-US" });
    dismissed.bar.children[2].click();
    assert.equal(dismissed.store.get("lang"), "vi");
    assert.ok(!dismissed.body.children.includes(dismissed.bar), "the bar is gone");
    assert.equal(runMainJs({ pageLang: "vi", browser: "en-US", saved: dismissed.store.get("lang") }).bar, null, "and stays gone on the next Vietnamese page");

    const followed = runMainJs({ pageLang: "vi", browser: "vi-VN", saved: "en" });
    followed.bar.children[1].click();
    assert.equal(followed.store.get("lang"), "en");
    assert.deepEqual(followed.navigations, [], "the link navigates by itself; the script never redirects");
  });

  test("storage that throws is ignored: the browser language decides", () => {
    const { bar } = runMainJs({ pageLang: "vi", browser: "en-US", storageFails: true });
    assert.ok(bar);
    assert.doesNotThrow(() => bar.children[2].click());
  });
});

// ---------- every page ----------

describe("every page", () => {
  const FORBIDDEN = /open source|open-source|unlimited|bypass|vượt giới hạn|mã nguồn mở/i;

  test("no forbidden phrasing outside the open-source FAQ item", () => {
    for (const { path } of everyPage()) {
      const html = pageHtml(path).replace(/<details id="faq-open-source">[\s\S]*?<\/details>/, "");
      const hit = FORBIDDEN.exec(html);
      assert.ok(!hit, `${path}: "${hit?.[0]}"`);
    }
  });

  test("the open-source FAQ item says it is not", () => {
    const en = /<details id="faq-open-source">[\s\S]*?<\/details>/.exec(pageHtml("/en/"))[0];
    assert.match(textOf(en), /Is Piaz Switch open source\? No\. It is source-available/);
    const vi = /<details id="faq-open-source">[\s\S]*?<\/details>/.exec(pageHtml("/"))[0];
    assert.match(textOf(vi), /Không\./);
  });

  test("every button and link has an accessible name", () => {
    for (const { path } of everyPage()) {
      const html = bodyOf(pageHtml(path));
      for (const m of html.matchAll(/<(a|button)(\s[^>]*)?>([\s\S]*?)<\/\1>/g)) {
        const label = attr(m[2] ?? "", "aria-label");
        const name = (label ?? "").trim() || textOf(m[3]);
        assert.ok(name, `${path}: <${m[1]}${(m[2] ?? "").slice(0, 80)}> has no name`);
      }
    }
  });
});

// ---------- the privacy page ----------

describe("privacy page", () => {
  test("it lists every statistics event and field the app can send, in both languages", () => {
    const schema = JSON.parse(readFileSync(join(SITE_DIR, "..", "telemetry", "schema.json"), "utf8"));
    for (const path of ["/quyen-rieng-tu/", "/en/privacy/"]) {
      const article = articleOf(pageHtml(path));
      for (const [name, spec] of Object.entries(schema.events)) {
        assert.ok(article.includes(`<code>${name}</code>`), `${path}: ${name}`);
        if (typeof spec.fields === "object") for (const field of Object.keys(spec.fields)) assert.ok(article.includes(`<code>${field}</code>`), `${path}: ${name}.${field}`);
      }
      for (const field of Object.keys(schema.envelope)) assert.ok(article.includes(`<code>${field}</code>`), `${path}: ${field}`);
    }
  });

  test("every page's footer links to it, and nothing says the app has no telemetry", () => {
    for (const { lang, path } of everyPage()) {
      const html = pageHtml(path);
      assert.ok(html.includes(`href="${lang === "vi" ? "/quyen-rieng-tu/" : "/en/privacy/"}"`), path);
      const claims = /no telemetry|không telemetry|không có telemetry|nothing collected|không thu thập dữ liệu|there is no piaz switch server|không có server nào của piaz switch;|\bno server\b(?! (holding|that holds|holds))|không server(?! giữ)/i;
      assert.ok(!claims.test(textOf(bodyOf(html))), `${path}: ${textOf(bodyOf(html)).match(claims)}`);
    }
    assert.ok(!/no telemetry/i.test(read("llms.txt")));
    // Statistics are on by default: nothing may say they wait for a yes.
    const consent = /only if you agree|when you agree|you say yes|opt-in|chỉ khi bạn đồng ý|khi bạn đồng ý/i;
    for (const { path } of everyPage()) assert.ok(!consent.test(pageHtml(path)), `${path}: ${pageHtml(path).match(consent)}`);
    assert.ok(!consent.test(read("llms.txt")));
  });
});
