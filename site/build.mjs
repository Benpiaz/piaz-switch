// Builds the site into dist/: one Vietnamese and one English page per entry in
// pages.mjs, made from the bilingual sources, plus robots.txt, sitemap.xml,
// llms.txt and the IndexNow key file.
//
//   node build.mjs          empties dist/ and builds into it
//                           (`npx wrangler deploy` runs this first)
//
// Node built-ins only. Any problem stops the build with a message naming the
// file, so a broken site never deploys.
//
// Template rules, applied in this order:
//   1. <!-- @include NAME -->  is replaced by partials/NAME.html (one level of
//      nesting: a partial may include another, that one may not).
//   2. <!-- @article --> (guide layout: the guide's <h1> from pages.mjs, then
//      guides/<slug>.<lang>.html), <!-- @guide-list --> (the guide cards),
//      <!-- @related --> (links to the other guides) and <!-- @breadcrumb -->.
//   3. Inside <body>, every element whose lang attribute is exactly the other
//      language ("vi" or "en") is removed with its content, whatever its tag
//      (nested elements with the same tag are counted); lang="en-US" and other
//      values are kept. Attributes written NAME:vi="…" NAME:en="…" become
//      NAME="…" in the page's language; one without its partner is an error.
//   4. <!-- @seo --> in <head> becomes the title, description, canonical,
//      hreflang, Open Graph, Twitter and JSON-LD block.
//   5. {{placeholders}} are filled in; an unknown name is an error.
//   6. <html> gets lang and data-lang.

