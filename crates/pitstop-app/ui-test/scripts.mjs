// Loads the window's own scripts into a page-less context, so the tests run
// the very files the app ships. They are classic scripts: what they declare
// is shared by the whole page, and here by the context.

import { readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const UI_DIR = join(dirname(fileURLToPath(import.meta.url)), "..", "ui");

export const SCRIPTS = readdirSync(UI_DIR).filter((name) => name.endsWith(".js"));

export const source = (name) => readFileSync(join(UI_DIR, name), "utf8");

/** The named scripts, run in order. The answer reads anything they declare:
 * `run("STRINGS.en.usage")`. */
export function load(...names) {
  const context = vm.createContext({ document: { documentElement: {} } });
  for (const name of names) vm.runInContext(source(name), context, { filename: name });
  return (expression) => vm.runInContext(expression, context);
}

/** A copy made of this side's own objects, for deepEqual: an object from the
 * context has another realm's prototype. */
export const plain = (value) => (value === undefined ? undefined : JSON.parse(JSON.stringify(value)));
