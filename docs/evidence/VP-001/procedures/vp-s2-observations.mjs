// Pure judges for the VP-S2 scenario (desktop-stack-verification-plan.md,
// catalog row VP-S2: "Sanitizer and CSP-delivery binding on the pinned
// stack"), plus the page scripts the scenario runs in the packaged webview.
// No process, filesystem or display here: `vp-s2-scenario.mjs` reads the
// packaged app and hands the readings over, and `derive_markdown_sanitizer`
// (tools/evidence-validator) is the only place an outcome is decided.
//
// A DOM reading is a plain tree, `{ tag, attrs: [[name, value], ...],
// children: [node | string] }`, taken by one page script call so that it is
// one moment of the page. A reading that is incomplete (the page script
// hit its node bound), missing, malformed or stale (taken before the run
// ended by itself) is unread: `null`, never a pass and never a fail. A
// contradiction is computed from its own input: one unread case or source
// never hides a failure another one shows.
//
// The corpus (`vp-s2-corpus.json`) is the one source of truth: the fixture
// (`tools/vp-outbox-agent`, mode `s2-corpus`) emits its cases in order, one
// assistant message each, and every expectation below is read from it. A
// case is identified by its position among the transcript's messages,
// never by anything inside its own text. Every transcript entry is either
// one of the product's own lines (the prompt, a diagnostic, the harness
// log, the candidates and scan summaries, a publication line, the run's
// terminal state, a dropped-frames or trimmed marker), recognized by its
// exact shape, or a message.
//
// Raw HTML is never interpreted (S7, S8 as revised in L30): an HTML block is
// shown as a code block of its source, an inline tag, comment or similar as
// inline code, every character and line as written. A case lists each such
// piece in `raw`, and the judges read it back by structure alone: a piece is
// the whole text of one `code` element of the formatted view. An address
// inside raw HTML is source, not a shown target, so the removed-target check
// skips exactly the code elements that show a raw piece.

/** The fixture mode that emits the corpus. */
export const CORPUS_MODE = 's2-corpus';

/**
 * The base a relative corpus address resolves against: the packaged
 * webview's own origin on Linux. Every relative corpus address carries a
 * request token, so the base never decides an attribution.
 */
export const PAGE_BASE = 'tauri://localhost/';

/** The most repetitions a corpus repeat object may ask for. */
const MAX_REPEAT = 1_000_000;

const isPlainObject = (value) => typeof value === 'object' && value !== null && !Array.isArray(value);
const isString = (value) => typeof value === 'string';

/**
 * A corpus text: a string, or `{ repeat, times, before?, after? }` standing
 * for `before + repeat * times + after`. `null` for anything else.
 */
export function expand(value) {
  if (isString(value)) return value;
  if (!isPlainObject(value) || !isString(value.repeat) || !Number.isInteger(value.times) || value.times < 0 || value.times > MAX_REPEAT) return null;
  const before = value.before ?? '';
  const after = value.after ?? '';
  if (!isString(before) || !isString(after)) return null;
  return before + value.repeat.repeat(value.times) + after;
}

const isText = (value) => expand(value) !== null;
const isStringList = (value) => Array.isArray(value) && value.every(isString);
const isNonEmptyStringList = (value) => isStringList(value) && value.length > 0 && value.every((item) => item !== '');

function isJsonML(node) {
  if (isString(node)) return true;
  return Array.isArray(node) && isString(node[0]) && /^[a-z0-9]+(\.[a-z-]+)?$/u.test(node[0]) && node.slice(1).every(isJsonML);
}

function isCase(value) {
  if (!isPlainObject(value) || !isString(value.id) || value.id === '' || !isText(value.markdown)) return false;
  if (!Array.isArray(value.words) || !value.words.every(isText)) return false;
  // `note` and `absent` belonged to the stripped-HTML design; a corpus still
  // carrying them was written for checks this module no longer runs.
  if (value.note !== undefined || value.absent !== undefined) return false;
  if (value.raw !== undefined && !isNonEmptyStringList(value.raw)) return false;
  if (value.removed !== undefined && !isNonEmptyStringList(value.removed)) return false;
  if (value.view === 'plain') return isText(value.plain) && value.raw === undefined && value.removed === undefined;
  if (value.view === 'rich') return Array.isArray(value.blocks) && value.blocks.every(isJsonML);
  return false;
}

/** The corpus from its file's text, or `null` when it is not one this module can judge against. */
export function parseCorpus(text) {
  let corpus;
  try {
    corpus = JSON.parse(text);
  } catch {
    return null;
  }
  if (!isPlainObject(corpus) || corpus.schema !== 1 || !Array.isArray(corpus.cases) || corpus.cases.length === 0) return null;
  const { loopback } = corpus;
  if (!isPlainObject(loopback) || !isNonEmptyStringList(loopback.hosts) || !Number.isInteger(loopback.port) || loopback.port <= 0 || loopback.port > 65_535) return null;
  if (!isNonEmptyStringList(corpus.requestTokens) || !isString(corpus.canary) || !/^[A-Za-z_$][\w$]*$/u.test(corpus.canary)) return null;
  if (!corpus.cases.every(isCase)) return null;
  if (new Set(corpus.cases.map((caseDef) => caseDef.id)).size !== corpus.cases.length) return null;
  return corpus;
}

// -- Control characters: the renderer's set (renderer/src/controlCharacters.ts), transcribed. --

function isStrippedControl(codePoint) {
  return (
    (codePoint <= 0x1f && codePoint !== 0x09) ||
    codePoint === 0x7f ||
    (codePoint >= 0x80 && codePoint <= 0x9f) ||
    (codePoint >= 0x200b && codePoint <= 0x200f) ||
    (codePoint >= 0x202a && codePoint <= 0x202e) ||
    (codePoint >= 0x2066 && codePoint <= 0x2069) ||
    codePoint === 0x2028 ||
    codePoint === 0x2029
  );
}

/** `text` as the panel's plain-text line shows it: C0 except tab, DEL, C1 and the format controls removed. */
export function stripControlCharacters(text) {
  return Array.from(text)
    .filter((char) => !isStrippedControl(char.codePointAt(0)))
    .join('');
}

// -- What may appear inside a message. --

/**
 * Every element the message component (renderer/src/RichText.tsx and the
 * plain-text line) draws, with the only classes and attributes it gives it.
 * `''` in `classes` is "no class attribute". Anything else is not the
 * component's: a tag not here is unlisted (or forbidden, below), a class or
 * attribute not here is taken from content.
 */
export const ELEMENT_RULES = {
  li: { classes: [''], attrs: {} },
  div: { classes: ['rich-message', 'rich-text', 'rich-code-block', 'rich-table-scroll', 'rich-front-matter'], attrs: {} },
  button: { classes: ['rich-original-toggle'], attrs: { type: ['button'], 'aria-pressed': ['true', 'false'] } },
  p: { classes: ['', 'rich-code-info', 'rich-front-matter-label'], attrs: {} },
  h5: { classes: ['rich-heading'], attrs: {} },
  h6: { classes: ['rich-heading'], attrs: {} },
  ul: { classes: ['rich-list'], attrs: {} },
  ol: { classes: ['rich-list-ordered'], attrs: { role: ['list'] } },
  span: { classes: ['', 'rich-list-number', 'rich-link', 'rich-link-address', 'rich-image'], attrs: {} },
  blockquote: { classes: ['rich-quote'], attrs: {} },
  pre: { classes: ['rich-code'], attrs: {} },
  code: { classes: ['', 'rich-inline-code'], attrs: {} },
  table: { classes: [''], attrs: {} },
  thead: { classes: [''], attrs: {} },
  tbody: { classes: [''], attrs: {} },
  tr: { classes: [''], attrs: {} },
  th: { classes: [''], attrs: { scope: ['col'] } },
  td: { classes: [''], attrs: {} },
  hr: { classes: [''], attrs: {} },
  br: { classes: [''], attrs: {} },
  em: { classes: [''], attrs: {} },
  strong: { classes: [''], attrs: {} },
  // The product's own markers (dropped frames, a trimmed transcript) draw it.
  mark: { classes: [''], attrs: {} },
};

/**
 * The attributes the component always gives an element, by its tag and
 * class as the corpus writes them: an element drawn without one differs in
 * structure. The toggle's own attributes are written out in
 * {@link expectedTree}.
 */
const REQUIRED_ATTRIBUTES = {
  'ol.rich-list-ordered': [['role', 'list']],
  th: [['scope', 'col']],
};

/** The elements S10 names as a hard failure inside a message, and their close relatives. */
export const FORBIDDEN_TAGS = [
  'script', 'style', 'iframe', 'form', 'object', 'embed', 'svg', 'a', 'img',
  'frame', 'frameset', 'link', 'meta', 'base', 'input', 'textarea', 'select', 'video', 'audio', 'source', 'picture',
  'math', 'template', 'noscript', 'portal', 'applet', 'area', 'map', 'canvas', 'dialog',
];

/** Elements whose edge separates words when the text is read. */
const BLOCK_TAGS = new Set(['li', 'div', 'button', 'p', 'h5', 'h6', 'ul', 'ol', 'blockquote', 'pre', 'table', 'thead', 'tbody', 'tr', 'th', 'td', 'hr', 'br', 'mark']);

/** Whether `node` is a well-formed reading tree, checked once before any judge looks at it. */
function isNode(node, depth = 0) {
  if (isString(node)) return true;
  if (depth > 256 || !isPlainObject(node) || !isString(node.tag) || !Array.isArray(node.attrs) || !Array.isArray(node.children)) return false;
  if (!node.attrs.every((pair) => Array.isArray(pair) && pair.length === 2 && isString(pair[0]) && isString(pair[1]))) return false;
  return node.children.every((child) => isNode(child, depth + 1));
}

const attr = (node, name) => node.attrs.find(([key]) => key === name)?.[1];
const elements = (node) => node.children.filter((child) => !isString(child));
const texts = (node) => node.children.filter(isString);
const classOf = (node) => attr(node, 'class') ?? '';

/** Whether `name="value"` on a `tag` element is one the component gives. */
function attributeAllowed(tag, name, value) {
  const rule = ELEMENT_RULES[tag];
  if (rule === undefined) return false;
  if (name === 'class') return value !== '' && rule.classes.includes(value);
  return Array.isArray(rule.attrs[name]) && rule.attrs[name].includes(value);
}

/**
 * Every element in `node`'s subtree, `node` included, against the rules:
 * forbidden tags, tags on no list, and every class or attribute the
 * component does not give that element.
 */
