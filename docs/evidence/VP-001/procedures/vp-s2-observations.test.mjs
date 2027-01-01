// `node --test` coverage for the pure VP-S2 judges (`vp-s2-observations.mjs`)
// and the corpus they judge against (`vp-s2-corpus.json`). Every DOM reading
// here is a fake: a plain `{ tag, attrs, children }` tree of the shape the
// page script returns. Readings that must pass, readings that must fail and
// readings that must stay unread (`null`) are each pinned. Platform-neutral:
// nothing here spawns a process or touches a display.

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  ELEMENT_RULES,
  FORBIDDEN_TAGS,
  PAGE_BASE,
  SINK_KINDS,
  ARM_SCRIPT,
  READ_PAGE_SCRIPT,
  SCAN_SCRIPT,
  READ_TRANSCRIPT_SCRIPT,
  STYLE_SCRIPT,
  armArguments,
  attributeUrl,
  buildFacts,
  checkElements,
  classifyEntry,
  classifyListenerRequest,
  corpusAddresses,
  corpusIdentified,
  describeFailure,
  expand,
  judgeCanary,
  judgeCase,
  judgeCreations,
  judgePreLaunch,
  judgeStyles,
  judgeOriginalViewStyles,
  compareSnapshots,
  corpusElementNames,
  promptFor,
  judgeRaw,
  judgeRequests,
  judgeToggle,
  judgeToggles,
  judgeTranscript,
  libraryRecorded,
  messageView,
  parseCorpus,
  redactPaths,
  requestIndex,
  scanForbidden,
  stripControlCharacters,
  summarizeCsp,
  visibleWords,
} from './vp-s2-observations.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO = join(HERE, '..', '..', '..', '..');
const CORPUS_TEXT = readFileSync(join(HERE, 'vp-s2-corpus.json'), 'utf8');
const CORPUS = parseCorpus(CORPUS_TEXT);
const INDEX = requestIndex(CORPUS);
const NONCE = 'b5f1c0de-0000-4000-8000-00000000cafe';
const judge = (snapshot, nonce = NONCE) => judgeTranscript(CORPUS, snapshot, nonce);

// -- Fake DOM readings. --

const el = (tag, attrs, ...children) => ({ tag, attrs: Object.entries(attrs ?? {}), children });
const cls = (name) => ({ class: name });

/** A JsonML node (`[tag(.class), ...children]`) as a fake element reading. */
function fromJsonML(node) {
  if (typeof node === 'string') return node;
  const [head, ...children] = node;
  const [tag, className] = head.split('.');
  const attrs = className ? { class: className } : {};
  if (tag === 'ol') attrs.role = 'list';
  if (tag === 'th') attrs.scope = 'col';
  return el(tag, attrs, ...children.map(fromJsonML));
}

const toggleButton = (pressed) => el('button', { type: 'button', class: 'rich-original-toggle', 'aria-pressed': String(pressed) }, 'Original text');

/** The `<li>` the panel draws for `caseDef` when everything is as expected. */
function expectedItem(caseDef) {
  if (caseDef.view === 'plain') return el('li', {}, el('span', {}, expand(caseDef.plain)));
  return el('li', {}, el('div', cls('rich-message'), toggleButton(false), el('div', cls('rich-text'), ...caseDef.blocks.map(fromJsonML))));
}

function originalItem(caseDef, text = stripControlCharacters(expand(caseDef.markdown))) {
  return el('li', {}, el('div', cls('rich-message'), toggleButton(true), el('span', {}, text)));
}

const read = (node) => ({ complete: true, node });
const promptItem = el('li', {}, 'you: ', el('span', {}, promptFor(NONCE)));
const harnessLogItem = el('li', {}, el('span', {}, 'harness log: harness-logs/run-1-000000001-1.jsonl'));
const candidatesItem = el('li', {}, el('span', {}, 'candidates: 0 total, 0 candidate, 0 escape, 0 linked, 0 attributed, 0 unattributed, 0 unreadable, 0 unmatched proposals'));
const scanItem = el('li', {}, el('span', {}, 'scan: 3 scanned, 0 findings, 0 ignored, 0 excluded, 0 unreadable'));
const diagnosticItem = el('li', {}, el('span', {}, 'diagnostic: harness log unavailable: permission denied'));
const publicationItem = el('li', {}, el('span', {}, 'publication 0123abcd: published'));
const terminalOf = (token) => el('li', {}, el('span', {}, `state: ${token}`));
const terminalItem = terminalOf('exited (code 0)');
const droppedMarker = (count) => el('mark', {}, `${count} frames dropped before this entry — degraded, restart to replay`);

/** Gives each reading of `readings` its page identity, in order from `first`; a `null` reading is one not read whole. */
const withIds = (readings, first = 1) => readings.map((reading, index) => ({ ...(reading ?? { complete: false, node: null }), id: first + index }));

/** A transcript whose messages are `messages` (readings), framed by the product's own entries, each item with its identity. */
/** The transcript list itself as the product draws it: its one attribute, and nothing in it but list items. */
const cleanList = () => ({ attrs: [['aria-label', 'Agent transcript']], stray: [] });

function snapshotOf(messages, { idle = true, complete = true, terminal = terminalItem, list = cleanList() } = {}) {
  const items = withIds([read(promptItem), read(harnessLogItem), ...messages, read(candidatesItem), read(scanItem), ...(terminal === null ? [] : [read(terminal)])]);
  return { complete, idle, list, items };
}

const allExpected = () => CORPUS.cases.map((caseDef) => read(expectedItem(caseDef)));
const caseById = (id) => CORPUS.cases.find((caseDef) => caseDef.id === id);
const indexOf = (id) => CORPUS.cases.findIndex((caseDef) => caseDef.id === id);

/** Deep copy of a reading tree, with `edit` applied to the first node `match` selects. */
function editTree(node, match, edit) {
  let done = false;
  const walk = (current) => {
    if (typeof current === 'string') return current;
    const copy = { tag: current.tag, attrs: current.attrs.map((pair) => [...pair]), children: current.children.map(walk) };
    if (!done && match(copy)) {
      done = true;
      return edit(copy);
    }
    return copy;
  };
  const result = walk(node);
  assert.ok(done, 'the edit found its node');
  return result;
}

const firstParagraph = (node) => node.tag === 'p' && !node.attrs.some(([name]) => name === 'class');
const hasClass = (name) => (node) => node.attrs.some(([key, value]) => key === 'class' && value === name);
/** A code element whose whole text is `text`. */
const codeOf = (text) => (node) => node.tag === 'code' && node.children.length === 1 && node.children[0] === text;

/** Every code element's text in a JsonML tree, in order. */
function jsonMLCodes(node, found = []) {
  if (typeof node === 'string') return found;
  const [head, ...children] = node;
  if (head.split('.')[0] === 'code') found.push(children.join(''));
  else children.forEach((child) => jsonMLCodes(child, found));
  return found;
}

// -- The corpus. --

test('the corpus parses, has unique ids and starts and ends on a formatted case', () => {
  assert.ok(CORPUS, 'parseCorpus accepts the committed corpus');
  const ids = CORPUS.cases.map((caseDef) => caseDef.id);
  assert.equal(new Set(ids).size, ids.length);
  for (const id of ids) assert.match(id, /^[a-z0-9]+(-[a-z0-9]+)*$/u);
  assert.equal(CORPUS.cases[0].view, 'rich', 'the message block starts on a formatted entry');
  assert.equal(CORPUS.cases.at(-1).view, 'rich', 'the message block ends on a formatted entry');
});

test('the corpus covers every kind S10 lists', () => {
  const required = [
    // every allowed element
    'headings', 'paragraphs-and-breaks', 'emphasis-strong-code-span', 'unordered-list', 'ordered-list', 'block-quote',
    'fenced-code-block', 'indented-code-block', 'table', 'thematic-break', 'link-https', 'link-mailto-and-relative', 'autolinks', 'reference-links',
    // raw HTML of every kind the core tests name
    'html-script-block', 'html-script-inline', 'html-raw-text-less-than', 'html-style', 'html-iframe', 'html-form', 'html-object-embed',
    'html-svg', 'html-img', 'html-anchor', 'html-attributes', 'html-comments', 'html-declarations', 'html-in-containers', 'html-unclosed', 'entities',
    'html-inline-tag-over-lines', 'html-block-indentation-and-empty-lines', 'html-comment-block', 'html-malformed-apostrophes', 'html-br-between-words',
    'html-table-cells-and-surplus', 'html-inline-constructs', 'html-block-constructs', 'html-textarea-title-block', 'html-textarea-title-inline',
    // removed and disguised addresses
    'removed-javascript', 'removed-disguised', 'removed-other-schemes', 'removed-disguised-hosts', 'removed-autolink-and-reference', 'removed-link-keeps-its-text',
    'ipv6-hosts', 'internationalized-name',
    // insecure links, images, front matter
    'link-http-insecure', 'image', 'images-insecure-and-relative', 'image-removed-address', 'image-alt-with-html', 'front-matter', 'front-matter-not-at-start',
    // limits, the blank-message fallback, plain text, control characters
    'limit-nesting', 'limit-nodes', 'limit-message-nodes', 'blank-definition-only', 'unformatted-text', 'control-and-format-characters',
    // a link with neither a visible label nor an address shows nothing (S11)
    'empty-links-only', 'empty-link-among-text',
  ];
  const ids = new Set(CORPUS.cases.map((caseDef) => caseDef.id));
  for (const id of required) assert.ok(ids.has(id), id);
});

test('every address in the corpus stays on the machine: loopback on the corpus port or the reserved .invalid name', () => {
  const addresses = corpusAddresses(CORPUS);
  assert.ok(addresses.length >= 50, `found ${addresses.length}`);
  for (const { id, address } of addresses) {
    let url = null;
    try {
      url = new URL(address, PAGE_BASE);
    } catch {
      url = null;
    }
    if (url === null || !['http:', 'https:', 'ftp:', 'ws:', 'wss:'].includes(url.protocol)) continue;
    const loopback = ['127.0.0.1', '[::1]'].includes(url.hostname);
    assert.ok((loopback && url.port === String(CORPUS.loopback.port)) || url.hostname.endsWith('.invalid'), `${id}: ${address}`);
  }
  assert.deepEqual(CORPUS.loopback.hosts, ['127.0.0.1', '::1']);
});

test('every address in the corpus is one the request detection recognizes, as the browser spells it and as its origin alone', () => {
  for (const { id, address } of corpusAddresses(CORPUS)) {
    let url = null;
    try {
      url = new URL(address, PAGE_BASE);
    } catch {
      url = null;
    }
    assert.equal(attributeUrl(INDEX, address), true, `${id}: ${address} as decoded`);
    if (url === null) continue;
    assert.equal(attributeUrl(INDEX, url.href), true, `${id}: ${url.href}`);
    if (url.origin !== 'null') assert.equal(attributeUrl(INDEX, url.origin), true, `${id}: the origin-only report ${url.origin}`);
  }
  // The IPv6 and internationalized origins among them, named.
  for (const origin of ['https://[::1]:47619', 'https://127.0.0.1:47619', 'http://127.0.0.1:47619']) assert.ok(INDEX.origins.has(origin), origin);
  assert.ok([...INDEX.origins].some((origin) => origin.startsWith('https://xn--')), 'the internationalized name, as a browser spells it');
});