import { execFileSync } from "node:child_process";
import { copyFileSync, cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

export const SITE_DIR = dirname(fileURLToPath(import.meta.url));

export class BuildError extends Error {
  constructor(message) {
    super(message);
    this.name = "BuildError";
  }
}

function fail(file, message) {
  throw new BuildError(`${file}: ${message}`);
}

export function escapeHtml(text) {
  return String(text).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

function lineOf(text, index) {
  let line = 1;
  for (let i = 0; i < index; i++) if (text.charCodeAt(i) === 10) line++;
  return line;
}

function toLf(text) {
  return text.replace(/\r\n?/g, "\n");
}

// ---------- tags ----------

const TAG_SOURCE = /<!--[\s\S]*?-->|<(\/?)([a-zA-Z][a-zA-Z0-9:-]*)((?:[^>"']|"[^"]*"|'[^']*')*)>/.source;
const RAW_TEXT = new Set(["script", "style"]);
const VOID = new Set(["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"]);

// Yields every start and end tag, skipping comments and the inside of
// <script> and <style>.
function* scanTags(html) {
  const re = new RegExp(TAG_SOURCE, "g");
  const lower = html.toLowerCase();
  let m;
  while ((m = re.exec(html))) {
    if (m[0].startsWith("<!--")) continue;
    const tag = { index: m.index, end: re.lastIndex, closing: m[1] === "/", name: m[2].toLowerCase(), attrs: m[3], text: m[0] };
    yield tag;
    if (!tag.closing && RAW_TEXT.has(tag.name)) {
      const close = lower.indexOf(`</${tag.name}`, re.lastIndex);
      re.lastIndex = close === -1 ? html.length : close;
    }
  }
}

function selfClosing(tag) {
  return VOID.has(tag.name) || /\/\s*$/.test(tag.attrs);
}

// The attributes of a start tag, in order: name, value (null when it has
// none) and where the attribute sits in the tag's attribute text. Each
// attribute is read as a name, then an optional = and a quoted or unquoted
// value, so text inside a value (title='x lang="en"') is never read as an
// attribute of its own.
const ATTRIBUTE_RE = /([^\s"'>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;

export function parseAttributes(attrs) {
  return [...attrs.matchAll(ATTRIBUTE_RE)].map((m) => ({
    name: m[1],
    value: m[2] ?? m[3] ?? m[4] ?? null,
    start: m.index,
    end: m.index + m[0].length,
    text: m[0],
  }));
}

function langAttr(attrs) {
  const lang = parseAttributes(attrs).find((a) => a.name.toLowerCase() === "lang");
  return lang ? lang.value : null;
}

// Removes every element whose lang is the other language, with its content.
// An element alone on its line takes the line with it.
//
// Only lang="vi" and lang="en", exactly, mark a language version. Any other
// value is content and stays on both pages: an English quote inside a
// Vietnamese page is written lang="en-US", so screen readers and search
// engines know its language and the build keeps it.
export function stripLang(html, keep, file, lineOffset = 0) {
  const drop = keep === "vi" ? "en" : "vi";
  const tags = scanTags(html);
  let out = "";
  let pos = 0;
  for (let step = tags.next(); !step.done; step = tags.next()) {
    const tag = step.value;
    if (tag.closing || langAttr(tag.attrs) !== drop) continue;
    let end = tag.end;
    if (!selfClosing(tag)) {
      let depth = 1;
      while (depth > 0) {
        const next = tags.next();
        if (next.done) fail(file, `<${tag.name} lang="${drop}"> on line ${lineOffset + lineOf(html, tag.index)} is never closed`);
        const inner = next.value;
        if (inner.name !== tag.name) continue;
        if (inner.closing) depth--;
        else if (!selfClosing(inner)) depth++;
        end = inner.end;
      }
    }
    let start = tag.index;
    const lineStart = html.lastIndexOf("\n", start - 1) + 1;
    const rest = /^[ \t]*(\n|$)/.exec(html.slice(end, end + 200));
    if (lineStart >= pos && /^[ \t]*$/.test(html.slice(lineStart, start)) && rest) {
      start = lineStart;
      end += rest[0].length;
    }
    out += html.slice(pos, start);
    pos = end;
  }
  return out + html.slice(pos);
}

// The language strip applies inside <body> only; a fragment without <body>
// (a partial, an article) is stripped whole.
export function stripLangDocument(html, keep, file) {
  const open = /<body\b[^>]*>/i.exec(html);
  if (!open) return stripLang(html, keep, file);
  const start = open.index + open[0].length;
  const end = html.lastIndexOf("</body>");
  if (end < start) fail(file, "<body> is never closed");
  return html.slice(0, start) + stripLang(html.slice(start, end), keep, file, lineOf(html, start) - 1) + html.slice(end);
}

// alt:vi="…" alt:en="…" → alt="…" in the page's language. Each NAME:vi needs
// its NAME:en and the other way round, or the page would lose the attribute in
// one language: that is an error naming the file and the attribute.
export function applyLangAttributes(html, lang, file = "(html)") {
  let out = "";
  let pos = 0;
  for (const tag of scanTags(html)) {
    if (tag.closing) continue;
    const paired = parseAttributes(tag.attrs).filter((a) => /^.+:(vi|en)$/i.test(a.name));
    if (!paired.length) continue;
    const names = new Set(paired.map((a) => a.name.toLowerCase()));
    for (const a of paired) {
      const which = a.name.slice(-2).toLowerCase();
      const partner = `${a.name.slice(0, -3)}:${which === "vi" ? "en" : "vi"}`;
      const where = `<${tag.name}> on line ${lineOf(html, tag.index)}`;
      if (!names.has(partner.toLowerCase())) fail(file, `${where} has ${a.name} but no ${partner}`);
      if (a.value == null) fail(file, `${where} has ${a.name} without a value`);
    }
    let attrs = tag.attrs;
    for (const a of [...paired].reverse()) {
      if (a.name.slice(-2).toLowerCase() === lang) {
        attrs = attrs.slice(0, a.start) + a.name.slice(0, -3) + a.text.slice(a.name.length) + attrs.slice(a.end);
      } else {
        // Drop the attribute with the space after it, or, when nothing but
        // the end of the tag follows, with the space before it.
        let start = a.start;
        let end = a.end;
        if (/^\s*\/?\s*$/.test(attrs.slice(end))) while (start > 0 && /\s/.test(attrs[start - 1])) start--;
        else while (/\s/.test(attrs[end] ?? "")) end++;
        attrs = attrs.slice(0, start) + attrs.slice(end);
      }
    }
    out += html.slice(pos, tag.index) + `<${tag.text.slice(1, 1 + tag.name.length)}${attrs}>`;
    pos = tag.end;
  }
  return out + html.slice(pos);
}

// ---------- includes, markers, placeholders ----------

const INCLUDE_RE = /<!--\s*@include\s+([\w-]+)\s*-->/g;

export function resolveIncludes(html, file, loadPartial, used = new Set(), depth = 0) {
  const out = html.replace(INCLUDE_RE, (_, name) => {
    if (depth >= 2) fail(file, `"@include ${name}" is nested more than one level deep`);
    const partial = `partials/${name}.html`;
    const text = loadPartial(name);
    if (text == null) fail(file, `missing include "${name}": ${partial} does not exist`);
    used.add(partial);
    return resolveIncludes(text.replace(/\n$/, ""), partial, loadPartial, used, depth + 1).html;
  });
  return { html: out, files: [...used] };
}

export function applyMarkers(html, file, handlers) {
  return html.replace(/<!--\s*@([\w-]+)\s*-->/g, (whole, name) => {
    if (name === "seo") return whole;
    const handler = handlers[name];
    if (!handler) fail(file, `marker "@${name}" is unknown or not allowed on this page`);
    return handler();
  });
}

// {{home_top}} is "#top" on the home page itself (the wordmark scrolls up
// without a reload) and the home page's URL everywhere else.
export const PLACEHOLDERS = ["lang", "home", "home_top", "guides", "privacy", "alt_url", "alt_lang", "version", "version_date", "updated", "year"];
const VERSION_PLACEHOLDER = /\{\{\s*version(?:_date)?\s*\}\}/;
const PLACEHOLDER_RE = /\{\{\s*([^{}\s]*)\s*\}\}/g;

export function checkPlaceholders(text, file) {
  for (const m of text.matchAll(PLACEHOLDER_RE)) {
    if (!PLACEHOLDERS.includes(m[1])) fail(file, `unknown placeholder {{${m[1]}}} on line ${lineOf(text, m.index)}`);
  }
}

export function fillPlaceholders(html, values, file) {
  return html.replace(PLACEHOLDER_RE, (_, name) => {
    if (!PLACEHOLDERS.includes(name) || values[name] == null) fail(file, `unknown placeholder {{${name}}}`);
    return values[name];
  });
}

export function setHtmlLang(html, lang, file) {
  if (!/<html\b[^>]*>/i.test(html)) fail(file, "no <html> element");
  return html.replace(/<html\b[^>]*>/i, `<html lang="${lang}" data-lang="${lang}">`);
}

// ---------- version and dates ----------

export function parseChangelog(text, file = "CHANGELOG.md") {
  const m = /^##\s+\[(\d+\.\d+\.\d+)\]\s+-\s+(\d{4}-\d{2}-\d{2})[ \t]*\r?$/m.exec(text);
  if (!m) fail(file, 'no released version: expected a "## [x.y.z] - YYYY-MM-DD" heading below [Unreleased]');
  return { version: m[1], date: m[2] };
}

// ISO 8601 / W3C datetime in local time with its offset, like git's %cI, so
// the date part is the date where the build ran.
export function isoLocal(date) {
  const pad = (n) => String(n).padStart(2, "0");
  const offset = -date.getTimezoneOffset();
  const sign = offset >= 0 ? "+" : "-";
  const abs = Math.abs(offset);
  return (
    `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}` +
    `T${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}` +
    `${sign}${pad(Math.floor(abs / 60))}:${pad(abs % 60)}`
  );
}

function runGit(args, cwd) {
  return execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
}

// When the files that make a page last changed: the newest commit touching
// them; the build time if any of them has uncommitted changes; their newest
// mtime when git can't tell.
export function lastModified(files, { cwd, now = new Date(), git = runGit } = {}) {
  try {
    if (git(["status", "--porcelain", "--", ...files], cwd).trim()) return isoLocal(now);
    const committed = git(["log", "-1", "--format=%cI", "--", ...files], cwd).trim();
    if (committed) return committed;
  } catch {
    // Not a git checkout, or no git: fall back to the files themselves.
  }
  let newest = 0;
  for (const file of files) newest = Math.max(newest, statSync(join(cwd, file)).mtimeMs);
  return isoLocal(new Date(newest));
}

// A CHANGELOG release date (YYYY-MM-DD) as the start of that day where the
// build runs, in the same W3C datetime form as the other page dates.
export function releaseDateTime(date) {
  const [year, month, day] = date.split("-").map(Number);
  return isoLocal(new Date(year, month - 1, day));
}

// The later of two W3C datetimes.
export function newerDate(a, b) {
  return Date.parse(b) > Date.parse(a) ? b : a;
}

// A page's dateModified: when its source files last changed, or, for a page
// that shows the version ({{version}} or {{version_date}}), the release date
// of that version when it is newer, since a release changes what the page says.
export function pageDate(filesDate, { showsVersion, releaseDate }) {
  return showsVersion ? newerDate(filesDate, releaseDateTime(releaseDate)) : filesDate;
}

// ---------- generated markup ----------

function outFile(path) {
  return (path.endsWith("/") ? path + "index.html" : path).replace(/^\//, "");
}

function guideCards(ctx, lang, heading) {
  const { SITE, GUIDES } = ctx;
  const cards = GUIDES.map((guide) =>
    [
      `<a class="card guide-card" href="${guidePath(guide, lang)}">`,
      `  <span class="card-icon"><svg><use href="#${guide.icon}" /></svg></span>`,
      `  <${heading}>${escapeHtml(guide[lang].h1)}</${heading}>`,
      `  <p>${escapeHtml(guide[lang].description)}</p>`,
      `  <span class="guide-more">${escapeHtml(SITE.words[lang].readGuide)}<svg><use href="#i-arrow" /></svg></span>`,
      `</a>`,
    ].join("\n"),
  );
  return `<div class="guide-grid">\n${cards.join("\n")}\n</div>`;
}

function guidePath(guide, lang) {
  return lang === "vi" ? `/guides/${guide.slug}/` : `/en/guides/${guide.slug}/`;
}

function relatedList(ctx, page, lang) {
  const { SITE, GUIDES } = ctx;
  const words = SITE.words[lang];
  const items = GUIDES.filter((guide) => guide.slug !== page.id).map(
    (guide) => `  <li><a href="${guidePath(guide, lang)}"><strong>${escapeHtml(guide[lang].h1)}</strong><span>${escapeHtml(guide[lang].description)}</span></a></li>`,
  );
  return [
    `<nav class="related" aria-labelledby="related-title">`,
    `<h2 id="related-title">${escapeHtml(words.related)}</h2>`,
    `<ul class="related-list">`,
    ...items,
    `</ul>`,
    `<p class="related-all"><a href="${ctx.hub.path[lang]}">${escapeHtml(words.allGuides)} →</a></p>`,
    `</nav>`,
  ].join("\n");
}

function crumbs(ctx, page, lang) {
  const list = [{ name: ctx.home[lang].breadcrumb, path: ctx.home.path[lang] }];
  if (page.type === "hub" || page.type === "guide") list.push({ name: ctx.hub[lang].breadcrumb, path: ctx.hub.path[lang] });
  if (page.type === "guide" || page.type === "doc") list.push({ name: page[lang].breadcrumb, path: page.path[lang] });
  return list;
}

/** Pages with a breadcrumb trail: all but the home page and the 404s. */
const hasCrumbs = (page) => page.type === "hub" || page.type === "guide" || page.type === "doc";

// The words of the statistics table on the privacy page.
const EVENT_WORDS = {
  vi: { event: "Sự kiện", when: "Khi nào", fields: "Các trường", none: "Không có", same: "Như {event}", envelope: "Sự kiện nào cũng có thêm:" },
  en: { event: "Event", when: "When", fields: "Fields", none: "None", same: "Same as {event}", envelope: "Every event also has:" },
};

/** Every event of telemetry/schema.json, as the privacy page lists them: made
 * from the contract itself, so the page can't say less than the app sends. */
export function eventsTable(schema, lang) {
  const w = EVENT_WORDS[lang];
  const code = (name) => `<code>${escapeHtml(name)}</code>`;
  const rows = Object.entries(schema.events).map(([name, spec]) => {
    const fields =
      typeof spec.fields === "string"
        ? escapeHtml(w.same.replace("{event}", spec.fields))
        : Object.keys(spec.fields).length
          ? Object.keys(spec.fields).map(code).join(", ")
          : w.none;
    return `    <tr><td>${code(name)}</td><td>${escapeHtml(spec.when[lang])}</td><td>${fields}</td></tr>`;
  });
  return [
    `<div class="table-wrap">`,
    `<table>`,
    `  <thead>`,
    `    <tr><th scope="col">${w.event}</th><th scope="col">${w.when}</th><th scope="col">${w.fields}</th></tr>`,
    `  </thead>`,
    `  <tbody>`,
    ...rows,
    `  </tbody>`,
    `</table>`,
    `</div>`,
    `<p>${w.envelope} ${Object.keys(schema.envelope).map(code).join(", ")}.</p>`,
  ].join("\n");
}

function breadcrumbNav(ctx, page, lang) {
  const list = crumbs(ctx, page, lang);
  const items = list.map((crumb, i) =>
    i === list.length - 1
      ? `  <li><span aria-current="page">${escapeHtml(crumb.name)}</span></li>`
      : `  <li><a href="${crumb.path}">${escapeHtml(crumb.name)}</a></li>`,
  );
  return [`<nav class="breadcrumb" aria-label="${escapeHtml(ctx.SITE.words[lang].breadcrumb)}">`, `<ol>`, ...items, `</ol>`, `</nav>`].join("\n");
}

// The JSON-LD @graph of one page (design D6).
export function jsonLdGraph(ctx, page, lang, dateModified) {
  const { SITE, GUIDES, version } = ctx;
  const origin = SITE.origin;
  const abs = (path) => origin + path;
  const url = abs(page.path[lang]);
  const home = abs(ctx.home.path[lang]);
  const ids = { website: `${origin}/#website`, person: `${origin}/#ben-piaz`, app: `${origin}/#app`, source: `${origin}/#source` };
  const ref = (id) => ({ "@id": id });
  const texts = page[lang];

  const graph = [
    {
      "@type": "WebSite",
      "@id": ids.website,
      name: SITE.name,
      url: `${origin}/`,
      inLanguage: ["vi", "en"],
      publisher: ref(ids.person),
    },
    {
      "@type": "Person",
      "@id": ids.person,
      name: SITE.author.name,
      url: `${origin}/`,
      image: SITE.author.image,
      sameAs: SITE.author.sameAs,
    },
    {
      "@type": "SoftwareApplication",
      "@id": ids.app,
      name: SITE.name,
      url: home,
      applicationCategory: "DeveloperApplication",
      operatingSystem: SITE.app.operatingSystem,
      offers: { "@type": "Offer", price: "0", priceCurrency: "USD", url: home },
      isAccessibleForFree: true,
      downloadUrl: SITE.downloads.map((d) => d.url),
      softwareVersion: version.version,
      dateModified: version.date,
      description: SITE.app.description[lang],
      featureList: SITE.app.featureList[lang],
      softwareRequirements: SITE.app.softwareRequirements[lang],
      screenshot: SITE.screenshots,
      image: SITE.icon,
      author: ref(ids.person),
      publisher: ref(ids.person),
      // The license this very version shipped under, not the current one.
      license: SITE.releaseLicense(version.version),
      inLanguage: ["en", "vi"],
    },
    {
      "@type": "SoftwareSourceCode",
      "@id": ids.source,
      name: `${SITE.name} source code`,
      codeRepository: SITE.repo,
      programmingLanguage: "Rust",
      license: SITE.license,
      author: ref(ids.person),
      targetProduct: ref(ids.app),
    },
  ];

  const webpage = {
    "@type": page.type === "hub" ? "CollectionPage" : "WebPage",
    "@id": `${url}#webpage`,
    url,
    name: texts.title,
    description: texts.description,
    inLanguage: lang,
    isPartOf: ref(ids.website),
    about: ref(ids.app),
    dateModified,
    primaryImageOfPage: { "@type": "ImageObject", url: SITE.ogImage.url, width: SITE.ogImage.width, height: SITE.ogImage.height },
  };
  if (hasCrumbs(page)) webpage.breadcrumb = ref(`${url}#breadcrumb`);
  if (page.type === "hub") webpage.mainEntity = ref(`${url}#guides`);
  graph.push(webpage);

  if (hasCrumbs(page)) {
    graph.push({
      "@type": "BreadcrumbList",
      "@id": `${url}#breadcrumb`,
      itemListElement: crumbs(ctx, page, lang).map((crumb, i) => ({ "@type": "ListItem", position: i + 1, name: crumb.name, item: abs(crumb.path) })),
    });
  }
  if (page.type === "guide") {
    graph.push({
      "@type": "TechArticle",
      "@id": `${url}#article`,
      headline: texts.h1,
      description: texts.description,
      inLanguage: lang,
      author: ref(ids.person),
      publisher: ref(ids.person),
      datePublished: page.datePublished,
      dateModified,
      image: SITE.ogImage.url,
      mainEntityOfPage: ref(`${url}#webpage`),
      about: ref(ids.app),
    });
  }
  if (page.type === "hub") {
    graph.push({
      "@type": "ItemList",
      "@id": `${url}#guides`,
      itemListElement: GUIDES.map((guide, i) => ({ "@type": "ListItem", position: i + 1, url: abs(guidePath(guide, lang)), name: guide[lang].h1 })),
    });
  }
  return { "@context": "https://schema.org", "@graph": graph };
}

// The generated <head> block (design D5).
export function seoBlock(ctx, page, lang, dateModified) {
  const { SITE } = ctx;
  const other = lang === "vi" ? "en" : "vi";
  const texts = page[lang];
  const url = SITE.origin + page.path[lang];
  const og = SITE.ogImage;
  const tags = [`<title>${escapeHtml(texts.title)}</title>`, `<meta name="description" content="${escapeHtml(texts.description)}" />`, `<meta name="author" content="${escapeHtml(SITE.author.name)}" />`];
  if (page.noindex) {
    tags.push(`<meta name="robots" content="noindex" />`);
  } else {
    tags.push(
      `<link rel="canonical" href="${url}" />`,
      `<link rel="alternate" hreflang="vi" href="${SITE.origin + page.path.vi}" />`,
      `<link rel="alternate" hreflang="en" href="${SITE.origin + page.path.en}" />`,
      `<link rel="alternate" hreflang="x-default" href="${SITE.origin + page.path.en}" />`,
    );
  }
  tags.push(`<meta property="og:type" content="${page.ogType}" />`, `<meta property="og:site_name" content="${escapeHtml(SITE.name)}" />`, `<meta property="og:title" content="${escapeHtml(texts.title)}" />`, `<meta property="og:description" content="${escapeHtml(texts.description)}" />`);
  if (!page.noindex) tags.push(`<meta property="og:url" content="${url}" />`);
  tags.push(
    `<meta property="og:image" content="${og.url}" />`,
    `<meta property="og:image:width" content="${og.width}" />`,
    `<meta property="og:image:height" content="${og.height}" />`,
    `<meta property="og:image:alt" content="${escapeHtml(og.alt[lang])}" />`,
    `<meta property="og:locale" content="${SITE.locale[lang]}" />`,
    `<meta property="og:locale:alternate" content="${SITE.locale[other]}" />`,
    `<meta name="twitter:card" content="summary_large_image" />`,
    `<meta name="twitter:title" content="${escapeHtml(texts.title)}" />`,
    `<meta name="twitter:description" content="${escapeHtml(texts.description)}" />`,
    `<meta name="twitter:image" content="${og.url}" />`,
    `<meta name="twitter:image:alt" content="${escapeHtml(og.alt[lang])}" />`,
    `<meta name="twitter:creator" content="${SITE.author.twitter}" />`,
  );
  if (!page.noindex) {
    const json = JSON.stringify(jsonLdGraph(ctx, page, lang, dateModified)).replace(/</g, "\\u003c");
    tags.push(`<script type="application/ld+json">${json}</script>`);
  }
  return tags.join("\n    ");
}

// ---------- crawler files ----------

export function sitemapXml(entries) {
  const urls = entries.map((e) => `  <url>\n    <loc>${escapeHtml(e.url)}</loc>\n    <lastmod>${e.lastmod}</lastmod>\n  </url>`);
  return `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${urls.join("\n")}\n</urlset>\n`;
}

export function llmsTxt(ctx) {
  const { SITE, GUIDES, version } = ctx;
  const abs = (path) => SITE.origin + path;
  const lines = [
    "# Piaz Switch",
    "",
    `> Piaz Switch is a free Windows and macOS app by Ben Piaz that switches between Claude Code, Codex, Cursor and Antigravity IDE accounts without signing out, and shows how much each account has left. It is free to use and not for sale.`,
    "",
    `Website: ${abs("/en/")} (English), ${abs("/")} (Vietnamese).`,
    "",
    "## Key facts",
    "",
    "- Platforms: Windows 10/11 (64-bit) and macOS 11 or later (Apple Silicon and Intel). It lives in the system tray or menu bar, and ships a `piaz-switch` command line.",
    "- Switching: Claude Code switches at once and open sessions follow; a running Codex keeps the old account until it is restarted; Cursor and Antigravity IDE read their login only at startup, so Piaz Switch asks, closes the editor, switches and opens it again.",
    "- Antigravity and Google's terms: Google's [Antigravity FAQ](https://antigravity.google/docs/faq) says that using third-party software, tools or services to access Antigravity violates Google's Terms of Service and can result in suspension or termination of the account, and that automating account rotation is not supported under consumer plans. Piaz Switch is third-party software that reads and writes Antigravity IDE's stored login; it never calls Google, never switches Antigravity automatically and doesn't touch the Antigravity 2 app or `agy`.",
    "- Adding accounts: Add Account runs each tool's own sign-in (`claude auth login`, `codex login`) in a private folder, so the account in use is never touched. Cursor signs in through its browser page; Antigravity IDE in a temporary window of its own. The `piaz-switch` command line can add Claude Code and Codex accounts (`enroll … --sign-in`) but not Cursor or Antigravity IDE ones (use the app), and switches those two editors only while they are closed.",
    "- Limits shown: 5-hour, weekly or monthly, and per-model usage with reset times and pace, plus an All accounts together row per tool, weighted by plan.",
    "- Automation: automatic switching (at a chosen share, to the account with the most left or the one whose week resets first) and warm-up cover Claude Code only.",
    "- Cost: tokens and estimated cost at API prices, read from the Claude Code and Codex logs on the computer.",
    `- Privacy: no account with Piaz Switch and no server that holds logins. Parked logins are encrypted with AES-256-GCM, with the key in Windows Credential Manager or the macOS Keychain; each login only goes to the service that issued it. The app sends anonymous usage statistics (account counts, how full limits get, switches; never an email, an account name or a login), which \`PIAZ_SWITCH_TELEMETRY=0\` or \`DO_NOT_TRACK=1\` turns off: [what is sent and how to turn it off](${abs("/en/privacy/")}).`,
    "- Signing: the macOS app is signed and notarized by Apple; the Windows installer is not code-signed yet.",
    "- License: everything published after 0.6.2 is under the Piaz Switch License 1.0: free to use, at work too; the source is public to read and build for yourself; selling it, cloning it into another product or giving out copies is not allowed. Versions up to 0.6.2 shipped under MIT with the Commons Clause and stay under it. Either way the app is source-available.",
    `- Latest version: ${version.version} (${version.date}).`,
    "",
    "## Guides",
    "",
    ...GUIDES.map((guide) => `- [${guide.en.h1}](${abs(guidePath(guide, "en"))}): ${guide.en.description}`),
    "",
    "## Download",
    "",
    ...SITE.downloads.map((d) => `- [${d.label}](${d.url})`),
    `- [All releases](${SITE.releases})`,
    "",
    "## Source",
    "",
    `- [GitHub repository](${SITE.repo})`,
    `- [Changelog](${SITE.changelog})`,
    `- [License](${SITE.license})`,
    "",
    "## Optional",
    "",
    `- [Piaz Switch in Vietnamese](${abs("/")}): the same page in Vietnamese.`,
    `- [Guides in Vietnamese](${abs("/guides/")}): the four guides in Vietnamese.`,
    `- [Ben Piaz on YouTube](${SITE.author.sameAs[0]})`,
    `- [Ben Piaz on X](${SITE.author.sameAs[1]})`,
    `- [Ben Piaz on GitHub](${SITE.author.sameAs[2]})`,
    "",
  ];
  return lines.join("\n");
}

// ---------- links ----------

function idsIn(html) {
  return new Set([...html.matchAll(/\sid\s*=\s*"([^"]+)"/g)].map((m) => m[1]));
}

// Every root-absolute href/src must reach a built file, and every #fragment an
// id on the page it points to.
export function checkLinks(outDir, htmlFiles) {
  const cache = new Map();
  const read = (rel) => {
    if (!cache.has(rel)) cache.set(rel, readFileSync(join(outDir, rel), "utf8"));
    return cache.get(rel);
  };
  const target = (path) => {
    const rel = decodeURIComponent(path).replace(/^\//, "");
    const candidates = rel === "" || rel.endsWith("/") ? [rel + "index.html"] : [rel, rel + "/index.html"];
    return candidates.find((c) => existsSync(join(outDir, c)) && statSync(join(outDir, c)).isFile()) ?? null;
  };
  const problems = [];
  for (const rel of htmlFiles) {
    const html = read(rel);
    for (const m of html.matchAll(/\s(?:href|src)\s*=\s*"([^"]*)"/g)) {
      const value = m[1];
      let file = rel;
      let fragment = null;
      if (value.startsWith("#")) {
        fragment = value.slice(1);
      } else if (value.startsWith("/") && !value.startsWith("//")) {
        const [pathPart, frag = null] = value.split("#");
        file = target(pathPart.split("?")[0]);
        if (!file) {
          problems.push(`${rel}: ${value} does not resolve to a built file`);
          continue;
        }
        fragment = frag;
      } else {
        continue;
      }
      if (fragment && file.endsWith(".html") && !idsIn(read(file)).has(decodeURIComponent(fragment))) {
        problems.push(`${rel}: ${value} points to #${fragment}, which ${file} does not have`);
      }
    }
  }
  if (problems.length) throw new BuildError(`unresolved internal links:\n  ${problems.join("\n  ")}`);
}

// ---------- the build ----------

function readSource(siteDir, rel) {
  const path = join(siteDir, rel);
  if (!existsSync(path)) return null;
  return toLf(readFileSync(path, "utf8"));
}

export async function build({ siteDir = SITE_DIR, outDir = join(siteDir, "dist"), changelog = join(siteDir, "..", "CHANGELOG.md"), now = new Date(), git } = {}) {
  const { SITE, GUIDES, PAGES, LANGS } = await import(pathToFileURL(join(siteDir, "pages.mjs")).href);
  const home = PAGES.find((p) => p.type === "home");
  const hub = PAGES.find((p) => p.type === "hub");
  if (!home || !hub) fail("pages.mjs", "needs a home page and a guides hub");
  const privacy = PAGES.find((p) => p.id === "privacy");
  if (!privacy) fail("pages.mjs", "needs the privacy page: the footer links to it");

  if (!existsSync(changelog)) fail(changelog, "missing CHANGELOG");
  const version = parseChangelog(readFileSync(changelog, "utf8"), changelog);

  const keyText = readSource(siteDir, "indexnow.json");
  if (keyText == null) fail("indexnow.json", "missing content file");
  let key;
  try {
    key = JSON.parse(keyText).key;
  } catch (e) {
    fail("indexnow.json", `not valid JSON (${e.message})`);
  }
  if (!/^[0-9a-f]{32}$/.test(key ?? "")) fail("indexnow.json", '"key" must be 32 lowercase hex characters');

  // The statistics contract, which the privacy page lists event by event.
  const schemaFile = join(siteDir, "..", "telemetry", "schema.json");
  if (!existsSync(schemaFile)) fail(schemaFile, "missing the statistics contract");
  let telemetry;
  try {
    telemetry = JSON.parse(readFileSync(schemaFile, "utf8"));
  } catch (e) {
    fail(schemaFile, `not valid JSON (${e.message})`);
  }

  const ctx = { SITE, GUIDES, PAGES, home, hub, version, telemetry };
  const loadPartial = (name) => readSource(siteDir, `partials/${name}.html`);

  // Check every source file once, so an error names the file it is in.
  const sources = new Set(PAGES.map((p) => p.source));
  const partialsDir = join(siteDir, "partials");
  if (existsSync(partialsDir)) for (const f of readdirSync(partialsDir)) if (f.endsWith(".html")) sources.add(`partials/${f}`);
  for (const page of PAGES) if (page.article) for (const lang of LANGS) sources.add(page.article[lang]);
  for (const rel of sources) {
    const text = readSource(siteDir, rel);
    if (text == null) fail(rel, "missing content file");
    checkPlaceholders(text, rel);
    for (const lang of LANGS) stripLangDocument(text, lang, rel);
    applyLangAttributes(text, "vi", rel);
    if ((rel.startsWith("guides/") || rel.startsWith("pages/")) && /<h1[\s>]/i.test(text)) fail(rel, "has an <h1>: the layout writes it from the h1 in pages.mjs");
  }

  rmSync(outDir, { recursive: true, force: true });
  mkdirSync(outDir, { recursive: true });

  const built = [];
  const dateCache = new Map();
  for (const page of PAGES) {
    for (const lang of LANGS) {
      const other = lang === "vi" ? "en" : "vi";
      const texts = page[lang];
      if (!texts?.title || !texts?.description) fail("pages.mjs", `page "${page.id}" has no ${lang} title or description`);

      const included = resolveIncludes(readSource(siteDir, page.source), page.source, loadPartial);
      const files = [page.source, ...included.files, "pages.mjs"];
      const handlers = {};
      if (page.type === "home" || page.type === "hub") handlers["guide-list"] = () => guideCards(ctx, lang, page.type === "hub" ? "h2" : "h3");
      if (hasCrumbs(page)) handlers.breadcrumb = () => breadcrumbNav(ctx, page, lang);
      if (page.type === "doc") {
        if (!texts.h1 || texts.h1.length > 110) fail("pages.mjs", `page "${page.id}" needs a ${lang} h1 of at most 110 characters`);
        files.push(page.article[lang], "../telemetry/schema.json");
        handlers.article = () => {
          const body = readSource(siteDir, page.article[lang]).replace(/\n$/, "");
          return `<h1>${escapeHtml(texts.h1)}</h1>\n${body.replace("<!-- @telemetry-events -->", () => eventsTable(telemetry, lang))}`;
        };
      }
      if (page.type === "guide") {
        if (!texts.h1 || texts.h1.length > 110) fail("pages.mjs", `guide "${page.id}" needs a ${lang} h1 of at most 110 characters`);
        files.push(page.article[lang]);
        handlers.article = () => `<h1>${escapeHtml(texts.h1)}</h1>\n${readSource(siteDir, page.article[lang]).replace(/\n$/, "")}`;
        handlers.related = () => relatedList(ctx, page, lang);
      }
      let html = applyMarkers(included.html, page.source, handlers);
      html = stripLangDocument(html, lang, page.source);
      html = applyLangAttributes(html, lang, page.source);

      const dateKey = files.join("|");
      if (!dateCache.has(dateKey)) dateCache.set(dateKey, lastModified(files, { cwd: siteDir, now, git }));
      const dateModified = pageDate(dateCache.get(dateKey), { showsVersion: VERSION_PLACEHOLDER.test(html), releaseDate: version.date });

      if (!html.includes("<!-- @seo -->")) fail(page.source, "has no <!-- @seo --> marker in <head>");
      html = html.replace("<!-- @seo -->", () => seoBlock(ctx, page, lang, dateModified));

      const altPath = page.type === "404" ? home.path[other] : page.path[other];
      html = fillPlaceholders(
        html,
        {
          lang,
          home: home.path[lang],
          home_top: page.type === "home" ? "#top" : home.path[lang],
          guides: hub.path[lang],
          privacy: privacy.path[lang],
          alt_url: altPath,
          alt_lang: other,
          version: `v${version.version}`,
          version_date: version.date,
          updated: dateModified.slice(0, 10),
          year: String(now.getFullYear()),
        },
        page.source,
      );
      html = setHtmlLang(html, lang, page.source);
      if (/<!--\s*@/.test(html)) fail(page.source, `an unknown marker is left in the ${lang} page`);
      if (/\s[\w-]+:(vi|en)\s*=/.test(html)) fail(page.source, `a NAME:vi / NAME:en attribute is left in the ${lang} page`);

      const out = outFile(page.path[lang]);
      mkdirSync(dirname(join(outDir, out)), { recursive: true });
      writeFileSync(join(outDir, out), html);
      built.push({ id: page.id, type: page.type, lang, path: page.path[lang], url: SITE.origin + page.path[lang], out, lastmod: dateModified, indexable: !page.noindex });
    }
  }

  // Files served as they are; the plain-text ones with LF line ends whatever
  // the checkout did to them.
  for (const rel of ["styles.css", "main.js", "_headers", "robots.txt"]) {
    if (!existsSync(join(siteDir, rel))) fail(rel, "missing content file");
    if (rel === "_headers" || rel === "robots.txt") writeFileSync(join(outDir, rel), readSource(siteDir, rel));
    else copyFileSync(join(siteDir, rel), join(outDir, rel));
  }
  cpSync(join(siteDir, "assets"), join(outDir, "assets"), { recursive: true });

  const indexable = built.filter((b) => b.indexable);
  writeFileSync(join(outDir, "sitemap.xml"), sitemapXml(indexable));
  writeFileSync(join(outDir, "llms.txt"), llmsTxt(ctx));
  writeFileSync(join(outDir, `${key}.txt`), key);

  checkLinks(
    outDir,
    built.map((b) => b.out),
  );
  return { pages: built, version, key, outDir };
}

// ---------- command line ----------

function isMain() {
  if (!process.argv[1]) return false;
  const self = fileURLToPath(import.meta.url);
  const arg = resolve(process.argv[1]);
  return process.platform === "win32" ? self.toLowerCase() === arg.toLowerCase() : self === arg;
}

if (isMain()) {
  build()
    .then((result) => {
      const indexable = result.pages.filter((p) => p.indexable).length;
      console.log(`build.mjs: built ${result.pages.length} pages (${indexable} in the sitemap) for v${result.version.version} into ${result.outDir}`);
    })
    .catch((error) => {
      console.error(`build.mjs: ${error instanceof BuildError ? error.message : error.stack}`);
      process.exit(1);
    });
}
