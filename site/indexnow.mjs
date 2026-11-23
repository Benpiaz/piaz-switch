// Tells IndexNow (Bing, and the engines that share its submissions) about every
// page in the sitemap. Run it after a deploy:
//
//   node indexnow.mjs            check the live key file, then submit
//   node indexnow.mjs --dry-run  print what would be sent, without any request
//
// Node built-ins and the global fetch only.

import { readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const SITE_DIR = dirname(fileURLToPath(import.meta.url));
export const ENDPOINT = "https://api.indexnow.org/indexnow";

export async function payload(siteDir = SITE_DIR) {
  const { SITE, LANGS, indexablePages } = await import(pathToFileURL(join(siteDir, "pages.mjs")).href);
  const { key } = JSON.parse(readFileSync(join(siteDir, "indexnow.json"), "utf8"));
  if (!/^[0-9a-f]{32}$/.test(key ?? "")) throw new Error('indexnow.json: "key" must be 32 lowercase hex characters');
  const urlList = indexablePages().flatMap((page) => LANGS.map((lang) => SITE.origin + page.path[lang]));
  return { host: SITE.host, key, keyLocation: `${SITE.origin}/${key}.txt`, urlList };
}

export async function submit({ dryRun = false, fetchImpl = globalThis.fetch, log = console.log, siteDir = SITE_DIR } = {}) {
  const body = await payload(siteDir);
  if (dryRun) {
    log(`Dry run: would POST to ${ENDPOINT}`);
    log(JSON.stringify(body, null, 2));
    return 0;
  }

  // The engines fetch keyLocation to check ownership, so it must be live first.
  let live;
  try {
    const response = await fetchImpl(body.keyLocation, { redirect: "follow", headers: { "Cache-Control": "no-cache" } });
    live = response.status === 200 && (await response.text()) === body.key;
  } catch (error) {
    live = false;
    log(`Could not fetch ${body.keyLocation}: ${error.message}`);
  }
  if (!live) {
    log(`${body.keyLocation} does not return the key yet: deploy first (cd site && npx wrangler deploy), then run this again.`);
    return 1;
  }

  const response = await fetchImpl(ENDPOINT, {
    method: "POST",
    headers: { "Content-Type": "application/json; charset=utf-8" },
    body: JSON.stringify(body),
  });
  const text = await response.text().catch(() => "");
  log(`IndexNow answered ${response.status} ${response.statusText} for ${body.urlList.length} URLs${text ? `: ${text}` : ""}`);
  return response.status === 200 || response.status === 202 ? 0 : 1;
}

function isMain() {
  if (!process.argv[1]) return false;
  const self = fileURLToPath(import.meta.url);
  const arg = resolve(process.argv[1]);
  return process.platform === "win32" ? self.toLowerCase() === arg.toLowerCase() : self === arg;
}

if (isMain()) {
  submit({ dryRun: process.argv.includes("--dry-run") })
    .then((code) => process.exit(code))
    .catch((error) => {
      console.error(`indexnow.mjs: ${error.message}`);
      process.exit(1);
    });
}