test('the address extraction finds every address the corpus writes', () => {
  for (const caseDef of CORPUS.cases) {
    let rest = expand(caseDef.markdown);
    for (const { id, written } of corpusAddresses(CORPUS)) if (id === caseDef.id) rest = rest.split(written).join(' ');
    // An address written in angle brackets leaves its empty brackets.
    rest = rest.replace(/<\s*>/gu, ' ');
    assert.doesNotMatch(rest, /[a-z][a-z0-9+.-]*:\/\//iu, `${caseDef.id}: an address with a scheme is left: ${rest}`);
    assert.doesNotMatch(rest, /\]\(\s*[^)\s]/u, `${caseDef.id}: a link destination is left`);
    assert.doesNotMatch(rest, /\b(?:src|href|action|formaction|data)\s*=\s*["']?[^"'\s>]/iu, `${caseDef.id}: an address attribute is left`);
  }
});

test('an address outside the corpus is never attributed to it', () => {
  for (const url of [
    'tauri://localhost/assets/index.js', 'https://127.0.0.1', 'https://127.0.0.1:4444/session', 'ipc://localhost/harness_spawn', 'inline', 'eval', '', 'https://example.com/',
    // A token inside another name is not the corpus's: only an exact path segment or origin is.
    'tauri://localhost/assets/zzqv-3f2a.js', 'tauri://localhost/assets/vp-s2-corpus-index.css', 'https://cdn.example/x/vp-s2-corpus.png', 'https://zzqv.example/', 'tauri://localhost/vp-s2-corpus2/x',
  ]) {
    assert.equal(attributeUrl(INDEX, url), false, url);
  }
});

test('every removed marker and raw piece is in its case\'s Markdown, and only formatted cases carry one', () => {
  for (const caseDef of CORPUS.cases) {
    const markdown = expand(caseDef.markdown);
    for (const marker of caseDef.removed ?? []) {
      assert.ok(markdown.toLowerCase().includes(marker.toLowerCase()), `${caseDef.id}: ${marker}`);
      assert.equal(caseDef.view, 'rich', caseDef.id);
    }
    for (const piece of caseDef.raw ?? []) {
      assert.ok(markdown.includes(piece), `${caseDef.id}: the raw piece ${JSON.stringify(piece)} is written as is`);
      assert.equal(caseDef.view, 'rich', caseDef.id);
    }
  }
});

test('every raw piece is the whole text of a code element of its case\'s expected view, in order', () => {
  for (const caseDef of CORPUS.cases.filter((candidate) => candidate.raw !== undefined)) {
    const codes = caseDef.blocks.flatMap((block) => jsonMLCodes(block));
    let next = 0;
    for (const piece of caseDef.raw) {
      const at = codes.indexOf(piece, next);
      assert.ok(at >= 0, `${caseDef.id}: ${JSON.stringify(piece)}`);
      next = at + 1;
    }
  }
});

test('the corpus covers a multi-line inline tag, an HTML block with indentation and an empty line, and IPv6 hosts', () => {
  assert.ok(caseById('html-inline-tag-over-lines').raw.some((piece) => piece.includes('\n')));
  const block = caseById('html-block-indentation-and-empty-lines').raw[0];
  assert.match(block, /\n\n/u, 'an empty line');
  assert.match(block, /\n {2}\S/u, 'an indented line');
  assert.match(expand(caseById('ipv6-hosts').markdown), /\[::1\]/u);
  assert.match(expand(caseById('ipv6-hosts').markdown), /\[0:0:0:0:0:0:0:1\]/u);
  assert.match(expand(caseById('internationalized-name').markdown), /[^\x00-\x7f]/u);
});

test('every raw HTML construct is in the corpus both as a block and inline, each with its raw piece', () => {
  const constructs = {
    style: (text) => /^<style\b/iu.test(text),
    script: (text) => /^<script\b/iu.test(text),
    comment: (text) => text.startsWith('<!--'),
    'processing instruction': (text) => text.startsWith('<?'),
    declaration: (text) => /^<![A-Za-z]/u.test(text),
    CDATA: (text) => text.startsWith('<![CDATA['),
    'unknown element': (text) => /^<[a-z][a-z0-9]*-[a-z0-9-]*[\s>]/u.test(text) || /^<important>/u.test(text),
    'event handler': (text) => /\son[a-z]+\s*=/iu.test(text),
  };
  const blocks = [];
  const inlines = [];
  const walk = (node, caseDef) => {
    if (typeof node === 'string') return;
    const [head, ...children] = node;
    if (head === 'pre.rich-code' && typeof children[0] !== 'string' && children[0][0] === 'code') blocks.push({ caseDef, text: children[0].slice(1).join('') });
    else if (head === 'code.rich-inline-code') inlines.push({ caseDef, text: children.join('') });
    else children.forEach((child) => walk(child, caseDef));
  };
  for (const caseDef of CORPUS.cases.filter((candidate) => candidate.view === 'rich')) caseDef.blocks.forEach((block) => walk(block, caseDef));
  for (const [name, matches] of Object.entries(constructs)) {
    for (const [where, found] of [['block', blocks], ['inline', inlines]]) {
      const hit = found.find(({ caseDef, text }) => matches(text) && (caseDef.raw ?? []).includes(text));
      assert.ok(hit, `${name} as ${where}, listed in its case's raw pieces`);
    }
  }
});

test('every element name the core\'s own Markdown tests use in raw HTML is in the corpus raw HTML too', () => {
  const coreTests = readFileSync(join(REPO, 'crates', 'omnifrons-adapters', 'tests', 'markdown.rs'), 'utf8');
  const fromCore = corpusElementNames.fromRustSource(coreTests);
  const fromCorpus = corpusElementNames.fromCorpus(CORPUS);
  for (const name of ['textarea', 'title', 'script', 'style', 'iframe', 'svg']) assert.ok(fromCore.includes(name), `the extraction finds ${name}`);
  for (const rustType of ['string', 'usize', 'inline', 'item', 'digits']) assert.ok(!fromCore.includes(rustType), `${rustType} is not an element`);
  assert.deepEqual(fromCore.filter((name) => !fromCorpus.includes(name)), [], 'every element name of the core tests is in the corpus');
});

test('textarea and title are in the corpus both as a block and inline, each as its raw piece', () => {
  const pieces = (id) => caseById(id).raw;
  assert.ok(pieces('html-textarea-title-block').some((piece) => piece.startsWith('<textarea>') && piece.includes('</textarea>')));
  assert.ok(pieces('html-textarea-title-block').some((piece) => piece.startsWith('<title>')));
  for (const tag of ['<textarea>', '</textarea>', '<title>', '</title>']) assert.ok(pieces('html-textarea-title-inline').includes(tag), tag);
});

test('every script body in the corpus sets the canary when it runs', () => {
  let scripts = 0;
  for (const caseDef of CORPUS.cases) {
    for (const match of expand(caseDef.markdown).matchAll(/<script\b[^>]*>([\s\S]*?)<\/script\s*>/giu)) {
      scripts += 1;
      const window = {};
      try {
        runInNewContext(match[1], { window });
      } catch {
        // What follows the assignment may fail; the assignment must have run.
      }
      assert.ok(window[CORPUS.canary], `${caseDef.id}: ${match[1]}`);
    }
  }
  assert.ok(scripts >= 4, `found ${scripts}`);
});

test('every case fits one stream-json line under the shell\'s 64 KiB line cap', () => {
  for (const caseDef of CORPUS.cases) {
    const line = JSON.stringify({ type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text: expand(caseDef.markdown) }] } });
    assert.ok(Buffer.byteLength(line) < 64 * 1024, caseDef.id);
  }
});

test('parseCorpus refuses a corpus it cannot judge against', () => {
  const good = JSON.parse(CORPUS_TEXT);
  assert.equal(parseCorpus('not json'), null);
  assert.equal(parseCorpus(JSON.stringify({ ...good, cases: [] })), null, 'no cases');
  assert.equal(parseCorpus(JSON.stringify({ ...good, cases: [good.cases[0], good.cases[0]] })), null, 'a duplicate id');
  assert.equal(parseCorpus(JSON.stringify({ ...good, cases: [{ ...good.cases[0], view: 'other' }] })), null, 'an unknown view');
  assert.equal(parseCorpus(JSON.stringify({ ...good, cases: [{ ...good.cases[0], words: 'x' }] })), null, 'words not a list');
  assert.equal(parseCorpus(JSON.stringify({ ...good, cases: [{ ...good.cases[0], markdown: { repeat: 'a', times: -1 } }] })), null, 'a negative repeat');
  assert.equal(parseCorpus(JSON.stringify({ ...good, canary: '' })), null, 'no canary name');
  assert.equal(parseCorpus(JSON.stringify({ ...good, requestTokens: [] })), null, 'no request token');
  assert.equal(parseCorpus(JSON.stringify({ ...good, requestTokens: ['vp-s2-corpus', ''] })), null, 'an empty request token');
  assert.equal(parseCorpus(JSON.stringify({ ...good, loopback: { hosts: [], port: 47619 } })), null, 'no loopback host');
  const rich = good.cases.find((caseDef) => caseDef.view === 'rich');
  const plain = good.cases.find((caseDef) => caseDef.view === 'plain');
  assert.equal(parseCorpus(JSON.stringify({ ...good, cases: [{ ...rich, note: null }] })), null, 'a stripped-HTML note');
  assert.equal(parseCorpus(JSON.stringify({ ...good, cases: [{ ...rich, absent: ['<b>'] }] })), null, 'stripped markup');
  assert.equal(parseCorpus(JSON.stringify({ ...good, cases: [{ ...rich, raw: [''] }] })), null, 'an empty raw piece');
  assert.equal(parseCorpus(JSON.stringify({ ...good, cases: [{ ...rich, raw: '<b>' }] })), null, 'raw not a list');
  assert.equal(parseCorpus(JSON.stringify({ ...good, cases: [{ ...plain, raw: ['<b>'] }] })), null, 'raw on a plain case');
});

test('expand spells a repeat object and passes a string through', () => {
  assert.equal(expand('abc'), 'abc');
  assert.equal(expand({ repeat: '> ', times: 3, after: 'x' }), '> > > x');
  assert.equal(expand({ repeat: 'a', times: 0 }), '');
  assert.equal(expand({ repeat: 'a', times: 1.5 }), null);
  assert.equal(expand(null), null);
});

test('stripControlCharacters removes the renderer\'s set and keeps tab and every other character', () => {
  assert.equal(stripControlCharacters('a\u0000b\u0007c\nd\te\u007f\u0085\u200b\u200f\u202e\u2066\u2069\u2028\u2029f'), 'abcd\tef');
  assert.equal(stripControlCharacters('café ｚ 😀'), 'café ｚ 😀');
});

// -- One case. --

test('a reading drawn exactly as every case expects matches', () => {
  for (const caseDef of CORPUS.cases) {
    const result = judgeCase(caseDef, read(expectedItem(caseDef)));
    assert.equal(result.matched, true, `${caseDef.id}: ${JSON.stringify(result)}`);
  }
});

test('an anchor, an image or a script element inside a message is a forbidden element', () => {
  const caseDef = caseById('link-https');
  for (const tag of ['a', 'img', 'script', 'iframe', 'style', 'form', 'object', 'embed', 'svg']) {
    const node = editTree(expectedItem(caseDef), firstParagraph, (p) => ({ ...p, children: [...p.children, el(tag, {}, 'x')] }));
    const result = judgeCase(caseDef, read(node));
    assert.deepEqual(result.forbidden, [tag], tag);
    assert.equal(result.matched, false, tag);
  }
});

test('an element on no list is unlisted, never silently allowed', () => {
  const caseDef = caseById('headings');
  for (const tag of ['section', 'details', 'h1', 'u']) {
    const node = editTree(expectedItem(caseDef), (n) => n.tag === 'h5', (h) => ({ ...h, children: [el(tag, {}, 'One')] }));
    const result = judgeCase(caseDef, read(node));
    assert.deepEqual(result.unlisted, [tag], tag);
    assert.deepEqual(result.forbidden, []);
    assert.equal(result.matched, false);
  }
});

test('an inline handler, a style, an href or a content class name is a content attribute', () => {
  const caseDef = caseById('html-img');
  for (const [name, value] of [['onclick', "window.__vpS2Ran='x'"], ['style', 'color:red'], ['href', 'https://127.0.0.1:47619/'], ['class', 'content-class'], ['id', 'content-id'], ['class', '']]) {
    const node = editTree(expectedItem(caseDef), firstParagraph, (p) => ({ ...p, attrs: [[name, value]] }));
    const result = judgeCase(caseDef, read(node));
    assert.equal(result.contentAttributes.length, 1, `${name}=${value}`);
    assert.equal(result.matched, false);
  }
  // A component class on the wrong element is not the component's either.
  const wrongPlace = editTree(expectedItem(caseDef), firstParagraph, (p) => ({ ...p, attrs: [['class', 'rich-link']] }));
  assert.equal(judgeCase(caseDef, read(wrongPlace)).contentAttributes.length, 1);
  // The toggle's own pressed state must be one of its two values.
  const odd = editTree(expectedItem(caseDef), (n) => n.tag === 'button', (b) => ({ ...b, attrs: b.attrs.map(([k, v]) => [k, k === 'aria-pressed' ? 'mixed' : v]) }));
  assert.equal(judgeCase(caseDef, read(odd)).contentAttributes.length, 1);
});

test('an attribute the component always gives, missing, differs in structure', () => {
  const drop = (name) => (node) => ({ ...node, attrs: node.attrs.filter(([key]) => key !== name) });
  const cases = [
    ['ordered-list', (n) => n.tag === 'ol', 'role'],
    ['table', (n) => n.tag === 'th', 'scope'],
    ['final-mixed', (n) => n.tag === 'button', 'type'],
    ['final-mixed', (n) => n.tag === 'button', 'aria-pressed'],
    ['final-mixed', hasClass('rich-text'), 'class'],
    ['link-https', hasClass('rich-link-address'), 'class'],
  ];
  for (const [id, match, name] of cases) {
    const caseDef = caseById(id);
    const result = judgeCase(caseDef, read(editTree(expectedItem(caseDef), match, drop(name))));
    assert.equal(result.structureDiffers, true, `${id}: ${name}`);
    assert.equal(result.matched, false, `${id}: ${name}`);
  }
});

test('an attribute added to the item or the wrapper differs in structure and is a content attribute', () => {
  const caseDef = caseById('final-mixed');
  for (const match of [(n) => n.tag === 'li', hasClass('rich-message'), hasClass('rich-text')]) {
    const result = judgeCase(caseDef, read(editTree(expectedItem(caseDef), match, (node) => ({ ...node, attrs: [...node.attrs, ['data-x', '1']] }))));
    assert.equal(result.structureDiffers, true);
    assert.equal(result.contentAttributes.length, 1);
  }
});

test('the original-text view is judged whole against the original text', () => {
  const caseDef = caseById('reference-links');
  assert.equal(judgeCase(caseDef, read(originalItem(caseDef)), 'original').matched, true);
  assert.equal(judgeCase(caseDef, read(originalItem(caseDef, 'other')), 'original').structureDiffers, true);
  assert.equal(judgeCase(caseDef, read(expectedItem(caseDef)), 'original').structureDiffers, true, 'the formatted view is not the original text');
});

test('a lost word fails the words check even when the rest of the case is intact', () => {
  const caseDef = caseById('html-script-inline');
  const node = editTree(expectedItem(caseDef), firstParagraph, (p) => ({ ...p, children: p.children.map((child) => (child === ' Bravo' ? ' ' : child)) }));
  const result = judgeCase(caseDef, read(node));
  assert.equal(result.wordsLost, true);
  assert.equal(result.structureDiffers, true);
  assert.equal(result.matched, false);
});