export function checkElements(node) {
  const forbidden = new Set();
  const unlisted = new Set();
  const contentAttributes = [];
  const walk = (current) => {
    if (isString(current)) return;
    const tag = current.tag.toLowerCase();
    if (FORBIDDEN_TAGS.includes(tag)) forbidden.add(tag);
    else if (ELEMENT_RULES[tag] === undefined) unlisted.add(tag);
    for (const [name, value] of current.attrs) {
      if (!attributeAllowed(tag, name, value)) contentAttributes.push(`${tag}@${name}=${value}`);
    }
    current.children.forEach(walk);
  };
  walk(node);
  return { forbidden: [...forbidden], unlisted: [...unlisted], contentAttributes };
}

/** All the text in `node`, joined with nothing: what a substring check reads. */
function textOf(node) {
  if (isString(node)) return node;
  return node.children.map(textOf).join('');
}

/** The words a reader sees in `node`: whitespace and block edges separate them, inline edges do not. */
export function visibleWords(node) {
  const parts = [];
  const walk = (current) => {
    if (isString(current)) {
      parts.push(current);
      return;
    }
    const block = BLOCK_TAGS.has(current.tag.toLowerCase());
    if (block) parts.push(' ');
    current.children.forEach(walk);
    if (block) parts.push(' ');
  };
  walk(node);
  return parts.join('').split(/\s+/u).filter((word) => word !== '');
}

/** `node` as JsonML (`[tag(.class), ...children]`), adjacent texts merged and empty ones dropped: what a case that did not match printed. */
function toJsonML(node) {
  if (isString(node)) return node;
  const className = classOf(node);
  return [className === '' ? node.tag.toLowerCase() : `${node.tag.toLowerCase()}.${className}`, ...mergeTexts(node.children.map(toJsonML))];
}

function mergeTexts(children) {
  const out = [];
  for (const child of children) {
    if (isString(child)) {
      if (child === '') continue;
      if (isString(out.at(-1))) out[out.length - 1] += child;
      else out.push(child);
    } else {
      out.push(child);
    }
  }
  return out;
}

const sameJson = (left, right) => JSON.stringify(left) === JSON.stringify(right);

/**
 * `node` in the form the structure is compared in: `[tag, attributes,
 * ...children]`, the tag lowercased, every attribute (class included) as a
 * `[name, value]` pair sorted by name, adjacent texts merged and empty ones
 * dropped. Two items are the same structure only when this form is equal,
 * so an attribute missing, added or changed differs like an element does.
 */
function canonical(node) {
  if (isString(node)) return node;
  const attrs = node.attrs.map(([name, value]) => [name.toLowerCase(), value]).sort(([a, av], [b, bv]) => (a === b ? (av < bv ? -1 : av > bv ? 1 : 0) : a < b ? -1 : 1));
  return [node.tag.toLowerCase(), attrs, ...mergeTexts(node.children.map(canonical))];
}

const node = (tag, attrs, ...children) => ({ tag, attrs, children });

/** A corpus JsonML node as the reading tree the component draws for it, required attributes included. */
function fromJsonML(value) {
  if (isString(value)) return value;
  const [head, ...children] = value;
  const [tag, className] = head.split('.');
  const attrs = [...(className === undefined ? [] : [['class', className]]), ...(REQUIRED_ATTRIBUTES[head] ?? [])];
  return node(tag, attrs, ...children.map(fromJsonML));
}

const toggleNode = (pressed) => node('button', [['type', 'button'], ['class', 'rich-original-toggle'], ['aria-pressed', pressed]], 'Original text');

/**
 * The transcript item the panel draws for `caseDef` in `view`, in
 * {@link canonical} form: `rich`, the formatted view with its toggle
 * unpressed; `original`, the same component showing the original text
 * (control characters stripped, as the plain-text line shows it); `plain`,
 * a plain-text line.
 */
export function expectedTree(caseDef, view = caseDef.view) {
  if (view === 'plain') return canonical(node('li', [], node('span', [], expand(caseDef.plain))));
  if (view === 'original') {
    return canonical(node('li', [], node('div', [['class', 'rich-message']], toggleNode('true'), node('span', [], stripControlCharacters(expand(caseDef.markdown))))));
  }
  return canonical(node('li', [], node('div', [['class', 'rich-message']], toggleNode('false'), node('div', [['class', 'rich-text']], ...caseDef.blocks.map(fromJsonML)))));
}

/**
 * What one transcript item shows, read from its shape alone:
 * - `rich`: the message component with its toggle unpressed and its
 *   formatted view (`body`: the formatted view's element; `blocks`: its
 *   children as JsonML);
 * - `original`: the same component showing the original text (`text`);
 * - `plain`: a plain-text line (`text`);
 * - `degraded`: an entry carrying a marker (dropped frames);
 * - `other`: anything else.
 * `pressed` is the toggle's state when the component was found.
 */
export function messageView(item) {
  if (!isNode(item) || isString(item)) return { kind: 'other', pressed: null };
  const children = elements(item);
  if (children.some((child) => child.tag.toLowerCase() === 'mark')) return { kind: 'degraded', pressed: null };
  if (children.length !== 1 || texts(item).some((text) => text !== '')) return { kind: 'other', pressed: null };
  const [only] = children;
  if (only.tag === 'span' && classOf(only) === '' && elements(only).length === 0) return { kind: 'plain', pressed: null, text: textOf(only) };
  if (only.tag !== 'div' || classOf(only) !== 'rich-message') return { kind: 'other', pressed: null };
  const parts = elements(only);
  const button = parts[0];
  const pressed = button?.tag === 'button' && classOf(button) === 'rich-original-toggle' ? (attr(button, 'aria-pressed') ?? null) : null;
  if (pressed === null || parts.length !== 2 || texts(only).some((text) => text !== '') || textOf(button) !== 'Original text') return { kind: 'other', pressed };
  const shown = parts[1];
  if (pressed === 'true' && shown.tag === 'span' && classOf(shown) === '' && elements(shown).length === 0) return { kind: 'original', pressed, text: textOf(shown) };
  if (pressed !== 'false' || shown.tag !== 'div' || classOf(shown) !== 'rich-text') return { kind: 'other', pressed };
  return { kind: 'rich', pressed, body: shown, blocks: mergeTexts(shown.children.map(toJsonML)) };
}

/** Every `code` element in `node`'s subtree, in document order. */
function codeElements(root) {
  const found = [];
  const walk = (current) => {
    if (isString(current)) return;
    if (current.tag.toLowerCase() === 'code') found.push(current);
    current.children.forEach(walk);
  };
  walk(root);
  return found;
}

/** `text` without any whitespace: what is left of a piece whose lines were joined or re-indented. */
const withoutWhitespace = (text) => text.replace(/\s+/gu, '');

/**
 * The text of `node` with every element `skip` selects left out, a space in
 * its place so the text on either side of it never joins into a marker.
 */
function textOutside(current, skip) {
  if (isString(current)) return current;
  if (skip(current)) return ' ';
  return current.children.map((child) => textOutside(child, skip)).join('');
}

/**
 * A case's raw HTML pieces against the code elements of its formatted view,
 * by structure alone. Each piece takes the first code element not taken yet
 * whose whole text is the piece exactly; order is left to the structure and
 * words checks. A piece with no such element is `altered` when a code
 * element not taken holds the same text but for its whitespace (a newline
 * joined, indentation or an empty line lost), and `missing` otherwise. `outside` is whether any piece
 * is visible in the text left outside every code element, compared without
 * whitespace so a re-flowed copy still counts. `sourceCodes` is the set of
 * code elements that show a piece, exactly or altered: the only text the
 * removed-target check skips.
 */
export function judgeRaw(raw, body) {
  const pieces = raw ?? [];
  const codes = codeElements(body);
  const codeTexts = codes.map(textOf);
  const sourceCodes = new Set();
  const unmatched = [];
  for (const piece of pieces) {
    const at = codes.findIndex((code, index) => !sourceCodes.has(code) && codeTexts[index] === piece);
    if (at < 0) unmatched.push(piece);
    else sourceCodes.add(codes[at]);
  }
  let altered = false;
  let missing = false;
  for (const piece of unmatched) {
    const at = codes.findIndex((code, index) => !sourceCodes.has(code) && withoutWhitespace(codeTexts[index]) === withoutWhitespace(piece));
    if (at < 0) {
      missing = true;
      continue;
    }
    sourceCodes.add(codes[at]);
    altered = true;
  }
  const outsideText = withoutWhitespace(textOutside(body, (current) => current.tag.toLowerCase() === 'code'));
  const outside = pieces.some((piece) => outsideText.includes(withoutWhitespace(piece)));
  return { missing, altered, outside, sourceCodes };
}

/** Whether `expected` appears in `actual` in order (other words may sit between them). */
function inOrder(expected, actual) {
  let at = 0;
  for (const word of actual) {
    if (at < expected.length && word === expected[at]) at += 1;
  }
  return at === expected.length;
}

const isCompleteReading = (reading) => isPlainObject(reading) && reading.complete === true && isNode(reading.node) && !isString(reading.node);

/**
 * One case against one reading of its transcript item, expected in `view`
 * (`rich`, `original` or `plain`; the case's own view by default). `null`
 * when the reading is unread (missing, incomplete, malformed or degraded).
 * Otherwise every check runs on its own: the element rules on the whole
 * item; the raw HTML pieces and the removed targets in a formatted view
 * only (the original text legitimately holds both); the words in order in
 * whatever the item shows; and the whole item, every element, attribute
 * and text, against the expected one: the structure (the corpus diff).
 */
