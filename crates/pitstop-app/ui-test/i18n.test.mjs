// The window's words, in both languages. Run from the repository's root:
// node --test "crates/pitstop-app/ui-test/*.test.mjs"

import assert from "node:assert/strict";
import { describe, test } from "node:test";

import { load, plain, SCRIPTS, source } from "./scripts.mjs";

const { en, vi } = plain(load("i18n.js")("STRINGS"));
const { err: enErrors, ...enWords } = en;
const { err: viErrors, ...viWords } = vi;

const placeholders = (text) => [...new Set(text.match(/\{\w+\}/g))].sort();

/** The keys whose texts don't take the same {placeholders} in both. */
const uneven = (one, other) =>
  Object.keys(one)
    .filter((key) => key in other && placeholders(one[key]).join() !== placeholders(other[key]).join())
    .map((key) => `${key}: ${placeholders(one[key])} / ${placeholders(other[key])}`);

describe("English and Vietnamese", () => {
  test("have the same keys", () => {
    assert.deepEqual(Object.keys(viWords).sort(), Object.keys(enWords).sort());
  });

  test("take the same placeholders for each key", () => {
    assert.deepEqual(uneven(enWords, viWords), []);
  });

  // The app sends its errors in English, so `err` holds English only for those
  // the window words better: each of these needs its Vietnamese, not the reverse.
  test("word the same errors, with the same placeholders", () => {
    assert.deepEqual(
      Object.keys(enErrors).filter((code) => !(code in viErrors)),
      [],
    );
    assert.deepEqual(uneven(enErrors, viErrors), []);
  });
});

test("every word the scripts ask for by name exists", () => {
  const missing = [];
  for (const name of SCRIPTS) {
    for (const [, key] of source(name).matchAll(/\bt\("(\w+)"[,)]/g)) {
      if (!(key in enWords)) missing.push(`${name}: ${key}`);
    }
  }
  assert.deepEqual(missing, []);
});