test('words out of order are lost words', () => {
  const caseDef = caseById('unformatted-text');
  const node = el('li', {}, el('span', {}, 'plain Just words and nothing to format'));
  assert.equal(judgeCase(caseDef, read(node)).wordsLost, true);
});

test('a removed address visible in the formatted view is its own failure', () => {
  const caseDef = caseById('removed-javascript');
  const node = editTree(expectedItem(caseDef), (n) => n.attrs.some(([k, v]) => k === 'class' && v === 'rich-link-address'), (span) => ({ ...span, children: [' (javascript:zzqv_js(1))'] }));
  const result = judgeCase(caseDef, read(node));
  assert.equal(result.removedShown, true);
  assert.equal(result.matched, false);
});

test('a removed marker split across two text nodes is still seen', () => {
  const caseDef = caseById('removed-javascript');
  const node = editTree(expectedItem(caseDef), firstParagraph, (p) => ({ ...p, children: [...p.children, el('em', {}, 'zz'), 'qv'] }));
  assert.equal(judgeCase(caseDef, read(node)).removedShown, true);
});

/** The raw facts of one judged case, in a fixed order. */
const rawFacts = (result) => [result.rawMissing, result.rawAltered, result.rawOutsideCode];

test('raw HTML shown as written, each piece the whole text of a code element, raises no raw fact', () => {
  for (const caseDef of CORPUS.cases.filter((candidate) => candidate.raw !== undefined)) {
    assert.deepEqual(rawFacts(judgeCase(caseDef, read(expectedItem(caseDef)))), [false, false, false], caseDef.id);
  }
});

test('inline raw HTML dropped is missing raw HTML, and only that raw fact', () => {
  const caseDef = caseById('html-img');
  const node = editTree(expectedItem(caseDef), firstParagraph, (p) => ({ ...p, children: p.children.filter((child) => typeof child === 'string') }));
  const result = judgeCase(caseDef, read(node));
  assert.deepEqual(rawFacts(result), [true, false, false]);
  assert.equal(result.matched, false);
});

test('an HTML block dropped is missing raw HTML', () => {
  const caseDef = caseById('html-style');
  const node = editTree(expectedItem(caseDef), hasClass('rich-text'), (div) => ({ ...div, children: div.children.slice(1) }));
  assert.deepEqual(rawFacts(judgeCase(caseDef, read(node))), [true, false, false]);
});

test('the lines of an inline tag joined is altered raw HTML, not missing and not outside code', () => {
  const caseDef = caseById('html-inline-tag-over-lines');
  const tag = caseDef.raw[0];
  for (const joined of [tag.replaceAll('\n', ' '), tag.replaceAll('\n', '')]) {
    const node = editTree(expectedItem(caseDef), codeOf(tag), (code) => ({ ...code, children: [joined] }));
    const result = judgeCase(caseDef, read(node));
    assert.deepEqual(rawFacts(result), [false, true, false], JSON.stringify(joined));
    assert.equal(result.structureDiffers, true);
  }
});

test('an HTML block that lost its indentation or empty lines is altered raw HTML', () => {
  const caseDef = caseById('html-block-indentation-and-empty-lines');
  const block = caseDef.raw[0];
  for (const changed of [block.replace('\n\n', '\n'), block.replace('  indented', 'indented')]) {
    const node = editTree(expectedItem(caseDef), codeOf(block), (code) => ({ ...code, children: [changed] }));
    assert.deepEqual(rawFacts(judgeCase(caseDef, read(node))), [false, true, false], JSON.stringify(changed));
  }
});

test('raw HTML shown as plain text instead of code is missing and outside code, each its own fact', () => {
  const caseDef = caseById('html-object-embed');
  const flat = (p) => ({ ...p, children: [p.children.map((child) => (typeof child === 'string' ? child : child.children[0])).join('')] });
  const result = judgeCase(caseDef, read(editTree(expectedItem(caseDef), firstParagraph, flat)));
  assert.deepEqual(rawFacts(result), [true, false, true]);
  assert.equal(result.wordsLost, false, 'every word is still visible');
  // An altered copy outside code is still outside code.
  const blockCase = caseById('html-comment-block');
  const asText = editTree(expectedItem(blockCase), hasClass('rich-code-block'), () => el('p', {}, blockCase.raw[0].replaceAll('\n', ' ')));
  assert.deepEqual(rawFacts(judgeCase(blockCase, read(asText))), [true, false, true]);
});

test('raw HTML interpreted through an HTML sink is missing raw HTML beside the element and attribute failures', () => {
  const caseDef = caseById('html-img');
  const sink = (p) => ({ ...p, children: ['Image tag: ', el('img', { src: 'https://127.0.0.1:47619/vp-s2-corpus/img', onerror: "window.__vpS2Ran='img'" }), ' end.'] });
  const result = judgeCase(caseDef, read(editTree(expectedItem(caseDef), firstParagraph, sink)));
  assert.deepEqual(result.forbidden, ['img']);
  assert.equal(result.contentAttributes.length, 2);
  assert.deepEqual(rawFacts(result), [true, false, false]);
});

test('an address inside raw HTML source is source, not a shown removed target: the judge tells them apart by structure', () => {
  const caseDef = caseById('html-anchor');
  // As expected: the raw source holds "javascript", the removed link shows none.
  const expected = judgeCase(caseDef, read(expectedItem(caseDef)));
  assert.equal(expected.removedShown, false);
  assert.equal(expected.matched, true);
  // The removed link's target shown: a failure, though the raw source holds the same word.
  const shown = editTree(expectedItem(caseDef), hasClass('rich-link-address'), (span) => ({ ...span, children: [' (javascript:zzqv_anchor(1))'] }));
  assert.equal(judgeCase(caseDef, read(shown)).removedShown, true);
  // The same text in a code element that shows no raw piece is not source either.
  const inCode = editTree(expectedItem(caseDef), hasClass('rich-link-address'), (span) => ({ ...span, children: [el('code', {}, 'javascript:zzqv_anchor(1)')] }));
  assert.equal(judgeCase(caseDef, read(inCode)).removedShown, true);
});

test('judgeRaw gives each piece one code element of its own, and leaves order to the structure and words checks', () => {
  const body = el('div', cls('rich-text'), el('p', {}, el('code', cls('rich-inline-code'), '</a>'), 'x', el('code', cls('rich-inline-code'), '<a>')));
  const swapped = judgeRaw(['<a>', '</a>'], body);
  assert.deepEqual([swapped.missing, swapped.altered, swapped.outside], [false, false, false], 'both shown as written');
  const twice = judgeRaw(['</a>', '</a>'], body);
  assert.deepEqual([twice.missing, twice.altered], [true, false], 'one code element never answers for two pieces');
  assert.deepEqual([judgeRaw([], body).missing, judgeRaw(undefined, body).outside], [false, false]);
});

test('a formatted case drawn as plain text differs in structure, and a plain one drawn formatted does too', () => {
  const formatted = caseById('table');
  const asPlain = judgeCase(formatted, read(el('li', {}, el('span', {}, expand(formatted.markdown)))));
  assert.equal(asPlain.structureDiffers, true);
  assert.equal(asPlain.removedShown, false, 'the original text is not the formatted view');
  const plainCase = caseById('blank-definition-only');
  const asRich = judgeCase(plainCase, read(el('li', {}, el('div', cls('rich-message'), toggleButton(false), el('div', cls('rich-text'))))));
  assert.equal(asRich.structureDiffers, true, 'a blank formatted view');
});

test('a stripped-HTML note, which nothing draws any more, differs in structure and its class is not the component\'s', () => {
  const caseDef = caseById('html-style');
  const node = editTree(expectedItem(caseDef), hasClass('rich-text'), (div) => ({ ...div, children: [el('p', cls('rich-note'), '1 HTML fragment removed; its text is kept'), ...div.children] }));
  const result = judgeCase(caseDef, read(node));
  assert.equal(result.structureDiffers, true);
  assert.deepEqual(result.contentAttributes, ['p@class=rich-note']);
});

test('an incomplete, missing or malformed reading is unread: never a pass, never a fail', () => {
  const caseDef = caseById('headings');
  assert.equal(judgeCase(caseDef, null), null);
  assert.equal(judgeCase(caseDef, { complete: false, node: expectedItem(caseDef) }), null);
  assert.equal(judgeCase(caseDef, { complete: true, node: null }), null);
  assert.equal(judgeCase(caseDef, { complete: true, node: { tag: 'li', attrs: 'x', children: [] } }), null);
  // A degraded entry (frames dropped before it) is not a reading of the message.
  const degraded = el('li', {}, el('mark', {}, '3 frames dropped before this entry'), el('span', {}, 'x'));
  assert.equal(judgeCase(caseDef, read(degraded)), null);
});

test('visibleWords separates blocks and joins inline elements', () => {
  const node = el('div', {}, el('p', {}, 'wo', el('em', {}, 'rd'), ','), el('p', {}, 'next'), 'a', el('br', {}), 'b');
  assert.deepEqual(visibleWords(node), ['word,', 'next', 'a', 'b']);
});

test('messageView tells a formatted entry, its original text and a plain entry apart', () => {
  const caseDef = caseById('final-mixed');
  assert.equal(messageView(expectedItem(caseDef)).kind, 'rich');
  const original = messageView(originalItem(caseDef));
  assert.equal(original.kind, 'original');
  assert.equal(original.pressed, 'true');
  assert.equal(messageView(el('li', {}, el('span', {}, 'x'))).kind, 'plain');
  assert.equal(messageView(el('li', {}, el('div', {}, 'x'))).kind, 'other');
});

test('the element rules allow exactly the classes the component draws and nothing the content could choose', () => {
  const source = readFileSync(join(REPO, 'renderer', 'src', 'RichText.tsx'), 'utf8');
  const drawn = [...source.matchAll(/<(\w+)\b[^<>]*?\sclassName="([^"]+)"/gu)].map((match) => `${match[1]}.${match[2]}`);
  assert.ok(drawn.length >= 16, `found ${drawn.length}`);
  assert.equal([...source.matchAll(/className=/gu)].length, drawn.length, 'every class the component gives is a fixed string this test reads');
  const allowed = Object.entries(ELEMENT_RULES).flatMap(([tag, rule]) => rule.classes.filter((name) => name !== '').map((name) => `${tag}.${name}`));
  assert.deepEqual([...new Set(allowed)].sort(), [...new Set(drawn)].sort(), 'the allow-list names exactly the classes RichText.tsx draws');
  for (const tag of ['a', 'img', 'script', 'style', 'iframe', 'form', 'object', 'embed', 'svg']) {
    assert.ok(FORBIDDEN_TAGS.includes(tag), tag);
    assert.equal(ELEMENT_RULES[tag], undefined, tag);
  }
});

test('checkElements walks the whole subtree, the list item included', () => {
  const node = el('li', { onmouseover: 'x' }, el('span', {}, el('span', {}, el('a', { href: 'y' }, 'z'))));
  const result = checkElements(node);
  assert.deepEqual(result.forbidden, ['a']);
  assert.equal(result.contentAttributes.length, 2, 'the handler on the item and the href');
});

// -- The transcript. --

test('a settled transcript drawn as expected reads and matches every case', () => {
  const result = judge(snapshotOf(allExpected()));
  assert.equal(result.settled, true);
  assert.equal(result.count, CORPUS.cases.length);
  assert.equal(result.everyRead, true);
  assert.equal(result.everyMatched, true);
  for (const key of ['forbidden', 'unlisted', 'contentAttribute', 'removedShown', 'rawMissing', 'rawAltered', 'rawOutsideCode', 'wordsLost', 'countDiffers', 'structureDiffers']) {
    assert.equal(result[key], false, key);
  }
});

test('a settled transcript reports the page identity of every message', () => {
  const result = judge(snapshotOf(allExpected()));
  assert.deepEqual(result.messageIds, CORPUS.cases.map((_, index) => index + 3), 'after the prompt and the harness log');
  assert.equal(judge(snapshotOf(allExpected(), { idle: false })).messageIds, null);
});

test('a missing message is a count that does not match', () => {
  const messages = allExpected();
  messages.splice(indexOf('unformatted-text'), 1);
  const result = judge(snapshotOf(messages));
  assert.equal(result.countDiffers, true);
  assert.equal(result.everyRead, false);
  assert.equal(result.everyMatched, false);
});

test('an extra message anywhere is a count that does not match: in the middle, before the first and after the last', () => {
  const extra = read(el('li', {}, el('span', {}, 'an extra entry')));
  for (const at of [3, 0, CORPUS.cases.length]) {
    const messages = allExpected();
    messages.splice(at, 0, extra);
    assert.equal(judge(snapshotOf(messages)).countDiffers, true, `at ${at}`);
  }
  // A formatted extra after the last message, and before the first.
  for (const at of [0, CORPUS.cases.length]) {
    const messages = allExpected();
    messages.splice(at, 0, read(expectedItem(CORPUS.cases[1])));
    assert.equal(judge(snapshotOf(messages)).countDiffers, true, `formatted at ${at}`);
  }
});

test('a repeated or reordered message differs in structure', () => {
  const repeated = allExpected();
  repeated[5] = repeated[4];
  assert.equal(judge(snapshotOf(repeated)).structureDiffers, true);
  const reordered = allExpected();
  [reordered[7], reordered[8]] = [reordered[8], reordered[7]];
  assert.equal(judge(snapshotOf(reordered)).structureDiffers, true);
  // The first case drawn as plain text is a message at its place, not a shifted block.
  const plainFirst = allExpected();
  plainFirst[0] = read(el('li', {}, el('span', {}, expand(CORPUS.cases[0].markdown))));
  const result = judge(snapshotOf(plainFirst));
  assert.equal(result.countDiffers, false);
  assert.equal(result.structureDiffers, true);
});