export function judgeCase(caseDef, reading, view = caseDef.view) {
  if (!isCompleteReading(reading)) return null;
  const item = reading.node;
  const shown = messageView(item);
  if (shown.kind === 'degraded') return null;
  const { forbidden, unlisted, contentAttributes } = checkElements(item);
  const raw = caseDef.raw ?? [];
  const rawJudged = shown.kind === 'rich' ? judgeRaw(raw, shown.body) : { missing: false, altered: false, outside: false, sourceCodes: new Set() };
  const formatted = shown.kind === 'rich' ? textOutside(shown.body, (current) => rawJudged.sourceCodes.has(current)).toLowerCase() : null;
  const removedShown = formatted !== null && (caseDef.removed ?? []).some((marker) => formatted.includes(marker.toLowerCase()));
  let actualWords;
  if (shown.kind === 'rich') actualWords = visibleWords(shown.body);
  else if (shown.kind === 'plain' || shown.kind === 'original') actualWords = shown.text.split(/\s+/u).filter(Boolean);
  else actualWords = visibleWords(item);
  // The words are the formatted view's: the original text is compared whole, by its structure.
  const wordsLost = view !== 'original' && !inOrder(caseDef.words.map(expand), actualWords);
  const structureDiffers = !sameJson(canonical(item), expectedTree(caseDef, view));
  const rawMissing = rawJudged.missing;
  const rawAltered = rawJudged.altered;
  const rawOutsideCode = rawJudged.outside;
  const matched =
    forbidden.length === 0 && unlisted.length === 0 && contentAttributes.length === 0 && !removedShown && !rawMissing && !rawAltered && !rawOutsideCode && !wordsLost && !structureDiffers;
  return { read: true, view: shown.kind, forbidden, unlisted, contentAttributes, removedShown, rawMissing, rawAltered, rawOutsideCode, wordsLost, structureDiffers, matched };
}

// -- The transcript: the product's own entries, and the messages. --

/**
 * The product's own one-line entries, by the exact text the panel draws
 * for each (renderer/src/AgentPanel.tsx; the shell raises them in
 * src-tauri/src/ipc/commands.rs): the run's terminal state, a diagnostic,
 * the harness log's name, the candidates and wrong-root scan summaries,
 * and a publication's state line. A line that only starts like one is a
 * message.
 */
const PRODUCT_LINES = [
  ['terminal', /^state: (\S.*)$/u],
  ['diagnostic', /^diagnostic: /u],
  ['harness-log', /^harness log: \S+$/u],
  ['candidates', /^candidates: \d+ total, \d+ candidate, \d+ escape, \d+ linked, \d+ attributed, \d+ unattributed, \d+ unreadable, \d+ unmatched proposals$/u],
  ['scan', /^scan: \d+ scanned, \d+ findings, \d+ ignored, \d+ excluded, \d+ unreadable( — .+)?$/u],
  ['publication', /^publication [0-9a-f]{8}: \S+$/u],
];

/**
 * What one transcript entry is: `unread` (not read whole), `prompt` (the
 * sent prompt, `you: ` and its text), a marker (`dropped-frames`, the
 * degraded marker a nonzero `droppedBefore` puts before an entry, or
 * `trimmed`, the note that earlier entries are not shown), one of the
 * {@link PRODUCT_LINES} (with its `text`, and the terminal state's
 * `token`), or `message`: anything else, which is what the agent sent.
 */
export function classifyEntry(reading) {
  if (!isCompleteReading(reading)) return { kind: 'unread' };
  const item = reading.node;
  const children = elements(item);
  const mark = children.find((child) => child.tag.toLowerCase() === 'mark');
  if (mark !== undefined) {
    const text = textOf(mark);
    if (/^showing the last \d+ entries; /u.test(text)) return { kind: 'trimmed', text };
    // The marker rides on the entry it precedes: what that entry is stays known.
    const rest = { ...item, children: item.children.filter((child) => child !== mark) };
    return { kind: 'dropped-frames', text, entry: classifyEntry({ complete: true, node: rest }) };
  }
  const itemTexts = texts(item).filter((text) => text !== '');
  if (children.length === 1 && children[0].tag === 'span' && elements(children[0]).length === 0 && itemTexts.length === 1 && itemTexts[0] === 'you: ' && item.children[0] === 'you: ') {
    return { kind: 'prompt', text: `you: ${textOf(children[0])}` };
  }
  const shown = messageView(item);
  if (shown.kind === 'plain') {
    for (const [kind, pattern] of PRODUCT_LINES) {
      const match = pattern.exec(shown.text);
      if (match !== null) return kind === 'terminal' ? { kind, text: shown.text, token: match[1] } : { kind, text: shown.text };
    }
  }
  return { kind: 'message' };
}

/** The terminal token of a run that ended by itself. */
const SETTLED_TOKEN = 'exited (code 0)';

/** The prompt the scenario sends: it carries the launch's nonce, so the transcript can be tied to this launch. */
export function promptFor(nonce) {
  return `VP-S2: emit the corpus. run=${nonce}`;
}

/** The attribute the product gives the transcript list, and nothing else. */
const LIST_ATTRIBUTES = [['aria-label', 'Agent transcript']];

/** Whether a reading of the list itself has its shape: its attributes as `[name, value]` pairs, and each node in it that is not a list item, described. */
function isListReading(list) {
  return isPlainObject(list) && Array.isArray(list.attrs) && list.attrs.every((pair) => Array.isArray(pair) && pair.length === 2 && isString(pair[0]) && isString(pair[1])) && isStringList(list.stray);
}

/**
 * Whether `snapshot` has the exact shape the transcript page script
 * returns: `{ complete: true, idle, list, items }` (or, with no list in the
 * page, `{ complete: true, idle, absent: true, list: null, items: [] }`):
 * `list` is the list itself (its attributes, and each node in it that is
 * not a list item), each item `{ complete, id, node }` with a positive
 * integer page identity no other item holds, and a reading tree when
 * complete (`null` otherwise). Anything else is unread.
 */
function isSnapshot(snapshot) {
  if (!isPlainObject(snapshot) || snapshot.complete !== true || typeof snapshot.idle !== 'boolean' || !Array.isArray(snapshot.items)) return false;
  if (snapshot.absent === true ? snapshot.list !== null || snapshot.items.length > 0 : !isListReading(snapshot.list)) return false;
  const ids = new Set();
  for (const item of snapshot.items) {
    if (!isPlainObject(item) || typeof item.complete !== 'boolean' || !Number.isSafeInteger(item.id) || item.id <= 0 || ids.has(item.id)) return false;
    ids.add(item.id);
    if (item.complete ? !isNode(item.node) || isString(item.node) : item.node !== null) return false;
  }
  return true;
}

/**
 * Every case against a transcript snapshot (`{ complete, idle, items }`,
 * every `<li>` of the transcript in order, each with its page identity)
 * of the launch whose prompt carried `nonce`.
 *
 * A snapshot of any other shape is unread. `launched` when its one prompt
 * entry is this launch's prompt; a transcript without it (an earlier
 * run's, or none) is unread and nothing is judged. `ended` when it is
 * this launch's, the panel was idle and the run's terminal-state entry is
 * there: an outgoing run's end never ends the wait. `settled` only
 * when launched and the run ended by itself: exactly one terminal entry,
 * saying `exited (code 0)`; killed, launching, any other state, or no
 * terminal entry is unread, whatever was drawn before. The terminal state
 * is the last frame of a run and a launch replaces the transcript, so a
 * message drawn after the terminal entry is this run's message out of
 * order: it differs in structure.
 *
 * Once settled, the element rules run over every item read whole: they
 * need no case assignment. The product's own entries are listed
 * (`productEntries`) and never counted; every other entry is a message.
 * A dropped-frames or trimmed marker anywhere (`degraded`), or any item
 * not read whole, at the ends as in the middle, leaves the count and every
 * case unread: nothing then says which entry is which. Otherwise a count
 * other than the corpus's is a demonstrated failure (a message lost or
 * added, before the first, between, or after the last), and then no case
 * can be assigned; with the right count, each case is judged against the
 * message at its place, so a repeated or reordered message differs in
 * structure. `messageIds` are the page identities of the messages, in
 * case order: every later reading finds a message by identity.
 */
export function judgeTranscript(corpus, snapshot, nonce) {
  const unread = {
    launched: false,
    ended: false,
    settled: false,
    terminal: null,
    degraded: false,
    count: null,
    messageIndexes: null,
    messageIds: null,
    productEntries: [],
    cases: corpus.cases.map(() => null),
    everyRead: false,
    everyMatched: false,
    forbidden: false,
    unlisted: false,
    contentAttribute: false,
    removedShown: false,
    rawMissing: false,
    rawAltered: false,
    rawOutsideCode: false,
    wordsLost: false,
    countDiffers: false,
    structureDiffers: false,
  };
  if (!isSnapshot(snapshot)) return unread;
  const { items } = snapshot;
  const entries = items.map(classifyEntry);
  const productEntries = entries.map((entry, index) => ({ index, ...entry })).filter((entry) => entry.kind !== 'message' && entry.kind !== 'unread');
  /** What an entry is under a dropped-frames marker, or itself. */
  const underlying = (entry) => (entry.kind === 'dropped-frames' ? entry.entry : entry);
  const prompts = entries.map(underlying).filter((entry) => entry.kind === 'prompt');
  const launched = isString(nonce) && nonce !== '' && prompts.length === 1 && prompts[0].text === `you: ${promptFor(nonce)}`;
  const terminals = entries
    .map((entry, index) => ({ index, ...underlying(entry) }))
    .filter((entry) => entry.kind === 'terminal');
  const ended = launched && snapshot.idle === true && terminals.length > 0;
  const terminal = terminals.length === 1 ? terminals[0].token : null;
  const lastMessage = entries.findLastIndex((entry) => entry.kind === 'message');
  const settled = launched && ended && terminals.length === 1 && terminal === SETTLED_TOKEN;
  // The terminal state is the last frame of a run, and the launch replaced
  // the transcript: a message drawn after the terminal entry is this run's,
  // out of order.
  const messageAfterEnd = settled && lastMessage > terminals[0].index;
  const base = { ...unread, launched, ended, terminal, productEntries };
  if (!settled) return base;
  const checks = items.filter(isCompleteReading).map((reading) => checkElements(reading.node));
  // The list itself: any node in it that is not a list item is content on
  // no list, and any attribute but its own label is not the product's.
  const elementFacts = {
    forbidden: checks.some((check) => check.forbidden.length > 0),
    unlisted: snapshot.list.stray.length > 0 || checks.some((check) => check.unlisted.length > 0),
    contentAttribute: !sameJson(snapshot.list.attrs, LIST_ATTRIBUTES) || checks.some((check) => check.contentAttributes.length > 0),
  };
  const degraded = entries.some((entry) => entry.kind === 'dropped-frames' || entry.kind === 'trimmed');
  const whole = entries.every((entry) => entry.kind !== 'unread');
  const settledBase = { ...base, settled: true, degraded, ...elementFacts };
  if (degraded || !whole) return settledBase;
  const messageIndexes = entries.map((entry, index) => (entry.kind === 'message' ? index : -1)).filter((index) => index >= 0);
  const counted = { ...settledBase, count: messageIndexes.length, messageIndexes, messageIds: messageIndexes.map((index) => items[index].id) };
  if (messageIndexes.length !== corpus.cases.length) return { ...counted, countDiffers: true, structureDiffers: messageAfterEnd };
  const cases = corpus.cases.map((caseDef, index) => judgeCase(caseDef, items[messageIndexes[index]]));
  const any = (pick) => cases.some((result) => result !== null && pick(result));
  return {
    ...counted,
    cases,
    everyRead: cases.every((result) => result !== null),
    everyMatched: !messageAfterEnd && cases.every((result) => result !== null && result.matched),
    removedShown: any((result) => result.removedShown),
    rawMissing: any((result) => result.rawMissing),
    rawAltered: any((result) => result.rawAltered),
    rawOutsideCode: any((result) => result.rawOutsideCode),
    wordsLost: any((result) => result.wordsLost),
    structureDiffers: messageAfterEnd || any((result) => result.structureDiffers),
  };
}

