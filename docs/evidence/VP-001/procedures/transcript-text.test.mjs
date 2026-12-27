// `node --test` unit tests for `transcript-text.mjs`: the one `asciiJson`
// every VP-001 scenario writes its transcript through.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { asciiJson } from './transcript-text.mjs';

test('asciiJson escapes a non-ASCII BMP character and a newline as one code unit each', () => {
  assert.equal(asciiJson('a\n\u00e9'), '"a\\n\\u00e9"');
  assert.doesNotMatch(asciiJson('line1\nline2'), /\n/u);
});

test('asciiJson keeps both surrogates of a non-BMP character, so the output is still valid JSON', () => {
  assert.equal(asciiJson('\u{1F600}'), '"\\ud83d\\ude00"');
  assert.equal(JSON.parse(asciiJson({ k: 'x\u{1F600}\u202e\n' })).k, 'x\u{1F600}\u202e\n');
  assert.doesNotMatch(asciiJson('\u{1F600}'), /[^\x20-\x7e]/u);
});

test('asciiJson of printable ASCII is plain JSON', () => {
  assert.equal(asciiJson({ a: [1, 'b', null] }), '{"a":[1,"b",null]}');
});