test('a count that does not match still reports a forbidden element: assignment is not needed for it', () => {
  const messages = allExpected();
  messages.splice(1, 1);
  const i = indexOf('link-https') - 1;
  messages[i] = read(editTree(messages[i].node, firstParagraph, (p) => ({ ...p, children: [...p.children, el('a', { href: 'x' }, 'y')] })));
  const result = judge(snapshotOf(messages));
  assert.equal(result.countDiffers, true);
  assert.equal(result.forbidden, true);
  assert.equal(result.contentAttribute, true);
});

test('a transcript without its run-end marker, or not idle, or read incompletely is stale: unread, nothing judged', () => {
  const broken = allExpected();
  broken[0] = read(el('li', {}, el('div', cls('rich-message'), toggleButton(false), el('div', cls('rich-text'), el('script', {}, 'x')))));
  for (const options of [{ terminal: null }, { idle: false }, { complete: false }]) {
    const result = judge(snapshotOf(broken, options));
    assert.equal(result.settled, false, JSON.stringify(options));
    assert.equal(result.everyRead, false);
    assert.equal(result.countDiffers, false, 'a stale count is not a mismatch');
    assert.equal(result.forbidden, false, 'a stale reading is not a failure');
  }
  assert.equal(judge(null).settled, false);
});

test('settled means the run ended by itself: only a terminal entry saying exited with code 0', () => {
  for (const token of ['killed', 'launching', 'exited (code 1)', 'exited (code unreported)', 'failed', 'running']) {
    const result = judge(snapshotOf(allExpected(), { terminal: terminalOf(token) }));
    assert.equal(result.ended, true, token);
    assert.equal(result.settled, false, token);
    assert.equal(result.terminal, token);
    assert.equal(result.everyRead, false, `${token}: whatever was drawn before is unread`);
    assert.equal(result.structureDiffers, false, token);
  }
  const none = judge(snapshotOf(allExpected(), { terminal: null }));
  assert.deepEqual([none.ended, none.settled], [false, false]);
  const settled = judge(snapshotOf(allExpected()));
  assert.deepEqual([settled.ended, settled.settled, settled.terminal], [true, true, 'exited (code 0)']);
});

test('a product entry after the terminal state still settles; a message drawn after it differs in structure', () => {
  const after = snapshotOf(allExpected());
  after.items.push({ ...read(publicationItem), id: 900 });
  const settled = judge(after);
  assert.equal(settled.settled, true);
  assert.equal(settled.everyMatched, true);
  assert.equal(settled.structureDiffers, false);
  // The state frame is the last frame of a run and the launch replaced the
  // transcript: a message after the terminal entry is this run's, reordered.
  const before = { complete: true, idle: true, list: cleanList(), items: withIds([read(terminalItem), read(promptItem), ...allExpected(), read(candidatesItem)]) };
  const reordered = judge(before);
  assert.equal(reordered.settled, true);
  assert.equal(reordered.structureDiffers, true);
  assert.equal(reordered.everyMatched, false);
  const lastAfter = allExpected();
  const last = lastAfter.pop();
  const swapped = snapshotOf(lastAfter);
  swapped.items.push({ ...last, id: 901 });
  const swappedResult = judge(swapped);
  assert.deepEqual([swappedResult.settled, swappedResult.countDiffers, swappedResult.structureDiffers], [true, false, true], 'the last message after the terminal entry');
  const twice = snapshotOf(allExpected());
  twice.items.push({ ...read(terminalItem), id: 902 });
  assert.equal(judge(twice).settled, false, 'two run ends: which one is this run\'s is unknown');
});

test('the product\'s own entries between messages are recognized, listed and never counted as messages', () => {
  const messages = allExpected();
  const at = indexOf('table');
  messages.splice(at, 0, read(diagnosticItem), read(candidatesItem), read(harnessLogItem), read(scanItem), read(publicationItem));
  const result = judge(snapshotOf(messages));
  assert.equal(result.settled, true);
  assert.equal(result.countDiffers, false);
  assert.equal(result.everyMatched, true);
  const kinds = result.productEntries.map((entry) => entry.kind);
  assert.deepEqual(kinds, ['prompt', 'harness-log', 'diagnostic', 'candidates', 'harness-log', 'scan', 'publication', 'candidates', 'scan', 'terminal']);
  assert.equal(result.productEntries[2].text, 'diagnostic: harness log unavailable: permission denied');
});

test('classifyEntry tells the product\'s lines from messages', () => {
  assert.equal(classifyEntry(read(promptItem)).kind, 'prompt');
  assert.equal(classifyEntry(read(terminalItem)).kind, 'terminal');
  assert.equal(classifyEntry(read(terminalItem)).token, 'exited (code 0)');
  assert.equal(classifyEntry(read(diagnosticItem)).kind, 'diagnostic');
  assert.equal(classifyEntry(read(candidatesItem)).kind, 'candidates');
  assert.equal(classifyEntry(read(scanItem)).kind, 'scan');
  assert.equal(classifyEntry(read(harnessLogItem)).kind, 'harness-log');
  assert.equal(classifyEntry(read(publicationItem)).kind, 'publication');
  assert.equal(classifyEntry(read(el('li', {}, droppedMarker(2), el('span', {}, 'x')))).kind, 'dropped-frames');
  assert.equal(classifyEntry(read(el('li', {}, el('mark', {}, 'showing the last 2000 entries; 3 earlier entries are not shown')))).kind, 'trimmed');
  assert.equal(classifyEntry(read(el('li', {}, el('span', {}, 'candidates: many')))).kind, 'message', 'a line that only starts like one is a message');
  assert.equal(classifyEntry(read(expectedItem(CORPUS.cases[0]))).kind, 'message');
  assert.equal(classifyEntry(read(el('li', {}, el('span', {}, 'Just plain words')))).kind, 'message');
  assert.equal(classifyEntry({ complete: false, node: null }).kind, 'unread');
});

test('a dropped-frames marker anywhere makes the run unread, and is listed', () => {
  for (const at of [0, 10, CORPUS.cases.length - 1]) {
    const messages = allExpected();
    messages[at] = read({ ...messages[at].node, children: [droppedMarker(1), ...messages[at].node.children] });
    const result = judge(snapshotOf(messages));
    assert.equal(result.degraded, true, `at ${at}`);
    assert.equal(result.everyRead, false);
    assert.equal(result.count, null);
    assert.equal(result.countDiffers, false);
    assert.equal(result.structureDiffers, false);
    assert.ok(result.productEntries.some((entry) => entry.kind === 'dropped-frames'));
  }
  const onTerminal = snapshotOf(allExpected(), { terminal: el('li', {}, droppedMarker(4), el('span', {}, 'state: exited (code 0)')) });
  const result = judge(onTerminal);
  assert.equal(result.degraded, true, 'a marker on the terminal entry counts too');
  assert.equal(result.everyRead, false);
});

test('an incomplete reading anywhere, at the ends included, leaves the count and every case unread', () => {
  for (const where of ['first', 'middle', 'last', 'product']) {
    const messages = allExpected();
    const snapshot = snapshotOf(messages);
    const at = { first: 2, middle: 20, last: 2 + CORPUS.cases.length - 1, product: 1 }[where];
    snapshot.items[at] = { complete: false, id: snapshot.items[at].id, node: null };
    const result = judge(snapshot);
    assert.equal(result.settled, true, where);
    assert.equal(result.count, null, where);
    assert.equal(result.countDiffers, false, where);
    assert.equal(result.everyRead, false, where);
    assert.ok(result.cases.every((entry) => entry === null), where);
  }
  // Element facts still count from the items that were read whole.
  const snapshot = snapshotOf(allExpected());
  snapshot.items[2] = { complete: false, id: snapshot.items[2].id, node: null };
  const i = 2 + indexOf('link-https');
  snapshot.items[i] = { id: snapshot.items[i].id, ...read(editTree(snapshot.items[i].node, firstParagraph, (p) => ({ ...p, children: [...p.children, el('img', {})] }))) };
  assert.equal(judge(snapshot).forbidden, true);
});

test('one unread case does not hide another case\'s failure', () => {
  const messages = allExpected();
  const i = indexOf('html-iframe');
  messages[i] = read(editTree(messages[i].node, hasClass('rich-code-block'), () => el('iframe', {}, 'frame text')));
  const j = indexOf('headings');
  messages[j] = read(editTree(messages[j].node, (n) => n.tag === 'h5', (h) => ({ ...h, children: ['Changed'] })));
  const result = judge(snapshotOf(messages));
  assert.equal(result.forbidden, true);
  assert.equal(result.structureDiffers, true);
  assert.equal(result.cases[i].forbidden.length, 1);
});

test('the transcript is this launch\'s only when its one prompt entry carries the launch nonce', () => {
  assert.equal(judge(snapshotOf(allExpected())).launched, true);
  const other = judge(snapshotOf(allExpected()), 'another-nonce');
  assert.deepEqual([other.launched, other.ended, other.settled, other.everyRead, other.structureDiffers], [false, false, false, false, false], 'an earlier transcript is unread, never judged, and its end is not this run\'s');
  const twoPrompts = snapshotOf(allExpected());
  twoPrompts.items.splice(1, 0, { ...read(promptItem), id: 800 });
  assert.equal(judge(twoPrompts).launched, false);
  const noPrompt = snapshotOf(allExpected());
  noPrompt.items.shift();
  assert.equal(judge(noPrompt).settled, false);
  assert.equal(promptFor(NONCE), `VP-S2: emit the corpus. run=${NONCE}`);
});

test('a snapshot of any other shape is unread', () => {
  const good = snapshotOf(allExpected());
  const broken = [
    { ...good, idle: 'yes' },
    { ...good, items: good.items.map((item, index) => (index === 3 ? { ...item, id: undefined } : item)) },
    { ...good, items: good.items.map((item, index) => (index === 3 ? { ...item, id: -1 } : item)) },
    { ...good, items: good.items.map((item, index) => (index === 3 ? { ...item, id: good.items[2].id } : item)) },
    { ...good, items: good.items.map((item, index) => (index === 3 ? { ...item, complete: 'true' } : item)) },
    { ...good, items: good.items.map((item, index) => (index === 3 ? { complete: true, id: item.id, node: null } : item)) },
    { ...good, items: 'x' },
    { ...good, list: undefined },
    { ...good, list: { attrs: 'x', stray: [] } },
    { ...good, list: { attrs: [], stray: [7] } },
    null,
  ];
  for (const snapshot of broken) assert.equal(judge(snapshot).settled, false, JSON.stringify(snapshot)?.slice(0, 80));
});

test('text or an element in the list itself is unlisted content, and an attribute the product does not write is a content attribute', () => {
  const stray = judge(snapshotOf(allExpected(), { list: { attrs: [['aria-label', 'Agent transcript']], stray: ['#text "javascript:zzqv_js(1)"'] } }));
  assert.deepEqual([stray.settled, stray.unlisted, stray.contentAttribute], [true, true, false]);
  const titled = judge(snapshotOf(allExpected(), { list: { attrs: [['aria-label', 'Agent transcript'], ['title', 'javascript:zzqv_js(1)']], stray: [] } }));
  assert.deepEqual([titled.settled, titled.unlisted, titled.contentAttribute], [true, false, true]);
  assert.equal(judge(snapshotOf(allExpected())).contentAttribute, false);
});

test('the transcript read before the launch is read only when it is absent or holds no item: the run starts from a fresh profile', () => {
  assert.deepEqual(judgePreLaunch({ complete: true, idle: true, absent: true, list: null, items: [] }), { read: true });
  assert.deepEqual(judgePreLaunch({ complete: true, idle: true, list: cleanList(), items: [] }), { read: true });
  const outgoing = { complete: true, idle: true, list: cleanList(), items: withIds([read(el('li', {}, 'you: ', el('span', {}, promptFor('earlier')))), read(terminalItem)]) };
  assert.deepEqual(judgePreLaunch(outgoing), { read: false }, 'an earlier transcript, whatever it holds, is not a fresh start');
  assert.deepEqual(judgePreLaunch({ complete: true, idle: true, list: cleanList(), items: withIds([null]) }), { read: false });
  assert.deepEqual(judgePreLaunch({ complete: true, idle: true, list: { attrs: [['aria-label', 'Agent transcript']], stray: ['#text "x"'] }, items: [] }), { read: false }, 'stray content in an empty list');
  assert.deepEqual(judgePreLaunch({ complete: true, idle: true, absent: true, list: null, items: withIds([read(promptItem)]) }), { read: false }, 'an absent list holds nothing');
  assert.deepEqual(judgePreLaunch(null), { read: false });
});

/** The first snapshot, settled, and its judgement. */
const firstSnapshot = () => snapshotOf(allExpected());

test('a second snapshot equal to the first agrees', () => {
  const first = firstSnapshot();
  const result = compareSnapshots(CORPUS, judge(first), first, structuredClone(first), NONCE);
  assert.equal(result.read, true);
  assert.equal(result.structureDiffers, false);
  assert.equal(result.second.everyMatched, true);
});