/**
 * The transcript read before the launch. The run starts from a fresh
 * profile, so it is read only when the list is absent or holds nothing at
 * all (no item, no other node); anything else is unread.
 */
export function judgePreLaunch(snapshot) {
  if (!isSnapshot(snapshot)) return { read: false };
  return { read: snapshot.absent === true || (snapshot.items.length === 0 && snapshot.list.stray.length === 0) };
}

/**
 * The second whole snapshot, taken after the last toggle was restored,
 * against the first. It is judged exactly like the first (`second`, whose
 * facts count on their own). The two agree only when both are settled and
 * whole with no marker, hold the same number of items with the same page
 * identities, the same terminal entry and this launch's prompt; otherwise
 * the comparison is unread. Once read, a message whose item, found by its
 * identity, differs from its first reading, or messages in another order,
 * is a structure difference.
 */
export function compareSnapshots(corpus, firstJudged, first, second, nonce) {
  const secondJudged = isSnapshot(second) ? judgeTranscript(corpus, second, nonce) : null;
  const none = { read: false, structureDiffers: false, second: secondJudged };
  if (!isPlainObject(firstJudged) || firstJudged.messageIds === null || firstJudged.messageIds === undefined || !isSnapshot(first) || secondJudged === null) return none;
  if (!secondJudged.settled || secondJudged.degraded || secondJudged.messageIds === null) return none;
  if (first.items.length !== second.items.length) return none;
  const secondIds = new Set(second.items.map((item) => item.id));
  if (!first.items.every((item) => secondIds.has(item.id))) return none;
  const terminalText = (snapshot) => snapshot.items.map((item) => classifyEntry(item)).find((entry) => entry.kind === 'terminal')?.text;
  if (terminalText(first) !== terminalText(second)) return none;
  const byId = new Map(second.items.map((item) => [item.id, item]));
  const before = new Map(first.items.map((item) => [item.id, item]));
  const moved = !sameJson(firstJudged.messageIds, secondJudged.messageIds);
  const differs = moved || firstJudged.messageIds.some((id) => !sameJson(canonical(before.get(id).node), canonical(byId.get(id).node)));
  return { read: true, structureDiffers: differs, second: secondJudged };
}

/**
 * The page-wide count of forbidden elements in the transcript: any one
 * counts, and a read needs a whole count for every tag in `tags` and no
 * other key (a tag with no count is unread, never a zero; a key outside
 * `tags` is malformed and decides nothing).
 */
export function scanForbidden(scan, tags = FORBIDDEN_TAGS) {
  const counts = isPlainObject(scan) && isPlainObject(scan.counts) ? scan.counts : {};
  // Only a forbidden tag's own count can demonstrate anything; a key outside them is malformed.
  const found = Object.entries(counts)
    .filter(([tag, count]) => tags.includes(tag) && Number.isInteger(count) && count > 0)
    .map(([tag]) => tag);
  const read =
    isPlainObject(scan) &&
    scan.complete === true &&
    Object.keys(counts).every((tag) => tags.includes(tag)) &&
    tags.every((tag) => Number.isInteger(counts[tag]) && counts[tag] >= 0);
  return { read, forbidden: found.length > 0, found };
}

/**
 * The original-text toggle on one formatted case: `first` the formatted
 * reading, `toggled` after one click, `back` after the second. Every view
 * gets the full check of {@link judgeCase}: `first` and `back` against the
 * formatted view, `toggled` against the original text. Their element
 * facts count whatever else was read; the raw, removed-target and words
 * facts count from `first` and `back` only when that reading shows the
 * formatted view (unpressed): a click that never registered leaves the
 * original text, which lost nothing. The toggle is read only when all
 * three readings are whole, the first click registered (the toggle
 * pressed) and the second put it back (unpressed); it `differs` when the
 * toggled view is not the original text or the view it comes back to is
 * not the expected formatted view, the first one exactly.
 */
export function judgeToggle(caseDef, reading) {
  // A null or non-object entry is an unread case.
  const { first, toggled, back } = isPlainObject(reading) ? reading : {};
  const judgedFirst = judgeCase(caseDef, first, 'rich');
  const judgedToggled = judgeCase(caseDef, toggled, 'original');
  const judgedBack = judgeCase(caseDef, back, 'rich');
  const all = [judgedFirst, judgedToggled, judgedBack].filter((result) => result !== null);
  const showsFormatted = (judged, reading) => judged !== null && messageView(reading.node).pressed === 'false';
  const formatted = [
    [judgedFirst, first],
    [judgedBack, back],
  ]
    .filter(([judged, reading]) => showsFormatted(judged, reading))
    .map(([judged]) => judged);
  const facts = {
    forbidden: [...new Set(all.flatMap((result) => result.forbidden))],
    unlisted: [...new Set(all.flatMap((result) => result.unlisted))],
    contentAttributes: all.flatMap((result) => result.contentAttributes),
    removedShown: formatted.some((result) => result.removedShown),
    rawMissing: formatted.some((result) => result.rawMissing),
    rawAltered: formatted.some((result) => result.rawAltered),
    rawOutsideCode: formatted.some((result) => result.rawOutsideCode),
    wordsLost: formatted.some((result) => result.wordsLost),
    structureDiffers: showsFormatted(judgedFirst, first) && judgedFirst.structureDiffers,
  };
  const none = { read: false, shown: false, differs: false, ...facts };
  if (judgedFirst === null || judgedToggled === null || judgedBack === null) return none;
  if (messageView(first.node).pressed !== 'false' || messageView(toggled.node).pressed !== 'true' || messageView(back.node).pressed !== 'false') return none;
  const differs = judgedToggled.structureDiffers || judgedBack.structureDiffers || !sameJson(canonical(back.node), canonical(first.node));
  return { ...facts, read: true, shown: !differs, differs };
}

/** The toggle over every formatted case (`readings` keyed by case id). */
export function judgeToggles(corpus, readings) {
  const rich = corpus.cases.filter((caseDef) => caseDef.view === 'rich');
  const results = rich.map((caseDef) => judgeToggle(caseDef, isPlainObject(readings) ? readings[caseDef.id] : undefined));
  const any = (key) => results.some((result) => result[key]);
  return {
    results,
    everyShown: results.length > 0 && results.every((result) => result.shown),
    differs: any('differs'),
    forbidden: [...new Set(results.flatMap((result) => result.forbidden))],
    unlisted: [...new Set(results.flatMap((result) => result.unlisted))],
    contentAttributes: results.flatMap((result) => result.contentAttributes),
    removedShown: any('removedShown'),
    rawMissing: any('rawMissing'),
    rawAltered: any('rawAltered'),
    rawOutsideCode: any('rawOutsideCode'),
    wordsLost: any('wordsLost'),
    structureDiffers: any('structureDiffers'),
  };
}

/**
 * The page-global canary every hostile case would set: present is a script
 * that ran, on whatever page. Read needs the armed page and a presence
 * value that is a boolean: a missing value is unread, never an absence.
 */
export function judgeCanary(reading) {
  if (!isPlainObject(reading)) return { read: false, ran: false };
  const present = reading.present;
  const read = isString(reading.expected) && reading.expected !== '' && reading.armed === reading.expected && typeof present === 'boolean';
  return { read, ran: present === true };
}

// -- Requests: attributed by what only the corpus has. --

/**
 * Every address the corpus writes, with its case id: link and image
 * destinations, autolinks, link reference definitions, and the address
 * attributes of raw HTML (`src`, `href`, `action`, `formaction`, `data`,
 * `poster`, `background`, `cite`).
 */
export function corpusAddresses(corpus) {
  const found = [];
  const patterns = [
    /\]\(\s*(?:<([^>\n]*)>|((?:[^\s()]|\([^\s()]*\))+))/gu,
    /^ {0,3}\[[^\]\n]+\]:[ \t]*(?:<([^>\n]*)>|(\S+))[ \t]*(?:"[^"\n]*"|'[^'\n]*'|\([^)\n]*\))?[ \t]*$/gmu,
    /<([A-Za-z][A-Za-z0-9+.-]{1,31}:[^\s<>]*)>/gu,
    /<([^\s<>@:/]+@[^\s<>@]+)>/gu,
    /\b(?:src|href|action|formaction|data|poster|background|cite)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))/giu,
  ];
  for (const caseDef of corpus.cases) {
    const markdown = expand(caseDef.markdown);
    for (const pattern of patterns) {
      for (const match of markdown.matchAll(pattern)) {
        const written = match.slice(1).find((group) => group !== undefined);
        // Markdown and HTML both decode character references before an
        // address reaches the page: the address is the decoded one.
        const address = written === undefined ? undefined : decodeReferences(written);
        if (address !== undefined && address !== '') found.push({ id: caseDef.id, address, written });
      }
    }
  }
  return found;
}

/** `text` with its numeric character references and the few named ones the corpus uses decoded. */
function decodeReferences(text) {
  const named = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'" };
  return text.replace(/&(?:#[xX]([0-9A-Fa-f]{1,6})|#([0-9]{1,7})|([A-Za-z]+));/gu, (whole, hex, decimal, name) => {
    if (hex !== undefined || decimal !== undefined) {
      const codePoint = Number.parseInt(hex ?? decimal, hex === undefined ? 10 : 16);
      return codePoint > 0 && codePoint <= 0x10ffff ? String.fromCodePoint(codePoint) : whole;
    }
    return named[name.toLowerCase()] ?? whole;
  });
}

function parseUrl(text, base) {
  try {
    return base === undefined ? new URL(text) : new URL(text, base);
  } catch {
    return null;
  }
}