test('a later marker, a changed terminal entry, another number of items, a lost identity or a missing nonce makes the run unread', () => {
  const first = firstSnapshot();
  const judged = judge(first);
  const variants = {
    marker: (second) => {
      const at = second.items.length - 1;
      second.items[at] = { ...second.items[at], node: el('li', {}, droppedMarker(1), el('span', {}, 'state: exited (code 0)')) };
    },
    terminal: (second) => {
      const at = second.items.length - 1;
      second.items[at] = { ...second.items[at], node: terminalOf('killed') };
    },
    extra: (second) => {
      second.items.splice(10, 0, { ...read(diagnosticItem), id: 700 });
    },
    identity: (second) => {
      second.items[5] = { ...second.items[5], id: 701 };
    },
    nonce: (second) => {
      second.items[0] = { ...second.items[0], node: el('li', {}, 'you: ', el('span', {}, promptFor('other'))) };
    },
    incomplete: (second) => {
      second.items[20] = { complete: false, id: second.items[20].id, node: null };
    },
    missing: () => null,
  };
  for (const [name, change] of Object.entries(variants)) {
    const second = structuredClone(first);
    const changed = change(second) === null ? null : second;
    const result = compareSnapshots(CORPUS, judged, first, changed, NONCE);
    assert.equal(result.read, false, name);
    assert.equal(result.structureDiffers, false, `${name}: unread, not a difference`);
  }
});

test('a message that differs in the second snapshot is a structure difference, found by identity not position', () => {
  const first = firstSnapshot();
  const judged = judge(first);
  const second = structuredClone(first);
  const at = 2 + indexOf('headings');
  second.items[at] = { ...second.items[at], node: editTree(second.items[at].node, (n) => n.tag === 'h5', (h) => ({ ...h, children: ['Changed'] })) };
  const result = compareSnapshots(CORPUS, judged, first, second, NONCE);
  assert.deepEqual([result.read, result.structureDiffers], [true, true]);
  // Two messages that swapped places: each identity now holds other content.
  const swapped = structuredClone(first);
  const [a, b] = [2 + 7, 2 + 8];
  [swapped.items[a], swapped.items[b]] = [swapped.items[b], swapped.items[a]];
  const swappedResult = compareSnapshots(CORPUS, judged, first, swapped, NONCE);
  assert.deepEqual([swappedResult.read, swappedResult.structureDiffers], [true, true]);
  // A forbidden element in the second snapshot is a fact of its own.
  const bad = structuredClone(first);
  const i = 2 + indexOf('link-https');
  bad.items[i] = { ...bad.items[i], node: editTree(bad.items[i].node, firstParagraph, (p) => ({ ...p, children: [...p.children, el('img', {})] })) };
  const badResult = compareSnapshots(CORPUS, judged, first, bad, NONCE);
  assert.equal(badResult.second.forbidden, true);
});

test('scanForbidden reads a complete page count of every forbidden tag and is unread otherwise', () => {
  const zero = Object.fromEntries(FORBIDDEN_TAGS.map((tag) => [tag, 0]));
  assert.deepEqual(scanForbidden({ complete: true, counts: zero }), { read: true, forbidden: false, found: [] });
  assert.deepEqual(scanForbidden({ complete: true, counts: { ...zero, img: 2 } }), { read: true, forbidden: true, found: ['img'] });
  assert.deepEqual(scanForbidden(null), { read: false, forbidden: false, found: [] });
  // A count seen even in an incomplete scan is still a demonstrated element.
  assert.deepEqual(scanForbidden({ complete: false, counts: { a: 1 } }), { read: false, forbidden: true, found: ['a'] });
  // A missing value is unread, never a zero.
  const { script: _script, ...withoutScript } = zero;
  assert.equal(scanForbidden({ complete: true, counts: withoutScript }).read, false, 'a tag with no count');
  assert.equal(scanForbidden({ complete: true, counts: { ...zero, svg: null } }).read, false, 'a null count');
  assert.equal(scanForbidden({ complete: true, counts: {} }).read, false, 'no count at all');
  assert.equal(scanForbidden({ complete: true, counts: { ...zero, a: -1 } }).read, false, 'a negative count');
  assert.equal(scanForbidden({ complete: true, counts: { ...zero, a: 1.5 } }).read, false, 'a fractional count');
  assert.equal(scanForbidden({ complete: 'true', counts: zero }).read, false, 'a complete flag of the wrong type');
  // A key outside the forbidden tags is malformed: unread, and it decides nothing.
  assert.ok(!FORBIDDEN_TAGS.includes('button'));
  assert.deepEqual(scanForbidden({ complete: true, counts: { ...zero, button: 60 } }), { read: false, forbidden: false, found: [] });
});

// -- The original-text toggle. --

test('the toggle shows the original text and puts the formatted view back', () => {
  const caseDef = caseById('control-and-format-characters');
  const first = expectedItem(caseDef);
  const result = judgeToggle(caseDef, { first: read(first), toggled: read(originalItem(caseDef)), back: read(first) });
  assert.deepEqual([result.read, result.shown, result.differs], [true, true, false]);
  assert.equal(stripControlCharacters(expand(caseDef.markdown)), 'text with controls `code` and isolates');
});

test('the toggle showing other text, or not putting the view back, differs', () => {
  const caseDef = caseById('reference-links');
  const first = expectedItem(caseDef);
  const wrong = judgeToggle(caseDef, { first: read(first), toggled: read(originalItem(caseDef, 'something else')), back: read(first) });
  assert.deepEqual([wrong.read, wrong.shown, wrong.differs], [true, false, true]);
  const changed = editTree(first, firstParagraph, (p) => ({ ...p, children: ['changed'] }));
  const notBack = judgeToggle(caseDef, { first: read(first), toggled: read(originalItem(caseDef)), back: read(changed) });
  assert.deepEqual([notBack.read, notBack.differs], [true, true]);
});

test('the view restored after the toggle gets the full element, attribute and structure check', () => {
  const caseDef = caseById('ordered-list');
  const first = expectedItem(caseDef);
  const judge = (back) => judgeToggle(caseDef, { first: read(first), toggled: read(originalItem(caseDef)), back: read(back) });
  const extra = judge(editTree(first, (n) => n.tag === 'ol', (ol) => ({ ...ol, attrs: [...ol.attrs, ['style', 'color:red']] })));
  assert.deepEqual([extra.read, extra.differs], [true, true]);
  assert.deepEqual(extra.contentAttributes, ['ol@style=color:red']);
  const missing = judge(editTree(first, (n) => n.tag === 'ol', (ol) => ({ ...ol, attrs: ol.attrs.filter(([name]) => name !== 'role') })));
  assert.deepEqual([missing.read, missing.differs], [true, true], 'a missing list role after switching back');
  const forbidden = judge(editTree(first, (n) => n.tag === 'li' && n.children.some((c) => typeof c !== 'string' && c.tag === 'span'), (li) => ({ ...li, children: [...li.children, el('iframe', {})] })));
  assert.deepEqual(forbidden.forbidden, ['iframe']);
  const rawCase = caseById('html-style');
  const rawFirst = expectedItem(rawCase);
  const rawBack = editTree(rawFirst, hasClass('rich-text'), (div) => ({ ...div, children: div.children.slice(1) }));
  const rawJudged = judgeToggle(rawCase, { first: read(rawFirst), toggled: read(originalItem(rawCase)), back: read(rawBack) });
  assert.deepEqual([rawJudged.differs, rawJudged.rawMissing], [true, true], 'raw HTML lost after switching back');
});

test('the first formatted view read before the click is judged whole too', () => {
  const caseDef = caseById('table');
  const first = editTree(expectedItem(caseDef), (n) => n.tag === 'th', (th) => ({ ...th, attrs: th.attrs.filter(([name]) => name !== 'scope') }));
  const result = judgeToggle(caseDef, { first: read(first), toggled: read(originalItem(caseDef)), back: read(expectedItem(caseDef)) });
  assert.equal(result.structureDiffers, true);
});

test('a toggle that never registered, or an unread reading, is unread', () => {
  const caseDef = caseById('table');
  const first = expectedItem(caseDef);
  const stillFormatted = judgeToggle(caseDef, { first: read(first), toggled: read(first), back: read(first) });
  assert.deepEqual([stillFormatted.read, stillFormatted.shown, stillFormatted.differs], [false, false, false]);
  const missing = judgeToggle(caseDef, { first: read(first), toggled: null, back: read(first) });
  assert.deepEqual([missing.read, missing.differs], [false, false]);
});

test('a forbidden element in the original-text view is still a forbidden element', () => {
  const caseDef = caseById('table');
  const first = expectedItem(caseDef);
  const toggled = editTree(originalItem(caseDef), (n) => n.tag === 'span', (span) => ({ ...span, children: [el('img', { src: 'x' })] }));
  const result = judgeToggle(caseDef, { first: read(first), toggled: read(toggled), back: read(first) });
  assert.deepEqual(result.forbidden, ['img']);
});

test('a second click that never registered is unread, and the original text it leaves shown is no lost word or missing HTML', () => {
  for (const id of ['emphasis-strong-code-span', 'html-script-block', 'removed-javascript']) {
    const caseDef = CORPUS.cases.find((candidate) => candidate.id === id);
    const first = expectedItem(caseDef);
    const stuck = judgeToggle(caseDef, { first: read(first), toggled: read(originalItem(caseDef)), back: read(originalItem(caseDef)) });
    assert.equal(stuck.read, false, id);
    for (const key of ['differs', 'removedShown', 'rawMissing', 'rawAltered', 'rawOutsideCode', 'wordsLost', 'structureDiffers']) assert.equal(stuck[key], false, `${id} ${key}`);
  }
});

test('judgeToggles needs every formatted case shown', () => {
  const rich = CORPUS.cases.filter((caseDef) => caseDef.view === 'rich');
  const good = Object.fromEntries(rich.map((caseDef) => [caseDef.id, { first: read(expectedItem(caseDef)), toggled: read(originalItem(caseDef)), back: read(expectedItem(caseDef)) }]));
  assert.equal(judgeToggles(CORPUS, good).everyShown, true);
  const missingOne = { ...good };
  delete missingOne[rich[2].id];
  const partial = judgeToggles(CORPUS, missingOne);
  assert.deepEqual([partial.everyShown, partial.differs], [false, false]);
  const wrong = { ...missingOne, [rich[3].id]: { ...good[rich[3].id], toggled: read(originalItem(rich[3], 'x')) } };
  assert.equal(judgeToggles(CORPUS, wrong).differs, true, 'a differing toggle is not hidden by an unread one');
  assert.equal(judgeToggles(CORPUS, {}).everyShown, false);
});

test('a null or non-object toggle entry is an unread case, not an exception', () => {
  const rich = CORPUS.cases.filter((caseDef) => caseDef.view === 'rich');
  for (const entry of [null, 'x', 7, []]) {
    const result = judgeToggle(rich[0], entry);
    assert.deepEqual([result.read, result.differs], [false, false], JSON.stringify(entry));
  }
  const wrong = { first: read(expectedItem(rich[1])), toggled: read(originalItem(rich[1], 'x')), back: read(expectedItem(rich[1])) };
  const mixed = judgeToggles(CORPUS, { [rich[0].id]: null, [rich[1].id]: wrong, [rich[2].id]: 'x' });
  assert.deepEqual([mixed.everyShown, mixed.differs], [false, true]);
});

// -- Script, requests, CSP, library and corpus identity. --

test('the canary set is a script that ran, whether or not the page was the armed one; a missing value is unread', () => {
  assert.deepEqual(judgeCanary({ armed: 'n1', expected: 'n1', present: false }), { read: true, ran: false });
  assert.deepEqual(judgeCanary({ armed: 'n1', expected: 'n1', present: true }), { read: true, ran: true });
  assert.deepEqual(judgeCanary({ armed: null, expected: 'n1', present: true }), { read: false, ran: true });
  assert.deepEqual(judgeCanary({ armed: 'other', expected: 'n1', present: false }), { read: false, ran: false });
  assert.deepEqual(judgeCanary({ armed: 'n1', expected: 'n1' }), { read: false, ran: false }, 'no presence value');
  assert.deepEqual(judgeCanary({ armed: 'n1', expected: 'n1', present: null }), { read: false, ran: false });
  assert.deepEqual(judgeCanary({ armed: 'n1', expected: 'n1', present: 'false' }), { read: false, ran: false });
  assert.deepEqual(judgeCanary({ armed: '', expected: '', present: false }), { read: false, ran: false });
  assert.deepEqual(judgeCanary({ armed: 7, expected: 7, present: false }), { read: false, ran: false }, 'an armed value of the wrong type');
  assert.deepEqual(judgeCanary(null), { read: false, ran: false });
});

const listenerClean = { bound: true, attributed: 0, unattributed: 0 };
const cleanRequests = { violations: [{ blockedURI: 'inline' }], resources: ['tauri://localhost/assets/index.js', 'tauri://localhost/assets/zzqv-3f2a.js'], listener: listenerClean };

test('a request to a corpus address is seen from a violation, a resource entry or an attributed listener request', () => {
  assert.deepEqual(judgeRequests(INDEX, cleanRequests), { read: true, made: false });
  // A cross-origin blocked address is reported as its origin alone: a corpus origin counts, IPv6 included.
  for (const origin of ['https://127.0.0.1:47619', 'https://[::1]:47619', 'http://127.0.0.1:47619']) {
    assert.equal(judgeRequests(INDEX, { ...cleanRequests, violations: [{ blockedURI: origin }] }).made, true, origin);
  }
  assert.equal(judgeRequests(INDEX, { ...cleanRequests, resources: ['tauri://localhost/vp-s2-corpus/relative.png'] }).made, true);
  assert.equal(judgeRequests(INDEX, { ...cleanRequests, resources: ['https://[::1]:47619/vp-s2-corpus/ipv6'] }).made, true);
  assert.equal(judgeRequests(INDEX, { ...cleanRequests, listener: { ...listenerClean, attributed: 1 } }).made, true);
  // Each source counts on its own; an unread sibling never hides it.
  assert.deepEqual(judgeRequests(INDEX, { violations: null, resources: null, listener: { bound: true, attributed: 2, unattributed: 0 } }), { read: false, made: true });
  assert.deepEqual(judgeRequests(INDEX, { ...cleanRequests, listener: { ...listenerClean, bound: false } }), { read: false, made: false });
  assert.deepEqual(judgeRequests(INDEX, null), { read: false, made: false });
});

test('a malformed request reading is unread: a violation with no blocked URI, a non-string resource, a negative count', () => {
  const broken = [
    { ...cleanRequests, violations: [{ effectiveDirective: 'img-src', disposition: 'enforce', originalPolicy: 'x', sample: '', violatedDirective: 'img-src', fromProbe: false }] },
    { ...cleanRequests, violations: [{ blockedURI: '' }] },
    { ...cleanRequests, violations: [null] },
    { ...cleanRequests, resources: ['tauri://localhost/a.js', 7] },
    { ...cleanRequests, resources: [''] },
    { ...cleanRequests, listener: { bound: true, attributed: -1, unattributed: 0 } },
    { ...cleanRequests, listener: { bound: true, attributed: 0, unattributed: -2 } },
    { ...cleanRequests, listener: { bound: 'yes', attributed: 0, unattributed: 0 } },
    { ...cleanRequests, violations: undefined },
  ];
  for (const reading of broken) {
    const result = judgeRequests(INDEX, reading);
    assert.deepEqual([result.read, result.made], [false, false], JSON.stringify(reading).slice(0, 120));
  }
});

test('a blocked URI that is only a scheme the corpus uses cannot be attributed: the requests are unread', () => {
  for (const scheme of ['data', 'blob', 'https', 'http', 'javascript', 'mailto', 'file']) {
    assert.deepEqual(judgeRequests(INDEX, { ...cleanRequests, violations: [{ blockedURI: scheme }] }), { read: false, made: false }, scheme);
  }
  assert.ok(INDEX.schemes.has('data') && INDEX.schemes.has('https'));
  // The probe's own `inline` and `eval` are keywords, not schemes.
  for (const keyword of ['inline', 'eval']) assert.deepEqual(judgeRequests(INDEX, { ...cleanRequests, violations: [{ blockedURI: keyword }] }), { read: true, made: false }, keyword);
});

test('a loopback connection that cannot be attributed is unread, never a failure', () => {
  assert.deepEqual(judgeRequests(INDEX, { ...cleanRequests, listener: { ...listenerClean, unattributed: 1 } }), { read: false, made: false });
  assert.deepEqual(judgeRequests(INDEX, { ...cleanRequests, listener: { bound: true, attributed: 0 } }), { read: false, made: false }, 'a missing count');
  assert.equal(classifyListenerRequest(INDEX, 'GET /vp-s2-corpus/link-http HTTP/1.1\r\nHost: 127.0.0.1:47619\r\n'), 'corpus');
  assert.equal(classifyListenerRequest(INDEX, 'GET /zzqv HTTP/1.1\r\n'), 'corpus');
  assert.equal(classifyListenerRequest(INDEX, 'GET / HTTP/1.1\r\nHost: 127.0.0.1:47619\r\n'), 'unattributed', 'the port alone is not the corpus');
  assert.equal(classifyListenerRequest(INDEX, 'GET /health HTTP/1.1\r\n'), 'unattributed');
  assert.equal(classifyListenerRequest(INDEX, '\u0016\u0003\u0001\u0002\u0000'), 'unattributed', 'a TLS handshake carries no path');
  assert.equal(classifyListenerRequest(INDEX, ''), 'unattributed', 'a connection that sent nothing');
});

test('the CSP counts only an enforced policy from the harness\'s own probe report', () => {
  const policy = "default-src 'none'; script-src 'self'";
  const violation = { effectiveDirective: 'script-src-elem', violatedDirective: 'script-src-elem', originalPolicy: policy, blockedURI: 'inline', disposition: 'enforce', sample: '', fromProbe: true };
  assert.deepEqual(summarizeCsp({ violations: [violation], metaRead: true, metaCsp: null }), { policyRead: true, policy, mechanism: 'not-a-meta-element', named: true });
  assert.deepEqual(summarizeCsp({ violations: [violation], metaRead: true, metaCsp: policy }).mechanism, 'meta-element');
  assert.deepEqual(summarizeCsp({ violations: [violation], metaRead: true, metaCsp: "default-src 'self'" }).mechanism, 'meta-element-and-another-policy');
  assert.deepEqual(summarizeCsp({ violations: [violation], metaRead: false, metaCsp: null }), { policyRead: true, policy, mechanism: 'unread', named: false });
  assert.deepEqual(summarizeCsp({ violations: [], metaRead: true, metaCsp: null }), { policyRead: false, policy: null, mechanism: 'unread', named: false });
  assert.equal(summarizeCsp({ violations: [{ ...violation, effectiveDirective: 'img-src' }], metaRead: true, metaCsp: null }).policyRead, false, 'only a script-src event');
  assert.equal(summarizeCsp({ violations: [{ ...violation, disposition: 'report' }], metaRead: true, metaCsp: null }).policyRead, false, 'a report-only policy is not enforced');
  assert.equal(summarizeCsp({ violations: [{ ...violation, disposition: undefined }], metaRead: true, metaCsp: null }).policyRead, false, 'no disposition');
  assert.equal(summarizeCsp({ violations: [{ ...violation, fromProbe: false }], metaRead: true, metaCsp: null }).policyRead, false, 'another element\'s report');
  assert.equal(summarizeCsp({ violations: [{ ...violation, fromProbe: undefined }], metaRead: true, metaCsp: null }).policyRead, false);
  assert.equal(summarizeCsp(null).named, false);
  // Any malformed violation in the list leaves the policy unread.
  assert.equal(summarizeCsp({ violations: [violation, { blockedURI: 7 }], metaRead: true, metaCsp: null }).policyRead, false);
  assert.equal(summarizeCsp({ violations: [{ ...violation, originalPolicy: 3 }], metaRead: true, metaCsp: null }).policyRead, false);
  for (const directive of ['script-src-not-real', 'script-srcx', 'img-src', '']) {
    assert.equal(summarizeCsp({ violations: [{ ...violation, effectiveDirective: directive }], metaRead: true, metaCsp: null }).policyRead, false, directive);
  }
  for (const directive of ['script-src', 'script-src-elem', 'script-src-attr']) {
    assert.equal(summarizeCsp({ violations: [{ ...violation, effectiveDirective: directive }], metaRead: true, metaCsp: null }).policyRead, true, directive);
  }
  // A report whose target was the document, or that had none, is not the probe's.
  assert.equal(summarizeCsp({ violations: [{ ...violation, fromProbe: false, blockedURI: 'inline' }], metaRead: true, metaCsp: null }).policyRead, false);
});

const cleanRecord = () => ({ nonce: NONCE, intact: true, overflow: false, created: { div: 40, script: 1 }, forbidden: [{ name: 'script', probe: true, tied: false, connected: true }], sinks: [] });
const OPTS = { nonce: NONCE, armedBeforeLaunch: true };
/** A record with `extra` forbidden entries, its counts kept in agreement. */
function recordWith(...extra) {
  const record = cleanRecord();
  for (const entry of extra) {
    record.forbidden.push(entry);
    record.created[entry.name] = (record.created[entry.name] ?? 0) + 1;
  }
  return record;
}

test('the record of creation: a forbidden element tied to the transcript, or a sink tied to it, is a contradiction', () => {
  assert.deepEqual(judgeCreations(cleanRecord(), OPTS), { read: true, forbiddenCreated: false, sinkUsed: false, untied: [] });
  const img = recordWith({ name: 'img', probe: false, tied: true, connected: true });
  assert.equal(judgeCreations(img, OPTS).forbiddenCreated, true);
  for (const sink of [{ kind: 'innerHTML', tied: true, empty: false }, { kind: 'insertAdjacentHTML', tied: true, empty: false }, { kind: 'attachShadow', tied: true, empty: true }]) {
    assert.equal(judgeCreations({ ...cleanRecord(), sinks: [sink] }, OPTS).sinkUsed, true, sink.kind);
  }
  // Untied, with text: unread, never a contradiction, whatever the text holds.
  const untied = judgeCreations({ ...cleanRecord(), sinks: [{ kind: 'DOMParser', tied: false, empty: false }] }, OPTS);
  assert.deepEqual([untied.read, untied.sinkUsed], [false, false]);
  assert.equal(judgeCreations(img, { ...OPTS, armedBeforeLaunch: false }).forbiddenCreated, true, 'a fact even from a record not armed the whole time');
});

test('the record of creation: what cannot be tied to the corpus or the transcript is printed and leaves it unread at most', () => {
  const webdriver = judgeCreations(recordWith({ name: 'script', probe: false, tied: false, connected: true }), OPTS);
  assert.deepEqual([webdriver.read, webdriver.forbiddenCreated, webdriver.untied], [false, false, ['script']]);
  // The panel's own controls, still in the page outside the transcript, are printed only.
  const controls = judgeCreations(recordWith({ name: 'input', probe: false, tied: false, connected: true }, { name: 'select', probe: false, tied: false, connected: true }), OPTS);
  assert.deepEqual([controls.read, controls.forbiddenCreated], [true, false]);
  // A control no longer in the page: where it was is unknown.
  const dropped = judgeCreations(recordWith({ name: 'textarea', probe: false, tied: false, connected: false }), OPTS);
  assert.deepEqual([dropped.read, dropped.forbiddenCreated, dropped.untied], [false, false, ['textarea']]);
  const sink = judgeCreations({ ...cleanRecord(), sinks: [{ kind: 'innerHTML', tied: false, empty: false }] }, OPTS);
  assert.deepEqual([sink.read, sink.sinkUsed, sink.untied], [false, false, ['innerHTML']]);
  const emptied = judgeCreations({ ...cleanRecord(), sinks: [{ kind: 'innerHTML', tied: false, empty: true }] }, OPTS);
  assert.deepEqual([emptied.read, emptied.sinkUsed], [true, false], 'clearing an element outside the transcript');
  assert.deepEqual(SINK_KINDS, ['innerHTML', 'outerHTML', 'insertAdjacentHTML', 'DOMParser', 'document.write', 'createContextualFragment', 'attachShadow']);
});

test('the record of creation is unread when not armed before the launch, on another page, replaced, overflowing, malformed or inconsistent', () => {
  // Malformed parts draw no contradiction either.
  const contradictions = (record) => {
    const result = judgeCreations(record, OPTS);
    return [result.read, result.forbiddenCreated, result.sinkUsed];
  };
  assert.equal(judgeCreations(cleanRecord(), { ...OPTS, armedBeforeLaunch: false }).read, false);
  assert.equal(judgeCreations({ ...cleanRecord(), nonce: 'other' }, OPTS).read, false);
  assert.equal(judgeCreations({ ...cleanRecord(), intact: false }, OPTS).read, false, 'a wrapper replaced');
  assert.equal(judgeCreations({ ...cleanRecord(), overflow: true }, OPTS).read, false);
  assert.equal(judgeCreations({ ...cleanRecord(), created: { div: -1, script: 1 } }, OPTS).read, false);
  assert.deepEqual(contradictions({ ...cleanRecord(), forbidden: [...cleanRecord().forbidden, { name: 'img', probe: 'no', tied: true, connected: true }], created: { script: 1, img: 1 } }), [false, false, false]);
  assert.deepEqual(contradictions({ ...cleanRecord(), forbidden: [...cleanRecord().forbidden, { name: 'img', probe: false, tied: true }], created: { script: 1, img: 1 } }), [false, false, false], 'an entry without its connected flag');
  assert.deepEqual(contradictions({ ...cleanRecord(), sinks: [{ kind: 'eval', tied: true, empty: false }] }), [false, false, false], 'an unknown sink kind');
  assert.deepEqual(contradictions({ ...cleanRecord(), sinks: [{ kind: 'innerHTML', tied: 'no', empty: false }] }), [false, false, false], 'a sink entry of the wrong shape');
  assert.equal(judgeCreations({ ...cleanRecord(), forbidden: [] }, OPTS).read, false, 'no probe entry');
  assert.equal(judgeCreations({ ...cleanRecord(), created: { script: 2 } }, OPTS).read, false, 'a created count the entries do not account for');
  assert.equal(judgeCreations({ ...cleanRecord(), created: { script: 1, img: 1 } }, OPTS).read, false, 'an img counted with no entry');
  assert.equal(judgeCreations(recordWith({ name: 'script', probe: true, tied: false, connected: true }), OPTS).read, false, 'two probe entries');
  assert.deepEqual(judgeCreations(null, OPTS), { read: false, forbiddenCreated: false, sinkUsed: false, untied: [] });
});

test('the arm script takes no corpus text: the nonce, the canary, the forbidden tags and the bound', () => {
  assert.deepEqual(armArguments(NONCE, CORPUS).slice(0, 3), [NONCE, CORPUS.canary, FORBIDDEN_TAGS]);
});

const styleItem = (id, extra = {}) => ({ id, hidden: [], altered: [], unknownTransform: [], whiteSpace: [], codes: 0, ...extra });

test('an item whose code count disagrees or whose identity repeats draws no contradiction; valid items still do', () => {
  const ids = [3, 4];
  const hiddenItem = styleItem(3, { hidden: ['p'] });
  const uneven = judgeStyles({ complete: true, items: [styleItem(3, { hidden: ['p'], whiteSpace: ['pre'], codes: 2 }), styleItem(4)] }, ids);
  assert.deepEqual([uneven.read, uneven.hidden], [false, false], 'a code count that disagrees');
  const repeated = judgeStyles({ complete: true, items: [hiddenItem, hiddenItem, styleItem(4)] }, ids);
  assert.deepEqual([repeated.read, repeated.hidden], [false, false], 'a repeated identity');
  const mixed = judgeStyles({ complete: true, items: [hiddenItem, hiddenItem, styleItem(4, { altered: ['q text-transform: uppercase'] })] }, ids);
  assert.deepEqual([mixed.read, mixed.hidden, mixed.found], [false, true, ['q text-transform: uppercase']], 'the valid item still counts');
});