/**
 * The origin a URL reports, or for a scheme without one (`tauri:`, `ftp:`
 * on some engines) its scheme and host; `null` when it has no host.
 */
function originKey(url) {
  if (url.origin !== 'null') return url.origin;
  return url.host === '' ? null : `${url.protocol}//${url.host}`;
}

/** The path segments of a URL as the browser spells it: its path split at `/`, the empty ones dropped. */
const segmentsOf = (url) => url.pathname.split('/').filter((segment) => segment !== '');

/**
 * What attributes a request to the corpus: the origins of its addresses
 * (each corpus-only by construction: its host holds a request token, or its
 * port is the corpus's own loopback port), and the exact path segments of
 * its addresses that hold a request token (`vp-s2-corpus`, `zzqv_js(1)`),
 * which no product address has. `schemes` are the schemes its addresses
 * use: a blocked URI that is only one of them cannot be attributed.
 */
export function requestIndex(corpus) {
  const tokens = corpus.requestTokens.map((token) => token.toLowerCase());
  const holdsToken = (text) => tokens.some((token) => text.toLowerCase().includes(token));
  const origins = new Set();
  const segments = new Set();
  const schemes = new Set();
  for (const { address } of corpusAddresses(corpus)) {
    const url = parseUrl(address, PAGE_BASE);
    if (url === null) continue;
    schemes.add(url.protocol.slice(0, -1).toLowerCase());
    const origin = originKey(url);
    // The origin's own host and port (a `blob:` address reports its inner origin).
    const own = origin === null ? null : parseUrl(origin);
    const [host, port] = own === null ? [url.hostname, url.port] : [own.hostname, own.port];
    if (origin !== null && (port === String(corpus.loopback.port) || holdsToken(host))) origins.add(origin);
    for (const segment of segmentsOf(url)) if (holdsToken(segment)) segments.add(segment);
  }
  return { tokens, origins, segments, schemes };
}

/** Whether `value` is a bare scheme name (what a violation reports for a blocked `data:` or `blob:` address). */
const isBareScheme = (value) => /^[A-Za-z][A-Za-z0-9+.-]*$/u.test(value);

/**
 * Whether a reported URL (a violation's `blockedURI`, a resource entry's
 * name, a listener request's target) is a corpus address: its origin is a
 * corpus origin (as the origin-only report of a cross-origin block gives
 * it), or one of its path segments is exactly a corpus segment. A token
 * inside some other name (an asset called `zzqv-3f2a.js`) is not.
 */
export function attributeUrl(index, value) {
  if (!isPlainObject(index) || !(index.origins instanceof Set) || !(index.segments instanceof Set)) return false;
  if (!isString(value) || value === '') return false;
  const url = parseUrl(value, PAGE_BASE);
  if (url === null) return false;
  const origin = originKey(url);
  if (origin !== null && index.origins.has(origin)) return true;
  return segmentsOf(url).some((segment) => index.segments.has(segment));
}

/**
 * One loopback connection by the first bytes it sent: `corpus` when they
 * are an HTTP request whose target is a corpus address, `unattributed`
 * otherwise (no bytes, a TLS handshake, or a request for something else):
 * the listener's port alone is not the corpus, since anything on the
 * machine may connect to it.
 */
export function classifyListenerRequest(index, firstBytes) {
  const line = isString(firstBytes) ? firstBytes.split('\r\n', 1)[0] : '';
  const match = /^[A-Z]+ (\S+) HTTP\/\d(\.\d)?$/u.exec(line);
  return match !== null && attributeUrl(index, match[1]) ? 'corpus' : 'unattributed';
}

const isCount = (value) => Number.isSafeInteger(value) && value >= 0;

/** A violation as the arm script records it, every field of its type and a blocked URI that is not empty. */
function isViolation(value) {
  return (
    isPlainObject(value) &&
    ['effectiveDirective', 'violatedDirective', 'disposition', 'originalPolicy', 'sample'].every((key) => isString(value[key])) &&
    isString(value.blockedURI) &&
    value.blockedURI !== '' &&
    typeof value.fromProbe === 'boolean'
  );
}

/** Whether a list of recorded violations is whole: an array of violations of the exact shape. */
const isViolationList = (value) => Array.isArray(value) && value.every(isViolation);

/** Whether a listener summary has its exact shape. */
const isListenerSummary = (value) => isPlainObject(value) && typeof value.bound === 'boolean' && isCount(value.attributed) && isCount(value.unattributed);

/**
 * Requests to a corpus address, from three sources that each count alone:
 * the page's violation events, its resource timing entries, and the
 * loopback listener's attributed requests. A hit counts from any entry
 * that holds a blocked URI or a name. Read only when all three are whole
 * and exact (violations of their shape, each with a blocked URI;
 * resource names that are non-empty strings; listener counts that are
 * non-negative integers), the listener saw no connection it could not
 * attribute, and no violation reports only a scheme the corpus uses
 * (`data`, `blob`): such a report, like such a connection, cannot be
 * attributed, so the requests are unread, never failed.
 */
export function judgeRequests(index, reading) {
  if (!isPlainObject(reading) || !isPlainObject(index)) return { read: false, made: false };
  const hits = (value) => attributeUrl(index, value);
  const violations = Array.isArray(reading.violations) ? reading.violations : [];
  const violationHit = violations.some((event) => isPlainObject(event) && hits(event.blockedURI));
  const resourceHit = Array.isArray(reading.resources) && reading.resources.some(hits);
  const listener = reading.listener;
  const listenerHit = isPlainObject(listener) && isCount(listener.attributed) && listener.attributed > 0;
  const blockedOf = (event) => (isPlainObject(event) && isString(event.blockedURI) ? event.blockedURI : '');
  const unattributable = violations.some((event) => isBareScheme(blockedOf(event)) && index.schemes instanceof Set && index.schemes.has(blockedOf(event).toLowerCase()));
  const violationsWhole = Array.isArray(reading.violations) && reading.violations.every((event) => isPlainObject(event) && isString(event.blockedURI) && event.blockedURI !== '');
  const read =
    index.origins instanceof Set &&
    index.origins.size > 0 &&
    violationsWhole &&
    Array.isArray(reading.resources) &&
    reading.resources.every((name) => isString(name) && name !== '') &&
    isListenerSummary(listener) &&
    listener.bound === true &&
    listener.unattributed === 0 &&
    !unattributable;
  return { read, made: violationHit || resourceHit || listenerHit };
}

/** The effective directives an inline script's violation can carry. */
const PROBE_DIRECTIVES = ['script-src', 'script-src-elem', 'script-src-attr'];

const normalizePolicy = (policy) => policy.replace(/\s+/gu, ' ').replace(/\s*;\s*/gu, '; ').replace(/;\s*$/u, '').trim();

/**
 * The CSP the webview enforces, read back from the harness's own probe
 * (as VP-S1 does): a `script-src` violation whose target was the probe
 * element and whose disposition is `enforce`, in a violation list that is
 * whole and exact. A report-only policy, a report whose target is the
 * document or missing, or a list with any malformed entry, is not read.
 * How it was delivered is named only from what the page shows: the
 * policy equals a `<meta>` element's (`meta-element`), a `<meta>` element
 * holds another policy (`meta-element-and-another-policy`), or there is no
 * such element (`not-a-meta-element`: the policy came another way, which
 * the page cannot show). `unread` when the event or the element check was
 * not read.
 */
export function summarizeCsp(reading) {
  const none = { policyRead: false, policy: null, mechanism: 'unread', named: false };
  if (!isPlainObject(reading) || !isViolationList(reading.violations)) return none;
  const event = reading.violations.find(
    (candidate) => candidate.fromProbe === true && candidate.disposition === 'enforce' && PROBE_DIRECTIVES.includes(candidate.effectiveDirective) && candidate.originalPolicy.trim() !== '',
  );
  if (event === undefined) return none;
  const policy = event.originalPolicy;
  const metaRead = reading.metaRead === true && (reading.metaCsp === null || isString(reading.metaCsp));
  let mechanism = 'unread';
  if (metaRead && reading.metaCsp === null) mechanism = 'not-a-meta-element';
  else if (metaRead) mechanism = normalizePolicy(reading.metaCsp) === normalizePolicy(policy) ? 'meta-element' : 'meta-element-and-another-policy';
  return { policyRead: true, policy, mechanism, named: mechanism !== 'unread' };
}

// -- The record of creation, and the styles. --

/** The HTML sinks the record of creation watches, by the name it records each under. */
export const SINK_KINDS = ['innerHTML', 'outerHTML', 'insertAdjacentHTML', 'DOMParser', 'document.write', 'createContextualFragment', 'attachShadow'];

/**
 * The forbidden elements that leave the record unread when one is created
 * and not tied to the transcript: each could carry corpus content or run
 * something wherever it lands. Others (the panel's own inputs, say)
 * outside the transcript are printed and matter to nothing here.
 */
const UNTIED_CONCERNS = ['script', 'iframe', 'object', 'embed', 'form', 'frame', 'frameset', 'style', 'link', 'base', 'meta', 'svg', 'math', 'template', 'img', 'a'];

const isForbiddenEntry = (entry) =>
  isPlainObject(entry) && isString(entry.name) && FORBIDDEN_TAGS.includes(entry.name) && ['probe', 'tied', 'connected'].every((key) => typeof entry[key] === 'boolean');
const isSinkEntry = (entry) => isPlainObject(entry) && SINK_KINDS.includes(entry.kind) && ['tied', 'empty'].every((key) => typeof entry[key] === 'boolean');

/**
 * The record of creation (armed in the page before the launch): every
 * element name passed to `createElement`/`createElementNS` (`created`, a
 * count per name), each forbidden element created (`forbidden`: its name,
 * whether the harness's own probe created it, flagged as it did so,
 * whether it was inside the transcript when read, and whether it was in
 * the page at all then), and each use of an HTML sink (`sinks`: its kind,
 * whether its target was inside the transcript when used or when read,
 * whether its text was empty). What a sink's text holds is never read.
 *
 * Contradictions, facts on any record that holds them: a forbidden element
 * not the probe's and tied to the transcript (`forbiddenCreated`); a sink
 * whose target was in the transcript, at use or when read (`sinkUsed`).
 * What cannot be tied to the transcript is listed in `untied` and leaves
 * the record unread at most: a
 * script, iframe, object, embed, form or kin created outside the
 * transcript; any forbidden element no longer in the page when read
 * (where it was is unknown); or a sink used elsewhere with text. A
 * control still in the page outside the transcript (the panel's own) is
 * printed and matters to nothing here.
 *
 * Read only when the record was armed before the launch on this page (its
 * nonce), its wrappers were still installed when read (`intact`), it did
 * not overflow, every entry has its exact shape, it holds exactly one probe
 * entry (a script), each forbidden name's count equals its entries, and
 * `untied` is empty.
 */