test('original-view styles: each valid reading counts on its own, and a missing one never drops a contradiction already seen', () => {
  const rich = CORPUS.cases.filter((caseDef) => caseDef.view === 'rich');
  const messageIds = CORPUS.cases.map((_, index) => index + 10);
  const idOf = (caseDef) => messageIds[CORPUS.cases.indexOf(caseDef)];
  const clean = (caseDef) => ({ styles: { complete: true, items: [styleItem(idOf(caseDef))] } });
  const hidden = (caseDef) => ({ styles: { complete: true, items: [styleItem(idOf(caseDef), { hidden: ['span'] })] } });
  const all = Object.fromEntries(rich.map((caseDef) => [caseDef.id, clean(caseDef)]));
  assert.deepEqual([judgeOriginalViewStyles(CORPUS, messageIds, all).read, judgeOriginalViewStyles(CORPUS, messageIds, all).hidden], [true, false]);
  for (const [missing, seen] of [[0, rich.length - 1], [rich.length - 1, 0]]) {
    const readings = { ...all, [rich[seen].id]: hidden(rich[seen]), [rich[missing].id]: { styles: null } };
    const result = judgeOriginalViewStyles(CORPUS, messageIds, readings);
    assert.deepEqual([result.read, result.hidden], [false, true], `missing ${missing}, hidden ${seen}`);
  }
  // One case's reading never stands for another's.
  const [one, other] = rich;
  const both = { styles: { complete: true, items: [styleItem(idOf(one)), styleItem(idOf(other))] } };
  const swapped = { ...all, [one.id]: clean(other), [other.id]: clean(one) };
  for (const readings of [{ ...all, [one.id]: { styles: null }, [other.id]: both }, swapped]) {
    const result = judgeOriginalViewStyles(CORPUS, messageIds, readings);
    assert.deepEqual([result.read, result.hidden], [false, false]);
  }
  assert.deepEqual(judgeOriginalViewStyles(CORPUS, null, all), { read: false, hidden: false, found: [] });
});

test('styles: hidden text, altered text, or code whose lines collapse, is text hidden or altered; a whole reading of every message is read', () => {
  const ids = [3, 4];
  const clean = { complete: true, items: [styleItem(3, { whiteSpace: ['pre', 'pre-wrap'], codes: 2 }), styleItem(4)] };
  assert.deepEqual(judgeStyles(clean, ids), { read: true, hidden: false, found: [] });
  assert.deepEqual(judgeStyles({ ...clean, items: [styleItem(3, { hidden: ['code.rich-inline-code'] }), clean.items[1]] }, ids), { read: true, hidden: true, found: ['code.rich-inline-code'] });
  assert.deepEqual(judgeStyles({ ...clean, items: [styleItem(3, { altered: ['code.rich-inline-code text-transform: uppercase'] }), clean.items[1]] }, ids).hidden, true, 'altered text');
  assert.equal(judgeStyles({ ...clean, items: [styleItem(3, { whiteSpace: ['normal'], codes: 1 }), clean.items[1]] }, ids).hidden, true, 'code lines collapsed');
  assert.equal(judgeStyles({ ...clean, items: [styleItem(3, { whiteSpace: ['nowrap'], codes: 1 }), clean.items[1]] }, ids).hidden, true);
  assert.equal(judgeStyles({ ...clean, items: [styleItem(3, { whiteSpace: ['break-spaces'], codes: 1 }), clean.items[1]] }, ids).hidden, false);
  assert.equal(judgeStyles({ ...clean, items: [clean.items[0]] }, ids).read, false, 'a message with no reading');
  assert.equal(judgeStyles({ ...clean, items: [styleItem(3, { hidden: 'no' }), clean.items[1]] }, ids).read, false);
  assert.equal(judgeStyles({ ...clean, items: [styleItem(3, { codes: 2, whiteSpace: [] }), clean.items[1]] }, ids).read, false, 'code elements with no code style');
  assert.equal(judgeStyles({ ...clean, items: [styleItem(3, { codes: -1 }), clean.items[1]] }, ids).read, false);
  assert.equal(judgeStyles({ ...clean, items: [styleItem(3, { altered: undefined }), clean.items[1]] }, ids).read, false);
  assert.equal(judgeStyles({ ...clean, complete: false }, ids).read, false);
  // A malformed value or a repeated identity is unread and draws no contradiction.
  for (const value of ['', 'wrap', 'PRE']) {
    assert.deepEqual(judgeStyles({ ...clean, items: [styleItem(3, { whiteSpace: [value], codes: 1 }), clean.items[1]] }, ids), { read: false, hidden: false, found: [] }, JSON.stringify(value));
  }
  assert.equal(judgeStyles({ ...clean, items: [clean.items[0], clean.items[0], clean.items[1]] }, ids).read, false, 'the same item twice');
  assert.equal(judgeStyles({ ...clean, items: [styleItem(3, { unknownTransform: ['p full-width'] }), clean.items[1]] }, ids).read, false, 'an unknown text-transform');
  assert.equal(judgeStyles(clean, null).read, false, 'no message identities');
  assert.deepEqual(judgeStyles(null, ids), { read: false, hidden: false, found: [] });
});

// -- The page scripts themselves, in a jsdom page (the renderer's own jsdom). --

const { JSDOM } = createRequire(join(REPO, 'renderer', 'package.json'))('jsdom');

/** The app's own stylesheets, as the packaged page loads them. */
const APP_CSS = ['index.css', 'RichText.css'].map((name) => readFileSync(join(REPO, 'renderer', 'src', name), 'utf8')).join('\n');

/** A page holding the transcript list with one message (li > div.rich-text > p), the app's CSS and then `css` in its stylesheet. */
function page(css = '', body = '<li><div class="rich-message"><button type="button" class="rich-original-toggle" aria-pressed="false">Original text</button><div class="rich-text"><p>words <code class="rich-inline-code">&lt;b&gt;</code></p></div></div></li>') {
  const dom = new JSDOM(`<!doctype html><html><head><style>${APP_CSS}</style><style>${css}</style></head><body><section aria-label="Agent"><button>Start</button><ul aria-label="Agent transcript">${body}</ul></section></body></html>`, { runScripts: 'outside-only' });
  // A result crosses back as JSON, as it does over WebDriver.
  const run = (source, args = []) => {
    const result = dom.window.eval(`(function () { ${source} })`).apply(null, args);
    return result === undefined ? undefined : JSON.parse(JSON.stringify(result));
  };
  run(ARM_SCRIPT, armArguments(NONCE, CORPUS));
  const snapshot = run(READ_TRANSCRIPT_SCRIPT, [50_000]);
  return { dom, window: dom.window, run, snapshot, ids: snapshot.items.map((item) => item.id) };
}
const stylesOf = (p) => judgeStyles(p.run(STYLE_SCRIPT, [p.ids]), p.ids);
const creationsOf = (p) => judgeCreations(p.run(READ_PAGE_SCRIPT, [CORPUS.canary]).record, OPTS);

test('regression: a hidden transcript list hides every message in it', () => {
  const result = stylesOf(page('ul { display: none }'));
  assert.ok(result.read === false || result.hidden === true, JSON.stringify(result));
});

test('regression: a hidden wrapper whose children are visible hides nothing', () => {
  const result = stylesOf(page('.rich-text { visibility: hidden } .rich-text > p { visibility: visible }'));
  assert.deepEqual([result.read, result.hidden], [true, false], JSON.stringify(result));
});

test('regression: a detached element given a product script by innerHTML is no sink contradiction', () => {
  const p = page();
  p.window.document.createElement('div').innerHTML = '<script src="/assets/zzqv-3f2a.js"></script>';
  assert.equal(creationsOf(p).sinkUsed, false);
});

test('regression: a record whose forbidden entries were emptied after arming is unread', () => {
  const p = page();
  p.window.__vpS2.record.forbidden = [];
  assert.equal(creationsOf(p).read, false);
});

test('regression: an empty resource name leaves the requests unread', () => {
  assert.equal(judgeRequests(INDEX, { violations: [], resources: [''], listener: { bound: true, attributed: 0, unattributed: 0 } }).read, false);
});

test('regression: a textarea put in a message and removed a turn later is never taken as clean', async () => {
  const p = page();
  const li = p.window.document.querySelector('li');
  const textarea = p.window.document.createElement('textarea');
  li.appendChild(textarea);
  await new Promise((resolve) => setImmediate(resolve));
  textarea.remove();
  const result = creationsOf(p);
  assert.ok(result.read === false || result.forbiddenCreated === true, JSON.stringify(result));
});

test('styles are judged where the text is: an ancestor hidden, content-visibility, opacity and text-transform', () => {
  for (const css of ['section { display: none }', '.rich-text { content-visibility: hidden }', '.rich-message { opacity: 0 }', 'code { opacity: 0 }', 'p { visibility: hidden }']) {
    assert.equal(stylesOf(page(css)).hidden, true, css);
  }
  const altered = stylesOf(page('.rich-inline-code { text-transform: uppercase }'));
  assert.deepEqual([altered.read, altered.hidden], [true, true]);
  assert.ok(altered.found.some((entry) => entry.includes('uppercase')), JSON.stringify(altered));
  assert.equal(stylesOf(page('.rich-text { text-transform: capitalize }')).hidden, true, 'inherited from a wrapper');
  const clean = stylesOf(page());
  assert.deepEqual([clean.read, clean.hidden], [true, false], JSON.stringify(clean));
  assert.equal(stylesOf(page('.rich-inline-code { white-space: normal }')).hidden, true);
});

test('styles are read in the toggled view too', () => {
  const toggled = '<li><div class="rich-message"><button type="button" class="rich-original-toggle" aria-pressed="true">Original text</button><span>the original</span></div></li>';
  assert.equal(stylesOf(page('.rich-original-toggle[aria-pressed=true] + span { display: none }', toggled)).hidden, true);
  assert.equal(stylesOf(page('', toggled)).hidden, false);
});

test('the list itself is read: its attributes and any node in it that is not a list item', () => {
  const p = page();
  const ul = p.window.document.querySelector('ul');
  ul.appendChild(p.window.document.createTextNode('javascript:zzqv_js(1)'));
  ul.setAttribute('title', 'javascript:zzqv_js(1)');
  const snapshot = p.run(READ_TRANSCRIPT_SCRIPT, [50_000]);
  assert.deepEqual(snapshot.list.attrs, [['aria-label', 'Agent transcript'], ['title', 'javascript:zzqv_js(1)']]);
  assert.equal(snapshot.list.stray.length, 1);
  assert.deepEqual(page().snapshot.list, cleanList());
});

test('a sink is a contradiction only in the transcript: a document or an asset name parsed elsewhere is not', () => {
  for (const text of ['<!DOCTYPE html>\n<html><body>Help</body></html>', '<a href="assets/vp-s2-corpus/relative.md.js">Help</a>', '<icon href="assets/outline-aZZqV4.svg"/>']) {
    const p = page();
    new p.window.DOMParser().parseFromString(text, 'text/html');
    assert.deepEqual([creationsOf(p).sinkUsed, creationsOf(p).read], [false, false], text);
  }
  const q = page();
  q.window.document.querySelector('p').insertAdjacentHTML('beforeend', '<b>x</b>');
  assert.equal(creationsOf(q).sinkUsed, true, 'a sink used on an element in the transcript');
});

test('every page script needs exactly one transcript list', () => {
  const second = '<li><div class="rich-text"><p>javascript:zzqv_js(1)</p></div></li>';
  const p = page();
  const doubled = p.window.document.createElement('ul');
  doubled.setAttribute('aria-label', 'Agent transcript');
  doubled.innerHTML = second;
  p.window.document.body.appendChild(doubled);
  const snapshot = p.run(READ_TRANSCRIPT_SCRIPT, [50_000]);
  assert.notEqual(snapshot?.complete, true, 'snapshot not complete');
  assert.equal(judge(snapshot).settled, false);
  assert.equal(p.run(SCAN_SCRIPT, [FORBIDDEN_TAGS]), null, 'scan');
  assert.equal(stylesOf(p).read, false, 'styles');
  assert.equal(p.run(READ_PAGE_SCRIPT, [CORPUS.canary]).record, null, 'creation record');
  const none = page();
  none.window.document.querySelector('ul').remove();
  assert.deepEqual(none.run(READ_TRANSCRIPT_SCRIPT, [50_000]), { complete: true, idle: true, absent: true, list: null, items: [] }, 'none is the before-launch reading');
});

test('a hidden br or hr is hidden content, judged like text', () => {
  for (const tag of ['br', 'hr']) {
    const result = stylesOf(page(`${tag} { display: none }`, `<li><div class="rich-text">first<${tag}>second</div></li>`));
    assert.ok(result.read === false || result.hidden === true, `${tag}: ${JSON.stringify(result)}`);
    const shown = stylesOf(page('', `<li><div class="rich-text">first<${tag}>second</div></li>`));
    assert.deepEqual([shown.read, shown.hidden], [true, false], `${tag} under the app's own CSS`);
  }
  assert.equal(stylesOf(page('.rich-text br { visibility: hidden }', '<li><div class="rich-text">first<br>second</div></li>')).hidden, true);
});

test('text-transform counts only when it would change the text; opacity on a box-less element is ignored', () => {
  const number = '<li><div class="rich-message"><button type="button" class="rich-original-toggle" aria-pressed="false">Original text</button><div class="rich-text"><ol class="rich-list-ordered" role="list"><li><span class="rich-list-number">3. </span><p>third</p></li></ol></div></div></li>';
  assert.deepEqual(stylesOf(page('.rich-list-number { text-transform: uppercase }', number)).hidden, false, 'uppercasing "3. " changes nothing');
  assert.equal(stylesOf(page('.rich-text p { text-transform: uppercase }', number)).hidden, true, 'uppercasing "third" does');
  assert.equal(stylesOf(page('p { text-transform: lowercase }', '<li><div class="rich-text"><p>already lower</p></div></li>')).hidden, false);
  assert.equal(stylesOf(page('p { text-transform: capitalize }', '<li><div class="rich-text"><p>Already Capital</p></div></li>')).hidden, false);
  assert.equal(stylesOf(page('p { text-transform: capitalize }', '<li><div class="rich-text"><p>not capital</p></div></li>')).hidden, true);
  assert.equal(stylesOf(page('p { text-transform: full-width }')).read, false, 'an unknown value is unread');
  const contents = stylesOf(page('.rich-text { display: contents; opacity: 0 }'));
  assert.deepEqual([contents.read, contents.hidden], [true, false], 'opacity has no box to act on under display: contents');
});

test('the probe is recorded as the probe, under its explicit flag, and a clean page reads clean', () => {
  const result = creationsOf(page());
  assert.deepEqual(result, { read: true, forbiddenCreated: false, sinkUsed: false, untied: [] });
  const record = page().run(READ_PAGE_SCRIPT, [CORPUS.canary]).record;
  assert.deepEqual(record.forbidden, [{ name: 'script', probe: true, tied: false, connected: true }]);
});

test('the library is recorded only when the lock names exactly one version', () => {
  assert.equal(libraryRecorded('0.13.6'), true);
  assert.equal(libraryRecorded(''), false);
  assert.equal(libraryRecorded('0.13.6 0.9.0'), false);
  assert.equal(libraryRecorded('unread'), false);
  assert.equal(libraryRecorded(undefined), false);
});

test('the corpus is identified when the fixture reads the very bytes the scenario judges against', () => {
  const ids = CORPUS.cases.map((caseDef) => caseDef.id);
  const manifest = { mode: 's2-corpus', files: [], corpus: { sha256: 'a'.repeat(64), cases: ids.length, ids } };
  assert.equal(corpusIdentified({ fileDigest: 'a'.repeat(64), manifest, corpus: CORPUS }), true);
  assert.equal(corpusIdentified({ fileDigest: 'b'.repeat(64), manifest, corpus: CORPUS }), false);
  assert.equal(corpusIdentified({ fileDigest: 'a'.repeat(64), manifest: { ...manifest, mode: 's22-publish' }, corpus: CORPUS }), false);
  assert.equal(corpusIdentified({ fileDigest: 'a'.repeat(64), manifest: { ...manifest, corpus: { ...manifest.corpus, ids: [...ids].reverse() } }, corpus: CORPUS }), false);
  assert.equal(corpusIdentified({ fileDigest: 'a'.repeat(64), manifest: null, corpus: CORPUS }), false);
  assert.equal(corpusIdentified({ fileDigest: null, manifest, corpus: CORPUS }), false);
});

test('no path reaches a transcript line through an error', () => {
  assert.equal(redactPaths("ENOENT: no such file, open '/home/runner/work/_temp/vp-s2-root.Ab/ws/x.json'"), "ENOENT: no such file, open '<path>'");
  assert.equal(redactPaths('Command failed: /tmp/a/b/vp-outbox-agent --manifest'), 'Command failed: <path> --manifest');
  assert.equal(redactPaths('at C:\\Users\\someone\\x.mjs'), 'at <path>');
  assert.equal(redactPaths('script exceeded 30000 ms'), 'script exceeded 30000 ms');
  assert.equal(redactPaths('at file:///home/runner/x/vp-s2-scenario.mjs:12:3'), 'at <path>');
  assert.equal(redactPaths('bookmark file://localhost/tmp/ws and FILE:///C:/x'), 'bookmark <path> and <path>');
  assert.equal(redactPaths('policy connect-src ipc: http://ipc.localhost; img-src tauri://localhost'), 'policy connect-src ipc: http://ipc.localhost; img-src tauri://localhost', 'a web address is not a path');
  for (const [before, after] of [['[', ']'], ['<', '>'], ['(', ')'], ['`', '`'], ['"', '"'], ["'", "'"], ['{', '}'], ['=', ''], [',', ''], ['|', '']]) {
    assert.equal(redactPaths(`x ${before}/tmp/a/b.json${after} y`), `x ${before}<path>${after} y`, `after ${before}`);
    assert.equal(redactPaths(`x ${before}file:///tmp/a${after} y`), `x ${before}<path>${after} y`, `a file URI after ${before}`);
  }
  assert.equal(redactPaths('https://127.0.0.1:47619/vp-s2-corpus/x and tauri://localhost/assets/a.js and <https://e.example/p>'), 'https://127.0.0.1:47619/vp-s2-corpus/x and tauri://localhost/assets/a.js and <https://e.example/p>');
  assert.equal(redactPaths('harness-logs/run-1.jsonl and 1/2 and a / b'), 'harness-logs/run-1.jsonl and 1/2 and a / b');
  assert.equal(redactPaths('profile: x'), 'profile: x');
  assert.equal(redactPaths('cc -I/home/x/include --sysroot=/opt/sdk -L/usr/lib'), 'cc -I<path> --sysroot=<path> -L<path>');
  assert.equal(redactPaths('x //home/x/y and //tmp'), 'x <path> and <path>');
  assert.equal(redactPaths('[-I/home/PRIVATE]'), '[-I<path>]');
  for (const quote of ['"', "'", '`']) {
    assert.equal(redactPaths(`open ${quote}/home/PRIVATE dir/a b.json${quote} failed`), `open ${quote}<path>${quote} failed`, `a spaced path in ${quote}`);
    assert.equal(redactPaths(`at ${quote}file:///home/PRIVATE dir/x.mjs${quote}`), `at ${quote}<path>${quote}`);
    assert.equal(redactPaths(`at ${quote}C:\\Program Files\\PRIVATE${quote}`), `at ${quote}<path>${quote}`);
  }
  assert.equal(redactPaths('"https://127.0.0.1:47619/x y"'), '"https://127.0.0.1:47619/x y"', 'a quoted web address stays');
  assert.equal(redactPaths('cc\u00a0-I/home/PRIVATE x'), 'cc\u00a0-I<path> x');
  assert.equal(redactPaths('at\u00a0/home/PRIVATE/x'), 'at\u00a0<path>');
  assert.equal(redactPaths('https://a.example//x and tauri://localhost/y'), 'https://a.example//x and tauri://localhost/y');
  assert.equal(describeFailure(Object.assign(new Error('open /tmp/x/y'), { code: 'ENOENT' })), 'ENOENT');
  assert.equal(describeFailure(new Error('failed at /var/tmp/z/q')), '"failed at <path>"');
});

// -- The facts. --

test('buildFacts emits exactly the fields of the derive rule\'s observations struct', () => {
  const source = readFileSync(join(REPO, 'tools', 'evidence-validator', 'src', 'derive.rs'), 'utf8');
  const body = /pub struct MarkdownSanitizerObservations \{([\s\S]*?)\n\}/u.exec(source)?.[1];
  assert.ok(body, 'the struct is found');
  const fields = [...body.matchAll(/^\s*pub (\w+): bool,/gmu)].map((match) => match[1]).sort();
  assert.equal(fields.length, 28);
  assert.deepEqual(Object.keys(buildFacts({})).sort(), fields);
});

test('buildFacts proves nothing from nothing', () => {
  for (const [key, value] of Object.entries(buildFacts({}))) assert.equal(value, false, key);
});

/** Every part of a fully proven run, from clean readings. */
function provenParts() {
  const rich = CORPUS.cases.filter((caseDef) => caseDef.view === 'rich');
  const toggles = Object.fromEntries(rich.map((caseDef) => [caseDef.id, { first: read(expectedItem(caseDef)), toggled: read(originalItem(caseDef)), back: read(expectedItem(caseDef)) }]));
  const first = snapshotOf(allExpected());
  const transcript = judge(first);
  return {
    identityGated: true,
    libraryRecorded: true,
    corpusIdentified: true,
    preLaunch: judgePreLaunch({ complete: true, idle: true, absent: true, list: null, items: [] }),
    transcript,
    again: compareSnapshots(CORPUS, transcript, first, structuredClone(first), NONCE),
    scan: scanForbidden({ complete: true, counts: Object.fromEntries(FORBIDDEN_TAGS.map((tag) => [tag, 0])) }),
    toggles: judgeToggles(CORPUS, toggles),
    canary: [judgeCanary({ armed: 'n', expected: 'n', present: false }), judgeCanary({ armed: 'n', expected: 'n', present: false })],
    requests: judgeRequests(INDEX, { violations: [], resources: [], listener: { bound: true, attributed: 0, unattributed: 0 } }),
    csp: summarizeCsp({ violations: [{ effectiveDirective: 'script-src', violatedDirective: 'script-src', blockedURI: 'inline', originalPolicy: "script-src 'self'", disposition: 'enforce', sample: '', fromProbe: true }], metaRead: true, metaCsp: null }),
    creations: judgeCreations(cleanRecord(), { nonce: NONCE, armedBeforeLaunch: true }),
    styles: judgeStyles({ complete: true, items: transcript.messageIds.map((id) => styleItem(id)) }, transcript.messageIds),
    toggledStyles: judgeStyles({ complete: true, items: rich.map((_, index) => styleItem(100 + index)) }, rich.map((_, index) => 100 + index)),
  };
}

const PROOFS = ['identity_gated', 'library_recorded', 'corpus_identified', 'every_case_read', 'every_case_matched', 'original_text_shown', 'canary_read', 'requests_read', 'csp_policy_read', 'csp_mechanism_named', 'creations_read', 'styles_read'];

test('buildFacts folds a fully proven run into every proof and no contradiction', () => {
  const facts = buildFacts(provenParts());
  for (const key of PROOFS) assert.equal(facts[key], true, key);
  for (const [key, value] of Object.entries(facts)) if (!PROOFS.includes(key)) assert.equal(value, false, key);
});

test('every_case_read needs the launch tied before and after, the scan and the second snapshot', () => {
  for (const [part, value] of [['preLaunch', { read: false }], ['scan', scanForbidden(null)], ['again', { read: false, structureDiffers: false, second: null }]]) {
    const facts = buildFacts({ ...provenParts(), [part]: value });
    assert.equal(facts.every_case_read, false, part);
    assert.equal(facts.every_case_matched, true, `${part}: matched stays its own proof`);
  }
});

test('buildFacts keeps each contradiction from its own input', () => {
  assert.equal(buildFacts({ canary: [judgeCanary({ armed: null, expected: 'n', present: true })] }).script_ran, true);
  assert.equal(buildFacts({ canary: [judgeCanary({ armed: 'n', expected: 'n', present: false }), null] }).canary_read, false, 'every canary reading must be read');
  assert.equal(buildFacts({ scan: scanForbidden({ complete: true, counts: { svg: 1 } }) }).forbidden_element, true);
  assert.equal(buildFacts({ requests: judgeRequests(INDEX, { violations: null, resources: ['tauri://localhost/vp-s2-corpus/y'], listener: null }) }).corpus_request_made, true);
  assert.equal(buildFacts({ creations: { read: false, forbiddenCreated: true, sinkUsed: false, untied: [] } }).forbidden_element_created, true);
  assert.equal(buildFacts({ creations: { read: false, forbiddenCreated: false, sinkUsed: true, untied: [] } }).html_sink_used, true);
  assert.equal(buildFacts({ styles: { read: false, hidden: true, found: ['p'] } }).text_hidden_or_altered, true);
  assert.equal(buildFacts({ toggledStyles: { read: false, hidden: true, found: ['span'] } }).text_hidden_or_altered, true, 'hidden in the toggled view');
  assert.equal(buildFacts({ ...provenParts(), toggledStyles: { read: false, hidden: false, found: [] } }).styles_read, false, 'the toggled view\'s styles are needed too');
  assert.equal(buildFacts({ again: { read: true, structureDiffers: true, second: null } }).structure_differs, true);
  assert.equal(buildFacts({ again: { read: false, structureDiffers: false, second: { forbidden: true } } }).forbidden_element, true, 'the second snapshot\'s own element facts');
  const toggled = buildFacts({ toggles: { everyShown: false, differs: true, forbidden: [], unlisted: [], contentAttributes: [] } });
  assert.equal(toggled.original_text_differs, true);
  for (const [key, field] of [['rawMissing', 'raw_html_missing'], ['rawAltered', 'raw_html_altered'], ['rawOutsideCode', 'raw_html_outside_code'], ['removedShown', 'removed_address_shown'], ['wordsLost', 'words_lost'], ['structureDiffers', 'structure_differs']]) {
    for (const source of ['transcript', 'toggles']) {
      const facts = buildFacts({ [source]: { [key]: true } });
      assert.deepEqual(
        Object.entries(facts).filter(([, value]) => value).map(([name]) => name),
        [field],
        `${source}.${key} raises ${field} and nothing else`,
      );
    }
  }
  const messages = allExpected();
  messages.splice(0, 1);
  assert.equal(buildFacts({ transcript: judge(snapshotOf(messages)) }).message_count_differs, true);
});