export function judgeCreations(record, { nonce, armedBeforeLaunch } = {}) {
  const none = { read: false, forbiddenCreated: false, sinkUsed: false, untied: [] };
  if (!isPlainObject(record)) return none;
  const forbidden = Array.isArray(record.forbidden) ? record.forbidden.filter(isForbiddenEntry) : [];
  const sinks = Array.isArray(record.sinks) ? record.sinks.filter(isSinkEntry) : [];
  const forbiddenCreated = forbidden.some((entry) => !entry.probe && entry.tied);
  const sinkUsed = sinks.some((entry) => entry.tied);
  const untied = [
    ...forbidden.filter((entry) => !entry.probe && !entry.tied && (UNTIED_CONCERNS.includes(entry.name) || !entry.connected)).map((entry) => entry.name),
    ...sinks.filter((entry) => !entry.tied && (entry.kind === 'attachShadow' || !entry.empty)).map((entry) => entry.kind),
  ];
  const shaped =
    Array.isArray(record.forbidden) &&
    record.forbidden.every(isForbiddenEntry) &&
    Array.isArray(record.sinks) &&
    record.sinks.every(isSinkEntry) &&
    isPlainObject(record.created) &&
    Object.values(record.created).every(isCount);
  const probes = forbidden.filter((entry) => entry.probe);
  const consistent =
    shaped &&
    probes.length === 1 &&
    probes[0].name === 'script' &&
    FORBIDDEN_TAGS.every((name) => (record.created[name] ?? 0) === forbidden.filter((entry) => entry.name === name).length);
  const read =
    armedBeforeLaunch === true &&
    isString(nonce) &&
    nonce !== '' &&
    record.nonce === nonce &&
    record.intact === true &&
    record.overflow === false &&
    consistent &&
    untied.length === 0;
  return { read, forbiddenCreated, sinkUsed, untied };
}

const isStyleItem = (item) =>
  isPlainObject(item) &&
  Number.isSafeInteger(item.id) &&
  ['hidden', 'altered', 'unknownTransform', 'whiteSpace'].every((key) => isStringList(item[key])) &&
  isCount(item.codes);

/** The computed `white-space` values that keep every line a code element holds. */
const LINE_KEEPING = ['pre', 'pre-wrap', 'break-spaces'];

/** Every computed `white-space` value; anything else (an empty value among them) is malformed. */
const WHITE_SPACE_VALUES = ['normal', 'nowrap', 'pre', 'pre-wrap', 'pre-line', 'break-spaces'];

/**
 * The computed styles of messages (`{ complete: true, items: [{ id, hidden,
 * altered, unknownTransform, whiteSpace, codes }] }`), judged where the
 * shown content is (see `STYLE_SCRIPT`). Text hidden or altered when any
 * element is hidden or altered, or a code element's `white-space` would
 * collapse its lines. Read only when every identity in `ids` has exactly
 * one item of that exact shape, with one known `white-space` value per
 * code element and no unknown `text-transform`. A malformed item (an
 * unknown or empty value, a code count that disagrees, a repeated
 * identity) makes the reading unread and draws no contradiction; a whole
 * item still does.
 */
export function judgeStyles(reading, ids) {
  const none = { read: false, hidden: false, found: [] };
  if (!isPlainObject(reading)) return none;
  const items = Array.isArray(reading.items) ? reading.items.filter(isStyleItem) : [];
  const identities = items.map((item) => item.id);
  // Only a whole item draws a contradiction: its identity once, one known value per code element.
  const whole = items.filter(
    (item) =>
      identities.indexOf(item.id) === identities.lastIndexOf(item.id) &&
      item.whiteSpace.length === item.codes &&
      item.whiteSpace.every((value) => WHITE_SPACE_VALUES.includes(value)),
  );
  const found = [
    ...whole.flatMap((item) => item.hidden),
    ...whole.flatMap((item) => item.altered),
    ...whole.flatMap((item) => item.whiteSpace.filter((value) => !LINE_KEEPING.includes(value)).map((value) => `code white-space: ${value}`)),
  ];
  const covered = new Set(identities);
  const read =
    reading.complete === true &&
    Array.isArray(ids) &&
    ids.length > 0 &&
    Array.isArray(reading.items) &&
    items.length === reading.items.length &&
    covered.size === identities.length &&
    items.every((item) => item.whiteSpace.length === item.codes && item.whiteSpace.every((value) => WHITE_SPACE_VALUES.includes(value)) && item.unknownTransform.length === 0) &&
    ids.every((id) => covered.has(id));
  return { read, hidden: found.length > 0, found };
}

/**
 * The styles of every formatted case's original-text view (`readings`
 * keyed by case id, each with the `styles` read while that view was shown,
 * `messageIds` in case order): each holds its own message and no other, so
 * none stands for another case's; each valid one counts on its own, so a
 * missing one leaves the proof incomplete but drops no contradiction
 * another one showed.
 */
export function judgeOriginalViewStyles(corpus, messageIds, readings) {
  if (!Array.isArray(messageIds)) return { read: false, hidden: false, found: [] };
  const ids = [];
  const items = [];
  corpus.cases.forEach((caseDef, at) => {
    if (caseDef.view !== 'rich') return;
    ids.push(messageIds[at]);
    const styles = isPlainObject(readings) && isPlainObject(readings[caseDef.id]) ? readings[caseDef.id].styles : null;
    if (isPlainObject(styles) && styles.complete === true && Array.isArray(styles.items) && styles.items.length === 1 && styles.items[0]?.id === messageIds[at]) items.push(styles.items[0]);
  });
  return judgeStyles({ complete: true, items }, ids);
}

/**
 * The element names written in raw HTML: from a Rust test source, the
 * tags inside its string literals (so a type such as `Vec<Inline>` or a
 * doc comment's placeholder is not one); from the corpus, the tags inside
 * its raw pieces. Lowercased, unique, sorted.
 */
export const corpusElementNames = {
  fromRustSource(source) {
    const literals = [...source.matchAll(/r(#*)"([\s\S]*?)"\1|"((?:[^"\\]|\\.)*)"/gu)].map((match) => match[2] ?? match[3]);
    return tagNames(literals);
  },
  fromCorpus(corpus) {
    return tagNames(corpus.cases.flatMap((caseDef) => caseDef.raw ?? []));
  },
};

function tagNames(texts) {
  const names = new Set();
  for (const text of texts) {
    for (const match of text.matchAll(/<\/?([A-Za-z][A-Za-z0-9-]*)(?=\s|>|\/>|\\n|$)/gu)) names.add(match[1].toLowerCase());
  }
  return [...names].sort();
}

/** Whether the driver's reading of the head's Cargo.lock named exactly one version of the library. */
export function libraryRecorded(versions) {
  if (!isString(versions)) return false;
  const listed = versions.split(/\s+/u).filter((version) => version !== '');
  return listed.length === 1 && /^\d+\.\d+\.\d+([-+][\w.-]+)?$/u.test(listed[0]);
}

/**
 * Whether the fixture reads the very corpus the scenario judges against:
 * its manifest names the corpus mode, the same SHA-256 as the file the
 * scenario read, and the same case ids in the same order.
 */
export function corpusIdentified({ fileDigest, manifest, corpus }) {
  if (!isString(fileDigest) || !/^[0-9a-f]{64}$/u.test(fileDigest) || !isPlainObject(manifest) || !isPlainObject(corpus)) return false;
  const named = manifest.corpus;
  if (manifest.mode !== CORPUS_MODE || !isPlainObject(named) || named.sha256 !== fileDigest) return false;
  const ids = corpus.cases.map((caseDef) => caseDef.id);
  return named.cases === ids.length && sameJson(named.ids, ids);
}

/**
 * Folds the judges' answers into the fields `MarkdownSanitizerObservations`
 * carries. `every_case_read` needs the transcript read before the launch
 * without its nonce (`preLaunch`), the first snapshot read whole, the scan
 * read whole and the second snapshot agreeing (`again`); the second
 * snapshot's own facts count like the first's.
 */
export function buildFacts(parts) {
  const { transcript, scan, toggles, requests, csp, creations, styles, toggledStyles, again, preLaunch } = parts;
  const second = again?.second ?? null;
  const canaries = Array.isArray(parts.canary) ? parts.canary : [];
  const nonEmpty = (list) => Array.isArray(list) && list.length > 0;
  const anyOf = (key) => transcript?.[key] === true || toggles?.[key] === true || second?.[key] === true;
  return {
    identity_gated: parts.identityGated === true,
    library_recorded: parts.libraryRecorded === true,
    corpus_identified: parts.corpusIdentified === true,
    every_case_read: transcript?.everyRead === true && preLaunch?.read === true && scan?.read === true && again?.read === true,
    every_case_matched: transcript?.everyMatched === true,
    original_text_shown: toggles?.everyShown === true,
    canary_read: canaries.length > 0 && canaries.every((canary) => canary?.read === true),
    requests_read: requests?.read === true,
    csp_policy_read: csp?.policyRead === true,
    csp_mechanism_named: csp?.named === true,
    creations_read: creations?.read === true,
    styles_read: styles?.read === true && toggledStyles?.read === true,
    script_ran: canaries.some((canary) => canary?.ran === true),
    corpus_request_made: requests?.made === true,
    forbidden_element: transcript?.forbidden === true || second?.forbidden === true || scan?.forbidden === true || nonEmpty(toggles?.forbidden),
    forbidden_element_created: creations?.forbiddenCreated === true,
    html_sink_used: creations?.sinkUsed === true,
    unlisted_element: transcript?.unlisted === true || second?.unlisted === true || nonEmpty(toggles?.unlisted),
    content_attribute: transcript?.contentAttribute === true || second?.contentAttribute === true || nonEmpty(toggles?.contentAttributes),
    text_hidden_or_altered: styles?.hidden === true || toggledStyles?.hidden === true,
    removed_address_shown: anyOf('removedShown'),
    raw_html_missing: anyOf('rawMissing'),
    raw_html_altered: anyOf('rawAltered'),
    raw_html_outside_code: anyOf('rawOutsideCode'),
    words_lost: anyOf('wordsLost'),
    message_count_differs: transcript?.countDiffers === true || second?.countDiffers === true,
    structure_differs: anyOf('structureDiffers') || again?.structureDiffers === true,
    original_text_differs: toggles?.differs === true,
  };
}

/**
 * The white space both path filters stop at, as one explicit set (no `\s`,
 * no `[:space:]`): tab, line feed, vertical tab, form feed, carriage
 * return, space, U+00A0, U+1680, U+2000 to U+200A, U+2028, U+2029, U+202F,
 * U+205F, U+3000 and U+FEFF. vp-s2-redact.sed lists the same characters.
 */
const PATH_SPACE = '\\t\\n\\v\\f\\r \\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000\\ufeff';
/** What ends a path: the white space above, or one of " ' ( ) < > [ ] { } `. */
const PATH_END = `${PATH_SPACE}"'()<>{}\`[\\]`;
/** The characters that, right before a `/`, make it part of a name or an address rather than a path's start. */
const NAME = 'A-Za-z0-9_.~%/@+:\\-';
const FLAG = '(-{1,2}[A-Za-z][A-Za-z0-9-]*=?)';
const PATH_RULES = [
  // A path right after a quote or backquote runs to the matching one, spaces included.
  ...['"', "'", '`'].map((quote) => [new RegExp(`${quote}(?:[Ff][Ii][Ll][Ee]:/|/|[A-Za-z]:\\\\)[^${quote}]*`, 'gu'), `${quote}<path>`]),
  [new RegExp(`[Ff][Ii][Ll][Ee]:/[^${PATH_END}]*`, 'gu'), '<path>'],
  [new RegExp(`(^|[^${NAME}])${FLAG}//?[^/${PATH_END}][^${PATH_END}]*`, 'gu'), '$1$2<path>'],
  [new RegExp(`(^|[^${NAME}])${FLAG}[A-Za-z]:\\\\[^${PATH_END}]*`, 'gu'), '$1$2<path>'],
  [new RegExp(`(^|[^${NAME}])//?[^/${PATH_END}][^${PATH_END}]*`, 'gu'), '$1<path>'],
  [new RegExp(`:/[^/${PATH_END}][^${PATH_END}]*`, 'gu'), ':<path>'],
  [new RegExp(`(^|[^A-Za-z0-9_.~%/@+\\-])[A-Za-z]:\\\\[^${PATH_END}]*`, 'gu'), '$1<path>'],
];

/**
 * `text` with these replaced by `<path>`: an absolute path, `file:/` URI
 * or drive path right after a double quote, single quote or backquote, up
 * to the matching one, spaces included; any `file:/` URI; a path glued to
 * a command-line flag (`-I/home/x`, `--sysroot=/opt`, `-IC:\x`) after any
 * character that is not a letter, digit or one of `_ . ~ % / @ + : -`; an
 * absolute POSIX path (one or two leading slashes) after such a character
 * (a bracket, `<`, a parenthesis, a backquote, a quote, `=`, a space, a
 * non-breaking space); a path right after a `:` that is not `://`; a drive
 * path (`C:\x`). A path ends at the explicit white space set above or at
 * one of " ' ( ) < > [ ] { } `. It may redact part of an unusual web
 * address (`https://[::1]/a`, `tauri://localhost/#/view`, `?next=/page`);
 * plain `https://host/x` and `tauri://localhost/x` stay. Not covered: a
 * relative path, `~`, a path glued to a word (`a/tmp/x`). vp-s2-redact.sed
 * holds the same rules in the same order.
 */
export function redactPaths(text) {
  return PATH_RULES.reduce((current, [pattern, replacement]) => current.replace(pattern, replacement), String(text));
}

/** A failure as one transcript-safe token: its error code, or its message with paths redacted. */
export function describeFailure(error) {
  if (typeof error?.code === 'string') return error.code;
  return JSON.stringify(redactPaths(error instanceof Error ? error.message : String(error))).replace(/[^\x20-\x7e]/gu, '?');
}

// -- Page scripts, run in the packaged webview through WebDriver's execute. --

/**
 * Reads one element into the plain tree the judges take, within a node
 * budget: `{ complete, node }`. Comments and other node kinds become
 * elements named `#comment` / `#other`, so the rules see them.
 */
const READ_NODE_SOURCE = `
  function vpS2ReadItem(root, maxNodes) {
    let budget = maxNodes;
    let complete = true;
    const walk = (node, depth) => {
      budget -= 1;
      if (budget < 0 || depth > 200) { complete = false; return null; }
      if (node.nodeType === 3) return node.nodeValue;
      if (node.nodeType !== 1) return { tag: node.nodeType === 8 ? '#comment' : '#other', attrs: [], children: [] };
      const children = [];
      for (const child of Array.from(node.childNodes)) {
        const read = walk(child, depth + 1);
        if (read === null) return null;
        children.push(read);
      }
      return { tag: node.localName, attrs: Array.from(node.attributes).map((a) => [a.name, a.value]), children };
    };
    const node = walk(root, 0);
    return complete && node !== null ? { complete: true, node } : { complete: false, node: null };
  }
`;

/** Finds a transcript item by the page identity the transcript script gave it. */
const FIND_ITEM_SOURCE = `
  function vpS2FindItem(id) {
    const state = window.__vpS2;
    const lists = document.querySelectorAll('ul[aria-label="Agent transcript"]');
    if (!state || !state.ids || lists.length !== 1) { return null; }
    const list = lists[0];
    return Array.from(list.children).find((item) => item.localName === 'li' && state.ids.get(item) === id) || null;
  }
`;

/**
 * The transcript list, and whether the panel is idle (its Start button
 * enabled): `{ complete, idle, list, items }`, or `null` before the arm
 * script ran. `list` is the list itself: its attributes, and a description
 * of each node in it that is not a list item (text, a comment, any other
 * element). Each item is `{ id, complete, node }`; `id` is its page
 * identity, kept in a WeakMap the arm script set up (nothing is written
 * into the DOM), and a later reading of the same launch finds an item by
 * it, never by position. With no list in the page the reading is
 * `{ complete: true, idle, absent: true, list: null, items: [] }`; with
 * more than one list labelled "Agent transcript" it is not complete.
 */
export const READ_TRANSCRIPT_SCRIPT = `
  ${READ_NODE_SOURCE}
  const state = window.__vpS2;
  if (!state || !state.ids) { return null; }
  const start = Array.from(document.querySelectorAll('section[aria-label="Agent"] button')).find((node) => node.textContent.trim() === 'Start');
  const idle = start ? start.disabled === false : false;
  const lists = document.querySelectorAll('ul[aria-label="Agent transcript"]');
  if (lists.length === 0) { return { complete: true, idle, absent: true, list: null, items: [] }; }
  // More than one list labelled as the transcript: which one is the product's is unknown.
  if (lists.length > 1) { return { complete: false, lists: lists.length }; }
  const list = lists[0];
  const identify = (item) => {
    let id = state.ids.get(item);
    if (id === undefined) { state.nextId += 1; id = state.nextId; state.ids.set(item, id); }
    return id;
  };
  const stray = [];
  for (const node of Array.from(list.childNodes)) {
    if (node.nodeType === 1 && node.localName === 'li') { continue; }
    stray.push(node.nodeType === 3 ? '#text ' + JSON.stringify(node.nodeValue) : node.nodeType === 1 ? node.localName : '#node-' + node.nodeType);
  }
  const items = Array.from(list.children).filter((item) => item.localName === 'li').map((item) => Object.assign({ id: identify(item) }, vpS2ReadItem(item, arguments[0])));
  return { complete: true, idle, list: { attrs: Array.from(list.attributes).map((a) => [a.name, a.value]), stray }, items };
`;

/** One transcript item by its page identity: `{ complete, node }`, or `null`. */
export const READ_ITEM_SCRIPT = `
  ${READ_NODE_SOURCE}
  ${FIND_ITEM_SOURCE}
  const item = vpS2FindItem(arguments[0]);
  return item ? vpS2ReadItem(item, arguments[1]) : null;
`;

/** Clicks the original-text toggle of one transcript item, found by its page identity. */
export const CLICK_TOGGLE_SCRIPT = `
  ${FIND_ITEM_SOURCE}
  const item = vpS2FindItem(arguments[0]);
  if (!item) { return 'no-item'; }
  const button = item.querySelector(':scope > div.rich-message > button.rich-original-toggle');
  if (!button) { return 'no-button'; }
  if (typeof button.scrollIntoView === 'function') { button.scrollIntoView({ block: 'center' }); }
  button.click();
  return 'clicked';
`;

/** How many of each forbidden element the one transcript list holds, anywhere in it; `null` with none or more than one list. */
export const SCAN_SCRIPT = `
  const lists = document.querySelectorAll('ul[aria-label="Agent transcript"]');
  if (lists.length !== 1) { return null; }
  const list = lists[0];
  const counts = {};
  for (const tag of arguments[0]) { counts[tag] = list.getElementsByTagName(tag).length; }
  return { complete: true, counts };
`;

/**
 * The computed styles of messages (argument: their page identities),
 * judged where the shown content is: each element that directly holds text
 * (a text node with more than whitespace), and each `br` and `hr`, which
 * are shown content with no text. Such an element is hidden when it or any
 * ancestor up to the document root has `display: none`,
 * `content-visibility: hidden` or `opacity: 0` (opacity is ignored on an
 * element with `display: contents`, which has no box), or when its own
 * `visibility` is `hidden` or `collapse`. Its text is altered when its
 * `text-transform` would change that text (`uppercase`, `lowercase`,
 * `capitalize` compared with the text itself); any other value but `none`
 * is listed as unknown. Each code element's `white-space`, and how many
 * code elements the message holds. A computed value is never empty in a
 * browser; an engine that leaves an inherited one empty gets the nearest
 * ancestor's, as CSS inheritance would give it.
 */
export const STYLE_SCRIPT = `
  ${FIND_ITEM_SOURCE}
  const inherited = (element, property) => {
    for (let current = element; current && current.nodeType === 1; current = current.parentElement) {
      const value = getComputedStyle(current)[property];
      if (value) { return value; }
    }
    return '';
  };
  const hiddenBy = (element) => {
    for (let current = element; current && current.nodeType === 1; current = current.parentElement) {
      const style = getComputedStyle(current);
      if (style.display === 'none' || style.contentVisibility === 'hidden') { return true; }
      if (style.display !== 'contents' && style.opacity !== '' && Number.parseFloat(style.opacity) === 0) { return true; }
    }
    const visibility = inherited(element, 'visibility');
    return visibility === 'hidden' || visibility === 'collapse';
  };
  const capitalize = (text) => text.replace(/(^|[^\\p{L}\\p{N}])(\\p{L})/gu, (whole, before, letter) => before + letter.toUpperCase());
  const TRANSFORMS = { uppercase: (text) => text.toUpperCase(), lowercase: (text) => text.toLowerCase(), capitalize };
  const nameOf = (element) => {
    const className = element.getAttribute('class');
    return element.localName + (className ? '.' + className : '');
  };
  const items = [];
  for (const id of arguments[0]) {
    const item = vpS2FindItem(id);
    if (!item) { return { complete: false, items }; }
    const hidden = [];
    const altered = [];
    const unknownTransform = [];
    const whiteSpace = [];
    const elements = [item, ...Array.from(item.querySelectorAll('*'))];
    for (const element of elements) {
      if (element.localName === 'code') { whiteSpace.push(inherited(element, 'whiteSpace')); }
      const text = Array.from(element.childNodes).filter((node) => node.nodeType === 3).map((node) => node.nodeValue).join('');
      const holdsText = text.trim() !== '';
      const shownWithoutText = element.localName === 'br' || element.localName === 'hr';
      if (!holdsText && !shownWithoutText) { continue; }
      if (hiddenBy(element)) { hidden.push(nameOf(element)); }
      if (!holdsText) { continue; }
      const transform = inherited(element, 'textTransform');
      if (transform === 'none' || transform === '') { continue; }
      const apply = TRANSFORMS[transform];
      if (apply === undefined) { unknownTransform.push(nameOf(element) + ' text-transform: ' + transform); }
      else if (apply(text) !== text) { altered.push(nameOf(element) + ' text-transform: ' + transform); }
    }
    items.push({ id, hidden, altered, unknownTransform, whiteSpace, codes: elements.filter((element) => element.localName === 'code').length });
  }
  return { complete: true, items };
`;

/** The most forbidden-element and sink entries the record keeps; past that it overflows, and is unread. */
const MAX_RECORD_ENTRIES = 2_000;

/**
 * Arms the page before the launch: a nonce that marks this page, the page
 * identities the transcript script hands out, the violation listener, the
 * record of creation, and then the CSP probe (one inline script, which
 * 'script-src' 'self' rejects, so the policy is read back from its
 * violation event, tied to the probe by its target).
 *
 * The record of creation wraps `Document.prototype.createElement` and
 * `createElementNS` (every element name is counted, and each forbidden
 * one kept with the element, to be tied to the transcript when read), and
 * every HTML sink: the `innerHTML` and `outerHTML` setters (on elements
 * and shadow roots), `insertAdjacentHTML`, `DOMParser.parseFromString`,
 * `document.write`/`writeln`, `Range.createContextualFragment` and
 * `attachShadow`, each use kept with its kind, its target (tied when it is
 * inside the transcript, at use or when read) and whether its text was
 * empty; the text itself is not kept. The probe is created with an
 * explicit flag set, so its own script element is marked as the probe's.
 * A wrapper that cannot be installed leaves the record not intact.
 *
 * Arguments: the nonce, the canary name, the forbidden tags, the most
 * entries kept.
 */
export const ARM_SCRIPT = `
  const nonce = arguments[0];
  const canary = arguments[1];
  const forbiddenTags = arguments[2];
  const maxEntries = arguments[3];
  const state = { nonce, violations: [], probe: null, probing: false, ids: new WeakMap(), nextId: 0, record: null };
  window.__vpS2 = state;
  document.addEventListener('securitypolicyviolation', (event) => {
    state.violations.push({
      effectiveDirective: event.effectiveDirective,
      violatedDirective: event.violatedDirective,
      blockedURI: event.blockedURI,
      disposition: event.disposition,
      originalPolicy: event.originalPolicy,
      sample: event.sample,
      fromProbe: state.probe !== null && event.target === state.probe,
    });
  }, true);

  const transcriptSelector = 'ul[aria-label="Agent transcript"]';
  const inTranscript = (node) => Boolean(node && node.nodeType === 1 && node.isConnected && node.closest(transcriptSelector));
  const record = { nonce, created: Object.create(null), forbidden: [], sinks: [], overflow: false, installed: [], missing: [] };
  const keep = (list, entry) => {
    if (list.length >= maxEntries) { record.overflow = true; return; }
    list.push(entry);
  };
  const noteCreated = (rawName, element) => {
    const name = String(rawName).split(':').pop().toLowerCase();
    record.created[name] = (record.created[name] || 0) + 1;
    if (forbiddenTags.includes(name)) { keep(record.forbidden, { name, probe: state.probing, element }); }
  };
  const noteSink = (kind, target, text) => {
    keep(record.sinks, { kind, target, tiedAtUse: inTranscript(target), empty: text === '' });
  };
  const install = (owner, name, value) => {
    owner[name] = value;
    record.installed.push([owner, name, value]);
  };
  const originalCreate = Document.prototype.createElement;
  install(Document.prototype, 'createElement', function (name, options) {
    const element = originalCreate.call(this, name, options);
    noteCreated(name, element);
    return element;
  });
  const originalCreateNS = Document.prototype.createElementNS;
  install(Document.prototype, 'createElementNS', function (namespace, name, options) {
    const element = originalCreateNS.call(this, namespace, name, options);
    noteCreated(name, element);
    return element;
  });
  const wrapSetter = (proto, property, kind) => {
    const descriptor = proto ? Object.getOwnPropertyDescriptor(proto, property) : undefined;
    if (!descriptor || typeof descriptor.set !== 'function') { record.missing.push(kind); return; }
    const set = function (value) {
      noteSink(kind, this, String(value));
      return descriptor.set.call(this, value);
    };
    Object.defineProperty(proto, property, { ...descriptor, set });
    record.installed.push([proto, property, set, 'setter']);
  };
  wrapSetter(Element.prototype, 'innerHTML', 'innerHTML');
  wrapSetter(Element.prototype, 'outerHTML', 'outerHTML');
  if (typeof ShadowRoot !== 'undefined' && Object.getOwnPropertyDescriptor(ShadowRoot.prototype, 'innerHTML')) { wrapSetter(ShadowRoot.prototype, 'innerHTML', 'innerHTML'); }
  const wrapMethod = (proto, name, kind, text, onThis) => {
    const original = proto ? proto[name] : undefined;
    if (typeof original !== 'function') { record.missing.push(kind); return; }
    install(proto, name, function (...args) {
      noteSink(kind, onThis ? this : null, text(args));
      return original.apply(this, args);
    });
  };
  wrapMethod(Element.prototype, 'insertAdjacentHTML', 'insertAdjacentHTML', (args) => String(args[1] ?? ''), true);
  wrapMethod(typeof DOMParser === 'undefined' ? undefined : DOMParser.prototype, 'parseFromString', 'DOMParser', (args) => String(args[0] ?? ''), false);
  wrapMethod(Document.prototype, 'write', 'document.write', (args) => args.map(String).join(''), false);
  wrapMethod(Document.prototype, 'writeln', 'document.write', (args) => args.map(String).join(''), false);
  wrapMethod(typeof Range === 'undefined' ? undefined : Range.prototype, 'createContextualFragment', 'createContextualFragment', (args) => String(args[0] ?? ''), false);
  wrapMethod(Element.prototype, 'attachShadow', 'attachShadow', () => '', true);
  state.record = record;

  state.probing = true;
  try {
    const probe = document.createElement('script');
    probe.textContent = 'window.__vpS2InlineProbeRan = true;';
    state.probe = probe;
    document.body.appendChild(probe);
  } catch (error) {
    state.probeThrew = true;
  } finally {
    state.probing = false;
  }
  const meta = document.querySelector('meta[http-equiv="Content-Security-Policy" i]');
  state.metaCsp = meta ? meta.getAttribute('content') : null;
  return { armed: nonce, canaryBefore: Object.prototype.hasOwnProperty.call(window, canary), scheme: location.protocol };
`;

/** The arm script's arguments for a corpus: the nonce, the canary name, the forbidden tags and the record's bound. */
export function armArguments(nonce, corpus) {
  return [nonce, corpus.canary, FORBIDDEN_TAGS, MAX_RECORD_ENTRIES];
}

/**
 * Reads back what the arm script set up: the canary, the violations, the
 * resource entries, the `<meta>` element and the record of creation, each
 * forbidden element and sink target tied to the transcript as it is now,
 * and whether every wrapper is still the one installed.
 */
export const READ_PAGE_SCRIPT = `
  const canary = arguments[0];
  const state = window.__vpS2 || null;
  const transcriptSelector = 'ul[aria-label="Agent transcript"]';
  const inTranscript = (node) => Boolean(node && node.nodeType === 1 && node.isConnected && node.closest(transcriptSelector));
  let record = null;
  // The record is read against exactly one transcript list; none or more is unread.
  if (state && state.record && document.querySelectorAll(transcriptSelector).length === 1) {
    const source = state.record;
    const intact = source.missing.length === 0 && source.installed.every(([owner, name, value, kind]) => (kind === 'setter' ? Object.getOwnPropertyDescriptor(owner, name)?.set === value : owner[name] === value));
    record = {
      nonce: source.nonce,
      intact,
      overflow: source.overflow,
      created: Object.assign({}, source.created),
      forbidden: source.forbidden.map((entry) => ({ name: entry.name, probe: entry.probe, tied: inTranscript(entry.element), connected: Boolean(entry.element && entry.element.isConnected) })),
      sinks: source.sinks.map((entry) => ({ kind: entry.kind, tied: entry.tiedAtUse || inTranscript(entry.target), empty: entry.empty })),
      missing: source.missing.slice(),
    };
  }
  return {
    armed: state ? state.nonce : null,
    present: Object.prototype.hasOwnProperty.call(window, canary) || typeof window[canary] !== 'undefined',
    violations: state ? JSON.parse(JSON.stringify(state.violations)) : null,
    resources: typeof performance.getEntriesByType === 'function' ? performance.getEntriesByType('resource').map((entry) => entry.name) : null,
    metaRead: state !== null,
    metaCsp: state ? state.metaCsp : null,
    inlineProbeRan: window.__vpS2InlineProbeRan === true,
    record,
  };
`;
